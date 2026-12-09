//! Workflow catalog and immutable compilation through the existing provider registry.

use crate::service::{Service, field, revision, uuid};
use crate::store;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use uuid::Uuid;
use wmcterm_orchestration::{
    provider::Capability,
    workflow::{self, PinnedAgent, Workflow},
};

const TEMPLATE: &str = r#"schema = 1
key = "agent_gate"
name = "Implementation and operator approval"
max_parallel = 1

[inputs.spec]
type = "string"
required = true

[[nodes]]
id = "implement"
kind = "agent"
agent = "implementer@1"
workspace = "task_write"
prompt = "Implement: {{ inputs.spec }}"

[[nodes]]
id = "approve"
kind = "gate"
needs = ["implement"]
workspace = "none"
gate = "operator_approval"
"#;

const TEMPLATES: &[(&str, &str)] = &[
    ("agent_gate", TEMPLATE),
    ("serial_review", include_str!("workflow-serial_review.toml")),
    (
        "parallel_review",
        include_str!("workflow-parallel_review.toml"),
    ),
];

pub(super) fn dispatch(
    service: &mut Service,
    namespace: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    let fixture = service.fixture_provider;
    let db = &mut service.db;
    match method {
        "workflow.templates" => Ok(
            json!({"items":TEMPLATES.iter().map(|(key,toml)|json!({"key":key,"toml":toml})).collect::<Vec<_>>()}),
        ),
        "workflow.validate" => {
            let project = uuid(p, "project_id")?;
            let source = source(p)?;
            let graph = compile(db, &project, source, fixture)?;
            Ok(json!({"digest":store::digest(source.as_bytes()),"graph":graph}))
        }
        "workflow.publish" => store::mutate(db, namespace, method, p, |tx| publish(tx, p, fixture)),
        "workflow.revoke" => store::mutate(db, namespace, method, p, |tx| revoke(tx, p)),
        "workflow.get" => {
            let result = read(db, &uuid(p, "revision_id")?)?;
            ensure!(
                p["project_id"].is_null() || result["project_id"] == uuid(p, "project_id")?,
                "invalid_params: Workflow revision is outside project"
            );
            Ok(result)
        }
        "workflow.archive" => store::mutate(db, namespace, method, p, |tx| archive(tx, p)),
        "workflow.list" => list(db, p),
        _ => bail!("method_not_found"),
    }
}

fn source(p: &Value) -> Result<&str> {
    match (&p["toml"], &p["template"]) {
        (Value::String(source), Value::Null) => Ok(source),
        (Value::Null, Value::String(key)) => TEMPLATES
            .iter()
            .find_map(|(name, toml)| (*name == key).then_some(*toml))
            .context("invalid_params: unknown template"),
        _ => bail!("invalid_params: specify TOML or a known template"),
    }
}

fn compile(
    db: &Connection,
    project: &str,
    source: &str,
    fixture: Option<&str>,
) -> Result<Workflow> {
    let project_state: String =
        db.query_row("SELECT state FROM projects WHERE id=?1", [project], |row| {
            row.get(0)
        })?;
    ensure!(
        project_state != "archived",
        "invalid_state: archived project"
    );
    let registry = crate::tasks::provider_registry(fixture)?;
    let graph = workflow::compile(source, |key, version| {
        let (id, stored): (String, String) = db.query_row(
            "SELECT r.id,r.definition_json FROM agent_revisions r JOIN agent_definitions d ON d.id=r.definition_id
             WHERE d.project_id=?1 AND d.key=?2 AND r.version=?3 AND r.published_ms IS NOT NULL
               AND r.revoked_ms IS NULL AND d.archived_ms IS NULL",
            params![project,key,version], |row| Ok((row.get(0)?,row.get(1)?))
        ).with_context(|| format!("Agent {key}@{version} is unavailable in this project"))?;
        let document: Value = serde_json::from_str(&stored)?;
        let definition: wmcterm_orchestration::provider::AgentDefinition = serde_json::from_value(document["definition"].clone())?;
        let capabilities = registry
            .get(&definition.provider)?.probe(crate::tasks::provider_version(&definition.provider))?;
        Ok(PinnedAgent {
            revision_id: Uuid::parse_str(&id)?, definition,
            review_inline: capabilities.capabilities.contains(&Capability::ReviewStart),
        })
    }, |recipe| recipe == "git-diff-check" || crate::test_recipe::get(db, project, recipe).is_ok()).map_err(|error| anyhow::anyhow!("invalid_params: {error:#}"))?;
    ensure!(
        graph.key != "single_agent",
        "invalid_params: reserved workflow key"
    );
    ensure!(
        serde_json::to_vec(&(source, &graph))?.len() <= 768 * 1024,
        "invalid_params: compiled workflow is too large"
    );
    Ok(graph)
}

