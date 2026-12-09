//! Persisted task admission and the single-node P2 template.
//! Production admission never dispatches a provider process.

use crate::service::{Service, field, repository, revision, uuid};
use crate::store::{self, now};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde_json::{Value, json};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use uuid::Uuid;
use wmcterm_codex::headless::CodexProvider;
use wmcterm_orchestration::provider::{
    AgentDefinition, AgentRevision, ProviderRegistry, ResourceLimits,
};
use wmcterm_orchestration::workflow::{AgentSource, valid_key};

const TASK_COLUMNS: &str =
    "id,project_id,title,spec,requested_worktree_id,priority,state,desired_state,revision";

pub(super) fn dispatch(
    service: &mut Service,
    namespace: &str,
    method: &str,
    params: &Value,
) -> Result<Value> {
    let fixture_provider = service.fixture_provider;
    let production_block = if method.starts_with("scheduler.") {
        service.production_block_reason()?
    } else {
        None
    };
    let db = &mut service.db;
    match method {
        "scheduler.status" => {
            let mut status = scheduler_status(db, production_block)?;
            if let Some(provider) = fixture_provider {
                status["fixture_provider"] = json!(provider);
            }
            Ok(status)
        }
        "scheduler.pause" | "scheduler.resume" => {
            store::mutate(db, namespace, method, params, |tx| {
                set_pause(tx, params, method == "scheduler.pause", production_block)
            })
        }
        "agent_definition.publish" => store::mutate(db, namespace, method, params, |tx| {
            publish(tx, params, fixture_provider)
        }),
        "agent_definition.validate" => {
            let project = uuid(params, "project_id")?;
            let (key, name, input) = agent_input(db, &project, params)?;
            let candidate = validated_agent(Uuid::new_v4(), 1, input, fixture_provider)?;
            let document = serde_json::to_value(candidate)?;
            let sources = document["definition"]
                .as_object()
                .context("missing Agent definition")?
                .keys()
                .map(|field| {
                    let source = if params["toml"].is_string() {
                        "agent_toml_or_schema_default"
                    } else if params["definition"].get(field).is_some() {
                        "agent_revision"
                    } else {
                        "schema_default"
                    };
                    (field.clone(), json!(source))
                })
                .collect::<serde_json::Map<_, _>>();
            Ok(
                json!({"key":key,"name":name,"definition":document["definition"],
                "sources":sources,"project_overrides":false,"tool_policy":"codex-standard",
                "tool_network":"off","model_default_source":"provider"}),
            )
        }
        "agent_definition.archive" => store::mutate(db, namespace, method, params, |tx| {
            archive_agent(tx, params)
        }),
        "agent_definition.get" => {
            let result = get_revision(db, &uuid(params, "revision_id")?)?;
            ensure!(
                params["project_id"].is_null()
                    || result["project_id"] == uuid(params, "project_id")?,
                "invalid_params: Agent revision is outside project"
            );
            Ok(result)
        }
        "agent_definition.list" => list_revisions(db, params),
        "provider.catalog" => {
            let registry = provider_registry(fixture_provider)?;
            let mut items = Vec::new();
            for name in ["codex", "fake"] {
                if let Ok(provider) = registry.get(name) {
                    let report = provider.probe(provider_version(name))?;
                    items.push(json!({"id":name,"protocol_version":report.version,
                        "capabilities":report.capabilities,"model_default":"default",
                        "fixture_only":name=="fake"}));
                }
            }
            Ok(
                json!({"items":items,"resource_defaults":ResourceLimits::default(),
                "resource_min":{"cpu_millicores":50,"memory_mib":128,"pids":16},
                "resource_max":{"cpu_millicores":1000,"memory_mib":1024,"pids":128}}),
            )
        }
        "task.update" => store::mutate(db, namespace, method, params, |tx| update(tx, params)),
        "task.create" => store::mutate(db, namespace, method, params, |tx| create(tx, params)),
        "task.retry.preview" => {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let result = enqueue(&tx, params, true)?;
            tx.rollback()?;
            Ok(result["selective_retry"].clone())
        }
        "task.enqueue" | "task.retry" => store::mutate(db, namespace, method, params, |tx| {
            enqueue(tx, params, method == "task.retry")
        }),
        "task.cancel" => store::mutate(db, namespace, method, params, |tx| cancel(tx, params)),
        "task.get" => read_task(db, &uuid(params, "task_id")?),
        "task.list" => list_tasks(db, params),
        "execution.get" => read_execution(db, &uuid(params, "execution_id")?),
        "execution.list" => list_executions(db, params),
        _ => bail!("method_not_found"),
    }
}

fn scheduler_status(db: &Connection, production_block: Option<&str>) -> Result<Value> {
    Ok(db.query_row("SELECT paused,revision,updated_ms FROM scheduler_control WHERE singleton=1",[],|r|
        Ok(json!({"paused":r.get::<_,bool>(0)?,"revision":r.get::<_,i64>(1)?,"updated_ms":r.get::<_,i64>(2)?,
            "dispatch_enabled":production_block.is_none(),"reason_code":production_block})))?)
}

fn set_pause(
    tx: &Transaction<'_>,
    p: &Value,
    paused: bool,
    production_block: Option<&str>,
) -> Result<Value> {
    let current = scheduler_status(tx, production_block)?;
    let rev = current["revision"]
        .as_i64()
        .context("missing scheduler revision")?;
    revision(p, rev)?;
    tx.execute("UPDATE scheduler_control SET paused=?1,revision=revision+1,updated_ms=?2 WHERE singleton=1",
        params![paused, now()])?;
    let mut result = scheduler_status(tx, production_block)?;
    result["event_seq"] = store::event(
        tx,
        if paused {
            "scheduler.paused"
        } else {
            "scheduler.resumed"
        },
        "scheduler",
        "global",
        rev + 1,
        "",
        &result,
    )?
    .into();
    Ok(result)
}

pub(super) fn provider_registry(fixture_provider: Option<&str>) -> Result<ProviderRegistry> {
    let mut registry = ProviderRegistry::default();
    registry.register(CodexProvider)?;
    if fixture_provider == Some("fake") {
        registry.register(wmcterm_orchestration::provider::FakeProvider::default())?;
    }
    Ok(registry)
}

pub(super) fn provider_version(provider: &str) -> &'static str {
    if provider == "fake" {
        "fixture-v1"
    } else {
        wmcterm_codex::headless::PREFERRED_VERSION
    }
}

fn agent_input(
    db: &Connection,
    project: &str,
    p: &Value,
) -> Result<(String, String, AgentDefinition)> {
    let state: String = db.query_row("SELECT state FROM projects WHERE id=?1", [project], |r| {
        r.get(0)
    })?;
    ensure!(state != "archived", "invalid_state: archived project");
    let parsed = p
        .get("toml")
        .map(|source| {
            AgentSource::parse(
                source
                    .as_str()
                    .context("invalid_params: Agent TOML must be a string")?,
            )
        })
        .transpose()?;
    let (key, name, input) = if let Some(source) = &parsed {
        ensure!(
            p["definition"].is_null() && p["key"].is_null() && p["name"].is_null(),
            "invalid_params: specify a single Agent definition format"
        );
        (
            source.key.as_str(),
            source.name.as_str(),
            source.definition()?,
        )
    } else {
        (
            field(p, "key")?,
            field(p, "name")?,
            serde_json::from_value(p["definition"].clone())?,
        )
    };
    ensure!(valid_key(key), "invalid agent definition key");
    ensure!(name.chars().count() <= 120, "invalid agent definition name");
    Ok((key.into(), name.into(), input))
}

fn validated_agent(
    id: Uuid,
    next: u32,
    input: AgentDefinition,
    fixture: Option<&str>,
) -> Result<AgentRevision> {
    let registry = provider_registry(fixture)?;
    let version = provider_version(&input.provider);
    Ok(AgentRevision::publish(id, next, input, &registry, version)?)
}

fn publish(tx: &Transaction<'_>, p: &Value, fixture_provider: Option<&str>) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let (key, name, input) = agent_input(tx, &project, p)?;
    ensure!(
        !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_definitions WHERE project_id=?1
        AND key=?2 AND archived_ms IS NOT NULL)",
            params![project, key],
            |row| row.get::<_, bool>(0)
        )?,
        "invalid_state: Agent key is archived"
    );
    let (id, previous):(String,u32)=tx.query_row(
        "SELECT d.id,COALESCE(MAX(r.version),0) FROM agent_definitions d LEFT JOIN agent_revisions r ON r.definition_id=d.id
         WHERE d.project_id=?1 AND d.key=?2 AND d.archived_ms IS NULL GROUP BY d.id",
        params![project,key],|r|Ok((r.get(0)?,r.get(1)?))).optional()?
        .unwrap_or_else(||(Uuid::new_v4().to_string(),0));
    revision(p, i64::from(previous))?;
    let next = previous.checked_add(1).context("agent revision overflow")?;
    let candidate = validated_agent(Uuid::parse_str(&id)?, next, input, fixture_provider)?;
    let agent_revision_id = Uuid::new_v4().to_string();
    let document = serde_json::to_string(&candidate)?;
    let digest = store::digest(document.as_bytes());
    if previous == 0 {
        tx.execute(
            "INSERT INTO agent_definitions (id,project_id,key,name) VALUES (?1,?2,?3,?4)",
            params![id, project, key, name],
        )?;
    } else {
        tx.execute(
            "UPDATE agent_definitions SET name=?2 WHERE id=?1",
            params![id, name],
        )?;
    }
    tx.execute("INSERT INTO agent_revisions (id,definition_id,version,schema_version,digest,definition_json,created_ms,published_ms)
        VALUES (?1,?2,?3,1,?4,?5,?6,?6)",params![agent_revision_id,id,next,digest,document,now()])?;
    let mut result = get_revision(tx, &agent_revision_id)?;
    result["event_seq"] = store::event(
        tx,
        "agent_definition.published",
        "agent_revision",
        &agent_revision_id,
        next.into(),
        &project,
        &json!({"definition_id":id,"version":next,"digest":digest}),
    )?
    .into();
    Ok(result)
}

fn read_revision(row: &Row<'_>) -> rusqlite::Result<Value> {
    let source: String = row.get(4)?;
    let document: Value = serde_json::from_str(&source).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(
        json!({"id":row.get::<_,String>(0)?,"definition_id":row.get::<_,String>(1)?,
        "version":row.get::<_,u32>(2)?,"digest":row.get::<_,String>(3)?,
        "definition":document["definition"],"key":row.get::<_,String>(5)?,"project_id":row.get::<_,String>(6)?,"name":row.get::<_,String>(7)?,
        "latest_version":row.get::<_,i64>(8)?}),
    )
}