fn publish(tx: &Transaction<'_>, p: &Value, fixture: Option<&str>) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let source = source(p)?;
    let graph = compile(tx, &project, source, fixture)?;
    let timestamp = store::now();
    let (workflow, previous): (String, i64) = tx.query_row(
        "SELECT w.id,COALESCE(MAX(r.version),0) FROM workflows w LEFT JOIN workflow_revisions r ON r.workflow_id=w.id
         WHERE w.project_id=?1 AND w.key=?2 AND w.archived_ms IS NULL GROUP BY w.id",
        params![project,graph.key], |row| Ok((row.get(0)?,row.get(1)?))
    ).optional()?.unwrap_or_else(|| (Uuid::new_v4().to_string(), 0));
    ensure!(
        !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workflows WHERE project_id=?1
        AND key=?2 AND archived_ms IS NOT NULL)",
            params![project, graph.key],
            |row| row.get::<_, bool>(0)
        )?,
        "invalid_state: Workflow key is archived"
    );
    revision(p, previous)?;
    let version = previous
        .checked_add(1)
        .context("workflow revision overflow")?;
    if previous == 0 {
        tx.execute(
            "INSERT INTO workflows(id,project_id,key,name) VALUES (?1,?2,?3,?4)",
            params![workflow, project, graph.key, graph.name],
        )?;
    } else {
        tx.execute(
            "UPDATE workflows SET name=?1 WHERE id=?2",
            params![graph.name, workflow],
        )?;
    }
    let id = Uuid::new_v4().to_string();
    let digest = store::digest(source.as_bytes());
    tx.execute(
        "INSERT INTO workflow_revisions(id,workflow_id,version,schema_version,digest,toml_source,ir_json,created_ms,published_ms)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8)",
        params![id,workflow,version,graph.schema,digest,source,serde_json::to_string(&graph)?,timestamp],
    )?;
    let event = store::event(
        tx,
        "workflow.published",
        "workflow_revision",
        &id,
        version,
        &project,
        &json!({"workflow_id":workflow,"digest":digest,"version":version}),
    )?;
    Ok(json!({"id":id,"workflow_id":workflow,"version":version,"digest":digest,"event_seq":event}))
}

fn read(db: &Connection, id: &str) -> Result<Value> {
    let (mut row, graph) = db.query_row(
        "SELECT w.id,w.project_id,w.key,r.version,r.digest,r.toml_source,r.ir_json,r.published_ms,r.revoked_ms,w.archived_ms,
         (SELECT MAX(version) FROM workflow_revisions WHERE workflow_id=w.id)
         FROM workflow_revisions r JOIN workflows w ON r.workflow_id=w.id WHERE r.id=?1",
        [id],
        |row| Ok((json!({"id":id,"workflow_id":row.get::<_,String>(0)?,"project_id":row.get::<_,String>(1)?,
            "key":row.get::<_,String>(2)?,"version":row.get::<_,i64>(3)?,"digest":row.get::<_,String>(4)?,
            "toml":row.get::<_,String>(5)?,"published_ms":row.get::<_,Option<i64>>(7)?,
            "revoked_ms":row.get::<_,Option<i64>>(8)?,"archived_ms":row.get::<_,Option<i64>>(9)?,
            "latest_version":row.get::<_,i64>(10)?}), row.get::<_,String>(6)?))
    )?;
    row["graph"] = serde_json::from_str(&graph)?;
    Ok(row)
}

fn revoke(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "revision_id")?;
    let previous = read(tx, &id)?;
    let version = previous["version"]
        .as_i64()
        .context("workflow version missing")?;
    revision(p, version)?;
    ensure!(
        previous["project_id"] == uuid(p, "project_id")? && previous["key"] != "single_agent",
        "invalid_params: workflow is outside scope or built-in"
    );
    let timestamp = store::now();
    let changed = tx.execute(
        "UPDATE workflow_revisions SET revoked_ms=?2 WHERE id=?1 AND revoked_ms IS NULL",
        params![id, timestamp],
    )?;
    ensure!(changed == 1, "invalid_state: workflow already revoked");
    let event = store::event(
        tx,
        "workflow.revoked",
        "workflow_revision",
        &id,
        version,
        field(&previous, "project_id")?,
        &json!({"revoked_ms":timestamp}),
    )?;
    Ok(json!({"id":id,"revoked_ms":timestamp,"event_seq":event}))
}

fn archive(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let workflow = uuid(p, "workflow_id")?;
    let project = uuid(p, "project_id")?;
    let version: i64 = tx.query_row(
        "SELECT MAX(r.version) FROM workflows w JOIN workflow_revisions r ON r.workflow_id=w.id
         WHERE w.id=?1 AND w.project_id=?2 AND w.archived_ms IS NULL AND w.key!='single_agent' GROUP BY w.id",
        params![workflow,project], |row|row.get(0))?;
    revision(p, version)?;
    let in_use: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM executions e JOIN workflow_revisions r ON r.id=e.workflow_revision_id
          WHERE r.workflow_id=?1 AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
         OR EXISTS(SELECT 1 FROM schedules s JOIN workflow_revisions r ON r.id=s.workflow_revision_id
          WHERE r.workflow_id=?1 AND s.state!='disabled')",
        [&workflow], |row|row.get(0))?;
    ensure!(
        !in_use,
        "invalid_state: Workflow is referenced by an active Execution or Schedule"
    );
    let time = store::now();
    tx.execute(
        "UPDATE workflows SET archived_ms=?2 WHERE id=?1",
        params![workflow, time],
    )?;
    let seq = store::event(
        tx,
        "workflow.archived",
        "workflow",
        &workflow,
        version,
        &project,
        &json!({"archived_ms":time}),
    )?;
    Ok(json!({"id":workflow,"project_id":project,"archived_ms":time,"event_seq":seq}))
}

fn list(db: &Connection, p: &Value) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let after = p
        .get("page_token")
        .map(|_| uuid(p, "page_token"))
        .transpose()?
        .unwrap_or_default();
    let limit = p["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
    let mut stmt = db.prepare(
        "SELECT r.id,w.id,w.key,w.name,r.version,r.digest,r.revoked_ms
         FROM workflow_revisions r JOIN workflows w ON r.workflow_id=w.id
         WHERE w.project_id=?1 AND r.id>?2 AND w.archived_ms IS NULL
           AND (NOT ?4 OR (w.key!='single_agent' AND r.version=(SELECT MAX(version)
             FROM workflow_revisions WHERE workflow_id=w.id)))
         ORDER BY r.id LIMIT ?3",
    )?;
    let mut rows = stmt.query_map(params![project,after,limit+1,p["management"]==true], |row| {
        Ok(json!({"id":row.get::<_,String>(0)?,"workflow_id":row.get::<_,String>(1)?,
            "key":row.get::<_,String>(2)?,"name":row.get::<_,String>(3)?,"version":row.get::<_,i64>(4)?,
            "digest":row.get::<_,String>(5)?,"revoked_ms":row.get::<_,Option<i64>>(6)?}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let token = if rows.len() > limit {
        rows.pop();
        rows.last().map(|row| row["id"].clone())
    } else {
        None
    };
    Ok(json!({"items":rows,"next_page_token":token}))
}