fn get_revision(db: &Connection, id: &str) -> Result<Value> {
    Ok(db.query_row(
        "SELECT r.id,d.id,r.version,r.digest,r.definition_json,d.key,d.project_id,d.name,
        (SELECT MAX(version) FROM agent_revisions WHERE definition_id=d.id)
        FROM agent_revisions r JOIN agent_definitions d ON d.id=r.definition_id
        WHERE r.id=?1 AND r.revoked_ms IS NULL AND d.archived_ms IS NULL",
        [id],
        read_revision,
    )?)
}

fn list_revisions(db: &Connection, p: &Value) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let management = p["management"] == true;
    let after = p["page_token"].as_str().unwrap_or_default();
    ensure!(after.len() <= 36, "invalid_params: Agent page token");
    // Preserve legacy selection ordering. Management pages use an ID cursor.
    let sql = if management {
        "SELECT r.id,d.id,r.version,r.digest,d.key,d.name FROM agent_revisions r
         JOIN agent_definitions d ON d.id=r.definition_id
         WHERE d.project_id=?1 AND r.id>?2 AND r.revoked_ms IS NULL AND d.archived_ms IS NULL
          AND r.version=(SELECT MAX(version) FROM agent_revisions WHERE definition_id=d.id)
         ORDER BY r.id LIMIT 21"
    } else {
        "SELECT r.id,d.id,r.version,r.digest,d.key,d.name FROM agent_revisions r
         JOIN agent_definitions d ON d.id=r.definition_id
         WHERE d.project_id=?1 AND r.revoked_ms IS NULL AND d.archived_ms IS NULL AND ?2=''
         ORDER BY d.key,r.version LIMIT 20"
    };
    let mut stmt = db.prepare(sql)?;
    let mut items = stmt.query_map(params![project,after], |row| Ok(json!({
        "id":row.get::<_,String>(0)?,"definition_id":row.get::<_,String>(1)?,"version":row.get::<_,u32>(2)?,
        "digest":row.get::<_,String>(3)?,"key":row.get::<_,String>(4)?,"name":row.get::<_,String>(5)?,
        "project_id":project
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if items.len() > 20 {
        items.pop();
        items.last().map(|item| item["id"].clone())
    } else {
        None
    };
    Ok(json!({"items":items,"next_page_token":next}))
}

fn archive_agent(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "definition_id")?;
    let project = uuid(p, "project_id")?;
    let version: i64 = tx.query_row(
        "SELECT COALESCE(MAX(r.version),0) FROM agent_definitions d JOIN agent_revisions r ON r.definition_id=d.id
         WHERE d.id=?1 AND d.project_id=?2 AND d.archived_ms IS NULL GROUP BY d.id",
        params![id,project], |row| row.get(0))?;
    revision(p, version)?;
    let in_use: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM agent_revisions a JOIN nodes n ON n.agent_revision_id=a.id
         JOIN executions e ON e.id=n.execution_id WHERE a.definition_id=?1
         AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
         OR EXISTS(SELECT 1 FROM workflows w JOIN workflow_revisions r ON r.workflow_id=w.id
         JOIN json_each(r.ir_json,'$.nodes') node
         JOIN agent_revisions a ON a.id=json_extract(node.value,'$.agent.revision_id')
         WHERE w.project_id=?2 AND w.archived_ms IS NULL AND r.revoked_ms IS NULL
           AND r.published_ms IS NOT NULL AND a.definition_id=?1)",
        params![id, project],
        |row| row.get(0),
    )?;
    ensure!(
        !in_use,
        "invalid_state: Agent is referenced by a Workflow or active Execution"
    );
    let time = now();
    tx.execute(
        "UPDATE agent_definitions SET archived_ms=?2 WHERE id=?1",
        params![id, time],
    )?;
    let seq = store::event(
        tx,
        "agent_definition.archived",
        "agent_definition",
        &id,
        version,
        &project,
        &json!({"archived_ms":time}),
    )?;
    Ok(json!({"id":id,"project_id":project,"archived_ms":time,"event_seq":seq}))
}

fn task_view(row: &Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"id":row.get::<_,String>(0)?,"project_id":row.get::<_,String>(1)?,"title":row.get::<_,String>(2)?,
        "spec":row.get::<_,String>(3)?,"requested_worktree_id":row.get::<_,Option<String>>(4)?,
        "priority":row.get::<_,i64>(5)?,"state":row.get::<_,String>(6)?,"desired_state":row.get::<_,String>(7)?,
        "revision":row.get::<_,i64>(8)?}),
    )
}

fn read_task(db: &Connection, id: &str) -> Result<Value> {
    let mut task = db.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM tasks WHERE id=?1"),
        [id],
        task_view,
    )?;
    let execution: Option<String> = db
        .query_row(
            "SELECT id FROM executions WHERE task_id=?1 ORDER BY execution_no DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    task["execution_id"] = json!(execution);
    Ok(task)
}

fn list_tasks(db: &Connection, p: &Value) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let limit = p["limit"].as_i64().unwrap_or(25).clamp(1, 100);
    let after = p["page_token"].as_str().unwrap_or_default();
    let state = p["state"].as_str();
    let mut stmt = db.prepare(
        "SELECT tasks.id,title,priority,tasks.state,tasks.revision,
            COALESCE(e.primary_worktree_id,tasks.requested_worktree_id),e.execution_no,e.state
         FROM tasks LEFT JOIN executions e ON e.id=(
            SELECT id FROM executions WHERE task_id=tasks.id ORDER BY execution_no DESC LIMIT 1
         )
         WHERE project_id=?1 AND tasks.id>?2 AND (?4 IS NULL OR tasks.state=?4)
         ORDER BY tasks.id LIMIT ?3",
    )?;
    let mut items = stmt
        .query_map(params![project, after, limit + 1, state], |r| {
            Ok(json!({"id":r.get::<_,String>(0)?,
        "title":r.get::<_,String>(1)?,"priority":r.get::<_,i64>(2)?,"state":r.get::<_,String>(3)?,
        "revision":r.get::<_,i64>(4)?,"worktree_id":r.get::<_,Option<String>>(5)?,
        "execution_no":r.get::<_,Option<i64>>(6)?,"execution_state":r.get::<_,Option<String>>(7)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if items.len() > limit as usize {
        items.pop();
        items.last().map(|item| item["id"].clone())
    } else {
        None
    };
    Ok(json!({"items":items,"next_page_token":next}))
}

pub(super) fn create(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let state: String =
        tx.query_row("SELECT state FROM projects WHERE id=?1", [&project], |r| {
            r.get(0)
        })?;
    ensure!(state != "archived", "invalid_state: archived project");
    let title = field(p, "title")?;
    ensure!(title.len() <= 240, "title exceeds 240 bytes");
    let spec = p["spec"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 32 * 1024)
        .context("invalid spec")?;
    let worktree = if p["requested_worktree_id"].is_null() {
        None
    } else {
        Some(uuid(p, "requested_worktree_id")?)
    };
    let priority = p["priority"].as_i64().unwrap_or(3);
    ensure!((1..=5).contains(&priority), "invalid priority");
    let id = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO tasks (id,project_id,title,spec,requested_worktree_id,priority,state,desired_state,created_ms,updated_ms)
        VALUES (?1,?2,?3,?4,?5,?6,'draft','idle',?7,?7)",params![id,project,title,spec,worktree,priority,now()])?;
    if let Some(requires) = p.get("requires") {
        set_dependencies(tx, &id, &project, requires)?;
    }
    let mut result = read_task(tx, &id)?;
    result["event_seq"] = store::event(
        tx,
        "task.created",
        "task",
        &id,
        1,
        &project,
        &json!({"state":"draft"}),
    )?
    .into();
    Ok(result)
}

fn set_dependencies(tx: &Transaction<'_>, id: &str, project: &str, value: &Value) -> Result<()> {
    let requires = value
        .as_array()
        .context("requires must be a list of task IDs")?;
    ensure!(requires.len() <= 32, "too many dependencies");
    tx.execute("DELETE FROM task_dependencies WHERE task_id=?1", [id])?;
    for value in requires {
        let dependency =
            Uuid::parse_str(value.as_str().context("invalid dependency ID")?)?.to_string();
        let legal: bool = tx.query_row("WITH RECURSIVE ancestor(id) AS (
            SELECT ?1 UNION SELECT d.requires_task_id FROM ancestor a JOIN task_dependencies d ON d.task_id=a.id
        ) SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND project_id=?2)
           AND NOT EXISTS(SELECT 1 FROM ancestor WHERE id=?3)",
           params![dependency,project,id], |r| r.get(0))?;
        ensure!(legal, "invalid dependency scope or cycle");
        tx.execute(
            "INSERT INTO task_dependencies VALUES (?1,?2)",
            params![id, dependency],
        )?;
    }
    Ok(())
}

fn update(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "task_id")?;
    let task = read_task(tx, &id)?;
    let rev = task["revision"].as_i64().context("missing task revision")?;
    revision(p, rev)?;
    ensure!(
        task["state"] == "draft",
        "invalid_state: task execution is frozen"
    );
    let title = if p.get("title").is_some() {
        field(p, "title")?
    } else {
        task["title"].as_str().context("missing title")?
    };
    ensure!(title.len() <= 240, "title exceeds 240 bytes");
    let spec = p
        .get("spec")
        .unwrap_or(&task["spec"])
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 32 * 1024)
        .context("invalid spec")?;
    let priority = p
        .get("priority")
        .unwrap_or(&task["priority"])
        .as_i64()
        .filter(|p| (1..=5).contains(p))
        .context("invalid priority")?;
    let project = task["project_id"].as_str().context("missing project")?;
    if let Some(requires) = p.get("requires") {
        set_dependencies(tx, &id, project, requires)?;
    }
    tx.execute("UPDATE tasks SET title=?1,spec=?2,priority=?3,revision=revision+1,updated_ms=?4 WHERE id=?5",
        params![title,spec,priority,now(),id])?;
    let mut result = read_task(tx, &id)?;
    result["event_seq"] = store::event(
        tx,
        "task.updated",
        "task",
        &id,
        rev + 1,
        project,
        &json!({"state":"draft"}),
    )?
    .into();
    Ok(result)
}

fn built_in(tx: &Transaction<'_>, project: &str) -> Result<String> {
    let workflow = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO workflows (id,project_id,key,name) VALUES (?1,?2,'single_agent','Single agent') ON CONFLICT(project_id,key) DO NOTHING",
        params![workflow,project])?;
    let workflow:String=tx.query_row("SELECT id FROM workflows WHERE project_id=?1 AND key='single_agent' AND archived_ms IS NULL",
        [project],|r|r.get(0))?;
    let revision = Uuid::new_v4().to_string();
    let graph = r#"{"schema":1,"nodes":[{"id":"agent","kind":"agent","workspace":"task_write"}]}"#;
    tx.execute("INSERT INTO workflow_revisions (id,workflow_id,version,schema_version,digest,toml_source,ir_json,created_ms,published_ms)
        VALUES (?1,?2,1,1,?3,'',?4,?5,?5) ON CONFLICT(workflow_id,version) DO NOTHING",
        params![revision,workflow,store::digest(graph.as_bytes()),graph,now()])?;
    Ok(tx.query_row("SELECT id FROM workflow_revisions WHERE workflow_id=?1 AND version=1 AND revoked_ms IS NULL",
        [workflow],|r|r.get(0))?)
}

pub(super) fn enqueue(tx: &Transaction<'_>, p: &Value, retry: bool) -> Result<Value> {
    let task_id = uuid(p, "task_id")?;
    let task = read_task(tx, &task_id)?;
    let rev = task["revision"].as_i64().context("missing task revision")?;
    revision(p, rev)?;
    let project = task["project_id"].as_str().context("missing project")?;
    let state: String = tx.query_row("SELECT state FROM projects WHERE id=?1", [project], |r| {
        r.get(0)
    })?;
    ensure!(state != "archived", "invalid_state: archived project");
    let has_unknown: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs r JOIN nodes n ON n.id=r.node_id
        JOIN executions e ON e.id=n.execution_id WHERE e.task_id=?1 AND r.state='uncertain' AND NOT EXISTS(
            SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run' AND i.kind='run.reconcile' AND i.state='done'))",
        [&task_id],
        |r| r.get(0),
    )?;
    let unknown_git: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM operation_intents o JOIN nodes n ON n.id=o.resource_id
        JOIN executions e ON e.id=n.execution_id WHERE e.task_id=?1 AND o.resource_type='node'
        AND o.kind IN ('workflow.integrate','workflow.integrate.resolve','workflow.check')
        AND o.state IN ('dispatching','uncertain'))",
        [&task_id],
        |r| r.get(0),
    )?;
    ensure!(!has_unknown && !unknown_git, "ambiguous_external_effect");
    let parent = if retry {
        let id = uuid(p, "parent_execution_id")?;
        ensure!(
            task["execution_id"] == id
                && matches!(task["state"].as_str(), Some("failed" | "cancelled")),
            "invalid_state: retry requires latest terminal execution"
        );
        Some(id)
    } else {
        ensure!(
            task["state"] == "draft",
            "invalid_state: expected task draft"
        );
        None
    };
    let workflow = if p["workflow_revision_id"].is_null() {
        built_in(tx, project)?
    } else {
        uuid(p, "workflow_revision_id")?
    };
    let plan = crate::workflow_runtime::plan(tx, project, &workflow, &p["inputs"])?;
    if let Some(parent) = &parent {
        let was_workflow: bool = tx.query_row(
            "SELECT json_extract(frozen_json,'$.workflow_failure') IS NOT NULL FROM executions WHERE id=?1",
            [parent],|row|row.get(0))?;
        ensure!(
            !was_workflow || plan.is_some(),
            "invalid_state: workflow retry requires an explicit workflow revision"
        );
    }
    let agent = if plan.is_some() {
        ensure!(
            p["agent_revision_id"].is_null(),
            "invalid_params: workflow pins its Agent revisions"
        );
        None
    } else {
        ensure!(
            p["inputs"].is_null(),
            "invalid_params: root inputs require a workflow"
        );
        let agent = uuid(p, "agent_revision_id")?;
        ensure!(
            get_revision(tx, &agent)?["project_id"] == project,
            "invalid agent revision scope"
        );
        Some(agent)
    };
    let worktree = if !p["worktree_id"].is_null() {
        uuid(p, "worktree_id")?
    } else if let Some(requested) = task["requested_worktree_id"].as_str() {
        requested.to_owned()
    } else {
        tx.query_row("SELECT w.id FROM worktrees w WHERE w.project_id=?1 AND w.state='ready' AND w.origin='managed'
            AND NOT EXISTS(SELECT 1 FROM worktree_claims c WHERE c.worktree_id=w.id)
            AND NOT EXISTS(SELECT 1 FROM executions e WHERE e.primary_worktree_id=w.id AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
            AND NOT EXISTS(SELECT 1 FROM nodes n JOIN executions e ON e.id=n.execution_id WHERE n.worktree_id=w.id AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
            AND NOT EXISTS(SELECT 1 FROM nodes n WHERE n.worktree_id=w.id AND json_extract(n.config_json,'$.workspace')='branch_write')
            ORDER BY w.created_ms,w.id LIMIT 1", [project], |r| r.get(0)).optional()?
            .context("invalid_state: no ready managed worktree available")?
    };
    if let Some(requested) = task["requested_worktree_id"].as_str() {
        ensure!(requested == worktree, "requested worktree cannot change");
    }
    let (raw,branch):(Vec<u8>,String)=tx.query_row(
        "SELECT path,branch_ref FROM worktrees WHERE id=?1 AND project_id=?2 AND state='ready' AND origin='managed'",
        params![worktree,project],|r|Ok((r.get(0)?,r.get(1)?))).context("ready managed worktree not found")?;
    let unclaimed:bool=tx.query_row("SELECT NOT EXISTS(SELECT 1 FROM worktree_claims WHERE worktree_id=?1)
        AND NOT EXISTS(SELECT 1 FROM executions WHERE primary_worktree_id=?1 AND state IN ('queued','running','blocked','awaiting_review','cancelling'))
        AND NOT EXISTS(SELECT 1 FROM nodes n JOIN executions e ON e.id=n.execution_id WHERE n.worktree_id=?1 AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
        AND NOT EXISTS(SELECT 1 FROM nodes n WHERE n.worktree_id=?1 AND json_extract(n.config_json,'$.workspace')='branch_write')",
        [&worktree],|r|r.get(0))?;
    ensure!(unclaimed, "invalid_state: worktree is already bound");
    let dir = PathBuf::from(std::ffi::OsString::from_vec(raw));
    let linked = wmcterm_git::discover(&dir)?;
    let repo = repository(tx, project)?;
    ensure!(
        linked.root == dir && linked.identity == repo.identity,
        "worktree identity mismatch"
    );
    ensure!(
        wmcterm_git::worktrees(&repo.root)?
            .iter()
            .any(|entry| entry.path == dir && entry.branch.as_deref() == Some(branch.as_str())),
        "worktree binding does not match Git metadata"
    );
    let oid = wmcterm_git::resolve_commit(&dir, "HEAD")?;
    let selected = p.get("selected_nodes").filter(|value| !value.is_null());
    ensure!(
        selected.is_none() || parent.is_some() && plan.is_some(),
        "invalid_state: selective retry requires a prior Workflow Execution"
    );
    let mut retry_plan = None;
    let execution = Uuid::new_v4().to_string();
    let node = plan
        .as_ref()
        .and_then(|plan| plan.nodes.first())
        .map(|node| node.id.clone())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let timestamp = now();
    let due = p["not_before_ms"]
        .as_i64()
        .unwrap_or(timestamp)
        .max(timestamp + if retry { 5_000 } else { 0 });
    let mut input = json!({"task_revision":rev,"spec":task["spec"],"agent_revision_id":agent,"worktree_id":worktree});
    if let Some(plan) = &plan {
        input["workflow_failure"] = serde_json::to_value(plan.failure)?;
        input["workflow_inputs"] = serde_json::to_value(&plan.inputs)?;
        input["max_parallel"] = json!(plan.max_parallel);
        input["verified_outputs"] = json!(true);
        input["soft_token_budget"] = json!(plan.soft_token_budget);
        input["resources"] = json!(plan.resources);
        if let Some(selected) = selected {
            input["selected_retry_nodes"] = selected.clone();
        }
    }
    tx.execute("INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,primary_worktree_id,parent_execution_id,base_oid,frozen_json,
          state,desired_state,not_before_ms,created_ms)
        VALUES (?1,?2,?3,(SELECT COALESCE(MAX(execution_no),0)+1 FROM executions WHERE task_id=?2),?4,?5,?6,?7,'queued','run',?8,?9)",
        params![execution,task_id,workflow,worktree,parent,oid,input.to_string(),due,timestamp])?;
    if let Some(plan) = &plan {
        plan.insert_nodes(tx, &execution, &worktree, &dir, due)?;
        if let Some(selected) = selected {
            retry_plan = Some(crate::workflow_runtime::plan_selective_retry(
                tx,
                &execution,
                parent.as_deref().unwrap_or_default(),
                selected,
                timestamp,
            )?);
            if let Some(preview) = p.get("expected_retry_plan") {
                ensure!(
                    retry_plan.as_ref() == Some(preview),
                    "revision_conflict: selective retry plan changed"
                );
            }
        }
    } else {
        tx.execute("INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
        VALUES (?1,?2,'agent',?3,?4,'agent','ready','{}',?5)",params![node,execution,worktree,agent,due])?;
    }
    tx.execute("UPDATE tasks SET state='queued',desired_state='run',revision=revision+1,updated_ms=?1 WHERE id=?2",
        params![timestamp,task_id])?;
    if plan.is_some() {
        crate::workflow_runtime::advance(tx, &execution, timestamp)?;
    }
    let queued = read_task(tx, &task_id)?;
    let enqueued_revision = queued["revision"]
        .as_i64()
        .context("missing task revision")?;
    let event = store::event(
        tx,
        "task.enqueued",
        "task",
        &task_id,
        enqueued_revision,
        project,
        &json!({"execution_id":execution,"node_id":node,"state":queued["state"]}),
    )?;
    Ok(
        json!({"task_id":task_id,"execution_id":execution,"node_id":node,"revision":enqueued_revision,
        "state":queued["state"],"event_seq":event,"dispatch_enabled":false,"selective_retry":retry_plan}),
    )
}

fn cancel(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "task_id")?;
    let execution = uuid(p, "execution_id")?;
    let task = read_task(tx, &id)?;
    let rev = task["revision"].as_i64().context("missing task revision")?;
    revision(p, rev)?;
    ensure!(
        task["execution_id"] == execution,
        "invalid_state: expected current execution"
    );
    let timestamp = now();
    if task["state"] == "running" {
        tx.execute("UPDATE executions SET desired_state='cancel',state='cancelling',revision=revision+1 WHERE id=?1", [&execution])?;
        tx.execute("UPDATE tasks SET desired_state='cancel',state='cancelling',revision=revision+1,updated_ms=?2 WHERE id=?1", params![id,timestamp])?;
        let event = store::event(
            tx,
            "task.cancelling",
            "task",
            &id,
            rev + 1,
            task["project_id"].as_str().unwrap_or_default(),
            &json!({"execution_id":execution}),
        )?;
        return Ok(
            json!({"task_id":id,"execution_id":execution,"revision":rev+1,"state":"cancelling","event_seq":event}),
        );
    }
    let is_workflow: bool = tx.query_row(
        "SELECT json_extract(frozen_json,'$.workflow_failure') IS NOT NULL
        FROM executions WHERE id=?1",
        [&execution],
        |row| row.get(0),
    )?;
    ensure!(
        task["state"] == "queued"
            || is_workflow && matches!(task["state"].as_str(), Some("awaiting_review" | "blocked")),
        "invalid_state: expected cancellable execution"
    );
    let changed=tx.execute("UPDATE executions SET desired_state='cancel',state='cancelled',revision=revision+1,finished_ms=?1
        WHERE id=?2 AND NOT EXISTS(SELECT 1 FROM runs r JOIN nodes n ON n.id=r.node_id
         WHERE n.execution_id=?2 AND r.state IN ('claimed','starting','running','waiting_input','stopping','uncertain'))
         AND NOT EXISTS(SELECT 1 FROM operation_intents o JOIN nodes n ON n.id=o.resource_id
            WHERE n.execution_id=?2 AND o.resource_type='node' AND o.kind IN ('workflow.integrate','workflow.integrate.resolve','workflow.check')
            AND o.state IN ('dispatching','uncertain'))",
        params![timestamp,execution])?;
    ensure!(
        changed == 1,
        "invalid_state: cancel requires verified Runner cleanup"
    );
    tx.execute(
        "UPDATE reviews SET state='failed',revision=revision+1,updated_ms=?1 WHERE state='queued'
        AND execution_id=?2",
        params![timestamp, execution],
    )?;
    tx.execute("UPDATE nodes SET state='cancelled',revision=revision+1,finished_ms=?1 WHERE execution_id=?2
        AND state IN ('pending','ready','waiting_input','blocked')", params![timestamp,execution])?;
    crate::workflow_runtime::settle_unstarted(tx, &execution, timestamp)?;
    tx.execute("UPDATE operation_intents SET state='failed',outcome_json=json_object('reason','execution_cancelled'),updated_ms=?2
        WHERE resource_type='node' AND resource_id IN (SELECT id FROM nodes WHERE execution_id=?1)
        AND kind IN ('workflow.conflict.edit','workflow.integrate.resolve') AND state='planned'",
        params![execution,timestamp])?;
    tx.execute("UPDATE tasks SET state='cancelled',desired_state='cancel',revision=revision+1,updated_ms=?1 WHERE id=?2",
        params![timestamp,id])?;
    let event = store::event(
        tx,
        "task.cancelled",
        "task",
        &id,
        rev + 1,
        task["project_id"].as_str().unwrap_or_default(),
        &json!({"execution_id":execution,"state":"cancelled"}),
    )?;
    Ok(
        json!({"task_id":id,"execution_id":execution,"revision":rev+1,"state":"cancelled","event_seq":event}),
    )
}

pub(super) const EXECUTION_STATES: &[&str] = &[
    "queued",
    "running",
    "blocked",
    "awaiting_review",
    "cancelling",
    "succeeded",
    "failed",
    "cancelled",
];

fn list_executions(db: &Connection, params: &Value) -> Result<Value> {
    let task = uuid(params, "task_id")?;
    let project: String =
        db.query_row("SELECT project_id FROM tasks WHERE id=?1", [&task], |row| {
            row.get(0)
        })?;
    if !params["project_id"].is_null() {
        ensure!(
            uuid(params, "project_id")? == project,
            "execution history project mismatch"
        );
    }
    let state = if params["state"].is_null() {
        None
    } else {
        let state = params["state"]
            .as_str()
            .context("expected an execution state")?;
        ensure!(EXECUTION_STATES.contains(&state), "unknown execution state");
        Some(state)
    };
    let before = if params["before"].is_null() {
        None
    } else {
        Some(
            params["before"]
                .as_i64()
                .filter(|value| *value > 0)
                .context("expected a positive execution number")?,
        )
    };
    let limit = params["limit"].as_i64().unwrap_or(24).clamp(1, 60) as usize;
    let mut statement = db.prepare(
        "SELECT id,execution_no,state,revision,workflow_revision_id,primary_worktree_id,
                base_oid,parent_execution_id,created_ms,finished_ms
         FROM executions WHERE task_id=?1 AND (?2 IS NULL OR execution_no<?2)
           AND (?3 IS NULL OR state=?3) ORDER BY execution_no DESC LIMIT ?4",
    )?;
    let mut items = statement.query_map(params![task,before,state,limit+1], |row| {
        Ok(json!({
            "id":row.get::<_,String>(0)?, "execution_no":row.get::<_,i64>(1)?,
            "state":row.get::<_,String>(2)?, "revision":row.get::<_,i64>(3)?,
            "workflow_revision_id":row.get::<_,String>(4)?, "worktree_id":row.get::<_,Option<String>>(5)?,
            "base_oid":row.get::<_,String>(6)?, "parent_execution_id":row.get::<_,Option<String>>(7)?,
            "created_ms":row.get::<_,i64>(8)?, "finished_ms":row.get::<_,Option<i64>>(9)?
        }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if items.len() > limit {
        items.pop();
        items.last().and_then(|item| item["execution_no"].as_i64())
    } else {
        None
    };
    Ok(json!({"task_id":task,"project_id":project,"items":items,"next_before":next}))
}

pub(super) fn read_execution(db: &Connection, id: &str) -> Result<Value> {
    let mut value=db.query_row("SELECT task_id,workflow_revision_id,primary_worktree_id,base_oid,state,revision,not_before_ms,
        json_extract(frozen_json,'$.workflow_failure') IS NOT NULL,
        EXISTS(SELECT 1 FROM workflow_execution_control c WHERE c.execution_id=executions.id),
        execution_no,parent_execution_id,created_ms,finished_ms
        FROM executions WHERE id=?1",[id],|r|Ok(json!({"id":id,"task_id":r.get::<_,String>(0)?,
            "workflow_revision_id":r.get::<_,String>(1)?,"primary_worktree_id":r.get::<_,Option<String>>(2)?,
            "base_oid":r.get::<_,String>(3)?,"state":r.get::<_,String>(4)?,"revision":r.get::<_,i64>(5)?,
            "not_before_ms":r.get::<_,i64>(6)?,"workflow":r.get::<_,bool>(7)?,"paused":r.get::<_,bool>(8)?,
            "execution_no":r.get::<_,i64>(9)?,"parent_execution_id":r.get::<_,Option<String>>(10)?,
            "created_ms":r.get::<_,i64>(11)?,"finished_ms":r.get::<_,Option<i64>>(12)?})))?;
    let mut stmt=db.prepare("SELECT id,node_key,worktree_id,agent_revision_id,state,kind,revision,COALESCE(result_json,'null'),EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=nodes.id),
        (SELECT id FROM operation_intents o WHERE o.resource_id=nodes.id AND o.resource_type='node'
          AND o.kind IN ('workflow.conflict.edit','workflow.integrate.resolve') AND o.state='planned' LIMIT 1),
        (SELECT kind FROM operation_intents o WHERE o.resource_id=nodes.id AND o.resource_type='node'
          AND o.kind IN ('workflow.conflict.edit','workflow.integrate.resolve') AND o.state='planned' LIMIT 1),inherited_node_id,json_extract(config_json,'$.workspace')
        FROM nodes WHERE execution_id=?1 ORDER BY node_key")?;
    if value["workflow"] == true {
        value["resource_budget"] = db.query_row(
            "SELECT COALESCE(json_extract(frozen_json,'$.resources'),'null') FROM executions WHERE id=?1",
            [id], |row|row.get::<_, String>(0),
        ).and_then(|text| serde_json::from_str::<Value>(&text).map_err(|error|
            rusqlite::Error::FromSqlConversionFailure(0,rusqlite::types::Type::Text,Box::new(error))))?;
        value["reserved_resources"] = db.query_row(
            "SELECT COALESCE(SUM(json_extract(r.effective_json,'$.resources.cpu_millicores')),0),
                    COALESCE(SUM(json_extract(r.effective_json,'$.resources.memory_mib')),0),
                    COALESCE(SUM(json_extract(r.effective_json,'$.resources.pids')),0)
             FROM worktree_claims c JOIN runs r ON r.id=c.run_id
             JOIN nodes n ON n.id=r.node_id WHERE n.execution_id=?1",[id],
            |row| Ok(json!({"cpu_millicores":row.get::<_,i64>(0)?,"memory_mib":row.get::<_,i64>(1)?,"pids":row.get::<_,i64>(2)?})),
        )?;
        value["reported_tokens"] = json!(db.query_row(
            &format!("{}?1", crate::workflow_runtime::EXECUTION_TOKENS),
            [id],
            |row| row.get::<_, u64>(0),
        )?);
        value["verified_artifacts"] = json!(db.query_row(
            "SELECT COALESCE(json_extract(frozen_json,'$.verified_outputs'),0) FROM executions WHERE id=?1",
            [id], |row|row.get::<_, bool>(0),
        )?);
        value["soft_token_budget"] = db.query_row(
            "SELECT json_extract(frozen_json,'$.soft_token_budget') FROM executions WHERE id=?1",
            [id], |row|row.get::<_, Option<u64>>(0),
        )?.into();
    }
    let retry: Option<String> = db.query_row(
        "SELECT json_extract(frozen_json,'$.selective_retry') FROM executions WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    if let Some(retry) = retry {
        value["selective_retry"] = serde_json::from_str(&retry)?;
    }
    value["nodes"]=json!(stmt.query_map([id],|r| Ok(json!({"id":r.get::<_,String>(0)?,"key":r.get::<_,String>(1)?,
        "worktree_id":r.get::<_,Option<String>>(2)?,"agent_revision_id":r.get::<_,Option<String>>(3)?,
        "state":r.get::<_,String>(4)?,"kind":r.get::<_,String>(5)?,"revision":r.get::<_,i64>(6)?,
        "paused":r.get::<_,bool>(8)?,"conflict_edit_id":r.get::<_,Option<String>>(9)?,
        "conflict_edit_kind":r.get::<_,Option<String>>(10)?,"inherited_node_id":r.get::<_,Option<String>>(11)?,"workspace":r.get::<_,Option<String>>(12)?,
        "result": serde_json::from_str::<Value>(&r.get::<_,String>(7)?).map_err(|error|
            rusqlite::Error::FromSqlConversionFailure(7,rusqlite::types::Type::Text,Box::new(error)))?})))?.collect::<rusqlite::Result<Vec<_>>>()?);
    let mut stmt = db.prepare("SELECT parent_id,child_id FROM node_edges WHERE execution_id=?1 ORDER BY parent_id,child_id")?;
    value["edges"] = json!(
        stmt.query_map([id], |row| Ok(
            json!({"parent_id":row.get::<_,String>(0)?,"child_id":row.get::<_,String>(1)?})
        ))?
        .collect::<rusqlite::Result<Vec<_>>>()?
    );
    Ok(value)
}
