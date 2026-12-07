//! Transactional execution of the admitted subset of the Workflow DSL.

use crate::{
    service::{Service, revision, uuid},
    store::{self, now},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use uuid::Uuid;
use wmcterm_orchestration::workflow::{
    Binding, Failure, Gate, Kind, Output, Scalar, ValueType, Workflow, Workspace, render_template,
};

pub(super) struct Plan {
    pub failure: Failure,
    pub max_parallel: u32,
    pub soft_token_budget: Option<u64>,
    pub resources: Option<wmcterm_orchestration::provider::ResourceLimits>,
    pub inputs: BTreeMap<String, Scalar>,
    pub nodes: Vec<PlannedNode>,
}

pub(super) struct PlannedNode {
    pub id: String,
    key: String,
    kind: Kind,
    agent: Option<Uuid>,
    config: Value,
    parents: Vec<String>,
}

struct Inputs<'a> {
    root: &'a BTreeMap<String, Scalar>,
    outputs: &'a BTreeMap<String, Value>,
}
impl Inputs<'_> {
    fn resolve(&self, binding: &Binding) -> Result<Scalar> {
        if let Some(value) = &binding.value {
            return Ok(value.clone());
        }
        let reference = binding
            .reference
            .as_deref()
            .context("missing frozen reference")?;
        if let Some(key) = reference.strip_prefix("inputs.") {
            return self
                .root
                .get(key)
                .cloned()
                .context("missing frozen workflow input");
        }
        if let ["nodes", node, "outputs", output] =
            reference.split('.').collect::<Vec<_>>().as_slice()
            && let Some(value) = self.outputs.get(*node).and_then(|v| v.get(*output))
        {
            return Ok(serde_json::from_value(value.clone())?);
        }
        binding
            .default
            .clone()
            .context("missing verified ancestor output")
    }
}

fn condition(expression: &Value, inputs: &Inputs<'_>) -> Result<bool> {
    let (op, operands) = expression
        .as_object()
        .and_then(|object| object.iter().next())
        .context("missing compiled condition")?;
    if op == "not" {
        return condition(operands, inputs).map(|value| !value);
    }
    let args = operands.as_array().context("missing compiled operands")?;
    if matches!(op.as_str(), "all" | "any") {
        // Every operand is evaluated against the frozen graph inputs.
        let results = args
            .iter()
            .map(|arg| condition(arg, inputs))
            .collect::<Result<Vec<_>>>()?;
        return Ok(if op == "all" {
            results.into_iter().all(|v| v)
        } else {
            results.into_iter().any(|v| v)
        });
    }
    ensure!(args.len() == 2, "invalid frozen comparison");
    let left = inputs.resolve(&serde_json::from_value(args[0].clone())?)?;
    let right = inputs.resolve(&serde_json::from_value(args[1].clone())?)?;
    match (op.as_str(), &left, &right) {
        ("eq", _, _) => Ok(left == right),
        ("ne", _, _) => Ok(left != right),
        ("lt", Scalar::Int(a), Scalar::Int(b)) => Ok(a < b),
        ("le", Scalar::Int(a), Scalar::Int(b)) => Ok(a <= b),
        ("gt", Scalar::Int(a), Scalar::Int(b)) => Ok(a > b),
        ("ge", Scalar::Int(a), Scalar::Int(b)) => Ok(a >= b),
        _ => bail!("invalid frozen comparison"),
    }
}

fn scalar_text(value: &Scalar) -> String {
    match value {
        Scalar::Text(value) => value.clone(),
        Scalar::Bool(value) => value.to_string(),
        Scalar::Int(value) => value.to_string(),
    }
}

pub(super) fn plan(
    db: &Connection,
    project: &str,
    revision: &str,
    args: &Value,
) -> Result<Option<Plan>> {
    let (key, compiled): (String, String) = db.query_row(
        "SELECT w.key,r.ir_json FROM workflow_revisions r JOIN workflows w ON w.id=r.workflow_id
         WHERE r.id=?1 AND w.project_id=?2 AND r.published_ms IS NOT NULL AND r.revoked_ms IS NULL AND w.archived_ms IS NULL",
        params![revision,project], |row| Ok((row.get(0)?,row.get(1)?)),
    ).context("invalid_state: workflow revision unavailable to project")?;
    if key == "single_agent" {
        return Ok(None);
    }
    let workflow: Workflow = serde_json::from_str(&compiled)?;
    ensure!(
        workflow.compiler_version == 1 && workflow.schema == 1,
        "invalid_state: unsupported compiled workflow"
    );
    let inputs = if args.is_null() {
        BTreeMap::new()
    } else {
        serde_json::from_value(args.clone())?
    };
    let inputs = workflow.freeze_inputs(inputs)?;
    ensure!(
        serde_json::to_vec(&inputs)?.len() <= 128 * 1024,
        "workflow inputs are too large"
    );
    let mut ids = BTreeMap::new();
    let mut nodes = Vec::new();
    let mut active_agent = false;
    for compiled in workflow.nodes {
        let node = compiled.node;
        ensure!(
            (node.kind == Kind::Agent
                && matches!(
                    node.workspace,
                    Workspace::TaskWrite | Workspace::BranchWrite
                ))
                || (node.kind == Kind::Gate && node.gate == Some(Gate::OperatorApproval))
                || (node.kind == Kind::Integrate
                    && node.inputs.len() == 2
                    && node.outputs.is_empty()
                    && node.when.is_none()
                    && node.timeout_seconds.is_none()),
            "invalid_state: nodes.{} executor is unavailable",
            node.id
        );
        ensure!(
            node.retry.is_none(),
            "invalid_state: nodes.{} requires automatic retry support",
            node.id
        );
        ensure!(
            node.outputs.values().all(|output| {
                matches!(
                    (output.source.as_str(), output.kind),
                    ("result.status", ValueType::String)
                        | ("result.succeeded", ValueType::Bool)
                        | ("managed.commit", ValueType::GitCommit)
                )
            }),
            "invalid_state: nodes.{} requires an unsupported artifact executor",
            node.id
        );
        let agent = compiled.agent.map(|agent| agent.revision_id);
        if let Some(agent) = &agent {
            let valid: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM agent_revisions r JOIN agent_definitions d ON d.id=r.definition_id
                 WHERE r.id=?1 AND d.project_id=?2 AND r.revoked_ms IS NULL AND d.archived_ms IS NULL AND r.published_ms IS NOT NULL)",
                params![agent.to_string(),project], |row| row.get(0))?;
            ensure!(
                valid,
                "invalid_state: nodes.{} pins an unavailable Agent",
                node.id
            );
            active_agent = true;
        }
        let id = Uuid::new_v4().to_string();
        let parents = node
            .needs
            .iter()
            .map(|key| ids.get(key).cloned().context("invalid topological order"))
            .collect::<Result<Vec<_>>>()?;
        let allowed: Vec<_> = node
            .allow_skipped
            .iter()
            .map(|key| ids.get(key).cloned().context("invalid skip edge"))
            .collect::<Result<Vec<_>>>()?;
        ids.insert(node.id.clone(), id.clone());
        nodes.push(PlannedNode {
            id, key: node.id, kind: node.kind, agent, parents,
            config: json!({"workflow_v1":true,"workspace":node.workspace,"when":node.when,"prompt_template":node.prompt,
                           "timeout_seconds":node.timeout_seconds,"allow_skipped":allowed,"bindings":node.inputs,"outputs":node.outputs}),
        });
    }
    ensure!(
        active_agent,
        "invalid_state: workflow requires an Agent node"
    );
    Ok(Some(Plan {
        failure: workflow.failure,
        max_parallel: workflow.max_parallel,
        soft_token_budget: workflow.soft_token_budget,
        resources: workflow.resources,
        inputs,
        nodes,
    }))
}

impl Plan {
    pub(super) fn insert_nodes(
        &self,
        tx: &Transaction<'_>,
        execution: &str,
        worktree: &str,
        path: &Path,
        due: i64,
    ) -> Result<()> {
        let managed = path.parent().context("missing managed worktree parent")?;
        let (project, base, epoch): (String, String, String) = tx.query_row(
            "SELECT t.project_id,e.base_oid,m.daemon_epoch FROM executions e JOIN tasks t ON t.id=e.task_id
             JOIN service_meta m ON m.singleton=1 WHERE e.id=?1",
            [execution], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        )?;
        for node in &self.nodes {
            let kind = match node.kind {
                Kind::Agent => "agent",
                Kind::Integrate => "integrate",
                _ => "gate",
            };
            let branch = if node.kind == Kind::Agent && node.config["workspace"] == "branch_write" {
                let id = Uuid::new_v4().to_string();
                let tree = managed.join(&id);
                let branch_ref = format!("refs/heads/wmcterm/{id}");
                let op = Uuid::new_v4().to_string();
                let time = now();
                tx.execute(
                    "INSERT INTO worktrees VALUES (?1,?2,?3,?3,?4,?5,'managed','creating',1,?6,?6)",
                    params![
                        id,
                        project,
                        tree.as_os_str().as_bytes(),
                        branch_ref,
                        base,
                        time
                    ],
                )?;
                tx.execute("INSERT INTO operation_intents VALUES (?1,'worktree.create','worktree',?2,?3,NULL,'planned',?4,NULL,?5,?5)",
                    params![op,id,epoch,json!({"execution_id":execution,"node_id":node.id}).to_string(),time])?;
                store::event(
                    tx,
                    "worktree.create",
                    "worktree",
                    &id,
                    1,
                    &project,
                    &json!({"operation_id":op,"node_id":node.id}),
                )?;
                Some(id)
            } else {
                None
            };
            let assigned = branch
                .as_deref()
                .or_else(|| node.agent.as_ref().map(|_| worktree));
            tx.execute("INSERT INTO nodes(id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
                VALUES (?1,?2,?3,?4,?5,?6,'pending',?7,?8)",
                params![node.id,execution,node.key,assigned,
                    node.agent.map(|id|id.to_string()),kind,node.config.to_string(),due])?;
            for parent in &node.parents {
                tx.execute(
                    "INSERT INTO node_edges VALUES (?1,?2,?3)",
                    params![execution, parent, node.id],
                )?;
            }
        }
        Ok(())
    }
}

struct RuntimeNode {
    id: String,
    key: String,
    kind: String,
    state: String,
    config: Value,
    result: Value,
    prepared_prompt: Option<String>,
    prepared_integration: Option<Value>,
    worktree_uncertain: bool,
    paused: bool,
    due: i64,
}

fn prepare_node(node: &mut RuntimeNode, inputs: &Inputs<'_>) -> Result<bool> {
    if !node.config["when"].is_null() && !condition(&node.config["when"], inputs)? {
        return Ok(false);
    }
    let bindings: BTreeMap<String, Binding> =
        serde_json::from_value(node.config["bindings"].clone())?;
    if node.kind == "integrate" {
        let commits = bindings
            .values()
            .map(|binding| {
                let reference = binding
                    .reference
                    .as_deref()
                    .context("missing Integration input reference")?;
                let ["nodes", source, "outputs", alias] =
                    reference.split('.').collect::<Vec<_>>()[..]
                else {
                    bail!("invalid Integration input reference");
                };
                let value = inputs
                    .outputs
                    .get(source)
                    .and_then(|result| result.get(alias))
                    .context("missing commit artifact")?;
                ensure!(
                    value["kind"] == "git_commit",
                    "Integration input must be a verified commit"
                );
                Ok(value.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        node.prepared_integration = Some(json!(commits));
        return Ok(true);
    }
    let arguments = bindings
        .iter()
        .map(|(key, binding)| Ok((key.clone(), inputs.resolve(binding)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    if let Some(template) = node.config["prompt_template"].as_str() {
        node.prepared_prompt = Some(render_template(template, |reference| {
            let value = if let Some(key) = reference.strip_prefix("inputs.") {
                inputs.root.get(key)
            } else if let Some(key) = reference.strip_prefix("node_inputs.") {
                arguments.get(key)
            } else {
                None
            };
            Ok(scalar_text(value.context("missing frozen prompt binding")?))
        })?);
    }
    Ok(true)
}

pub(super) fn complete_agent(
    tx: &Transaction<'_>,
    node: &str,
    run: &str,
    state: &str,
    time: i64,
) -> Result<()> {
    let config: String =
        tx.query_row("SELECT config_json FROM nodes WHERE id=?1", [node], |row| {
            row.get(0)
        })?;
    let config: Value = serde_json::from_str(&config)?;
    let declarations: BTreeMap<String, Output> = serde_json::from_value(config["outputs"].clone())?;
    let mut outputs = BTreeMap::new();
    if state == "succeeded" {
        for (alias, declaration) in declarations {
            let value = match declaration.source.as_str() {
                "result.status" => json!(state),
                "result.succeeded" => json!(true),
                "managed.commit" => {
                    let evidence: String = tx.query_row(
                        "SELECT outcome_json FROM operation_intents WHERE resource_id=?1 AND resource_type='run'
                         AND kind='workflow.commit' AND state='done'", [run], |row| row.get(0),
                    )?;
                    serde_json::from_str(&evidence)?
                }
                _ => bail!("unknown verified result projection"),
            };
            outputs.insert(alias, value);
        }
    }
    if !outputs.is_empty() {
        let (project, verified): (String, bool) = tx.query_row(
            "SELECT t.project_id,COALESCE(json_extract(e.frozen_json,'$.verified_outputs'),0)
             FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
             JOIN runs r ON r.node_id=n.id WHERE n.id=?1 AND r.id=?2",
            [node, run],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if verified {
            for (name, value) in &outputs {
                let payload = serde_json::to_vec(value)?;
                let digest = store::digest(&payload);
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO artifacts VALUES (?1,?2,'application/json',?3,?4,?1,?5)
                    ON CONFLICT(project_id,digest,media_type) DO NOTHING",
                    params![id, project, digest, payload.len(), time],
                )?;
                // Payloads are deduplicated, while producer identity belongs to the link.
                let id: String = tx.query_row("SELECT id FROM artifacts WHERE project_id=?1 AND digest=?2 AND media_type='application/json'",
                    params![project,digest], |row| row.get(0))?;
                tx.execute(
                    "INSERT INTO artifact_links VALUES (?1,?2,?3)",
                    params![node, name, id],
                )?;
                tx.execute(
                    "INSERT INTO workflow_artifact_payloads VALUES (?1,?2,?3,?4,?5)",
                    params![node, name, run, time, payload],
                )?;
            }
        }
    }
    tx.execute(
        "UPDATE nodes SET state=?1,result_json=?2,
        finished_ms=CASE WHEN ?1='blocked' THEN NULL ELSE ?3 END,revision=revision+1 WHERE id=?4",
        params![
            state,
            json!({"run_id":run,"outputs":outputs}).to_string(),
            time,
            node
        ],
    )?;
    Ok(())
}

fn set_node(
    tx: &Transaction<'_>,
    node: &mut RuntimeNode,
    state: &str,
    reason: &str,
    project: &str,
    time: i64,
) -> Result<()> {
    let terminal = matches!(state, "succeeded" | "failed" | "cancelled" | "skipped");
    let due = if state == "waiting_input" {
        time + node.config["timeout_seconds"].as_i64().unwrap_or(300) * 1000
    } else {
        node.due
    };
    let updated = json!({"state":state,"reason_code":reason});
    let mut result = updated.clone();
    if let Some(prompt) = node.prepared_prompt.take() {
        result["dispatch_prompt"] = json!(prompt);
    }
    if state == "ready"
        && let Some(commits) = node.prepared_integration.take()
    {
        result["integration_inputs"] = commits;
    }
    let revision: i64 = tx.query_row(
        "UPDATE nodes SET state=?1,revision=revision+1,result_json=?2,finished_ms=?3,ready_at_ms=?4 WHERE id=?5 RETURNING revision",
        params![state,result.to_string(),terminal.then_some(time),due,node.id], |row| row.get(0),
    )?;
    store::event(
        tx,
        "workflow.node_transition",
        "node",
        &node.id,
        revision,
        project,
        &updated,
    )?;
    state.clone_into(&mut node.state);
    node.result = result;
    node.due = due;
    Ok(())
}

pub(super) fn settle_unstarted(tx: &Transaction<'_>, execution: &str, time: i64) -> Result<()> {
    tx.execute(
        "UPDATE operation_intents SET state='failed',outcome_json=json_object('reason','node_ended_before_dispatch'),updated_ms=?2
         WHERE kind='worktree.create' AND state='planned' AND json_extract(input_json,'$.execution_id')=?1
          AND EXISTS(SELECT 1 FROM nodes n JOIN worktrees w ON w.id=n.worktree_id
             WHERE n.execution_id=?1 AND n.id=json_extract(operation_intents.input_json,'$.node_id')
             AND w.id=operation_intents.resource_id AND w.state='creating' AND n.state IN ('failed','cancelled','skipped'))",
        params![execution,time],
    )?;
    tx.execute(
        "UPDATE worktrees SET state='removed',revision=revision+1,updated_ms=?2
         WHERE state='creating' AND id IN (SELECT resource_id FROM operation_intents
          WHERE kind='worktree.create' AND state='failed' AND json_extract(input_json,'$.execution_id')=?1
          AND json_extract(outcome_json,'$.reason')='node_ended_before_dispatch')",
        params![execution,time],
    )?;
    Ok(())
}

const ARTIFACT_SCOPE: &str = "FROM artifact_links l
    JOIN nodes n ON n.id=l.node_id AND n.state='succeeded'
    JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
    JOIN artifacts a ON a.id=l.artifact_id AND a.project_id=t.project_id
    JOIN workflow_artifact_payloads p ON p.node_id=l.node_id AND p.name=l.name
    JOIN runs r ON r.id=p.producer_run_id AND r.node_id=n.id AND r.state='completed'";

pub(super) fn artifact_query(db: &Connection, method: &str, request: &Value) -> Result<Value> {
    let execution = uuid(request, "execution_id")?;
    match method {
        "artifact.list" => {
            let after = request["page_token"].as_str().unwrap_or("");
            ensure!(after.len() <= 128, "invalid artifact page token");
            let node = request
                .get("node_id")
                .map(|_| uuid(request, "node_id"))
                .transpose()?;
            let limit = request["limit"].as_i64().unwrap_or(50).clamp(1, 100) as usize;
            let mut statement = db.prepare(&format!(
                "SELECT n.id||':'||l.name,n.id,l.name,a.id,a.digest,a.bytes,r.id,p.created_ms
                {ARTIFACT_SCOPE} WHERE e.id=?1 AND n.id||':'||l.name>?2 AND (?4 IS NULL OR n.id=?4)
                ORDER BY n.id||':'||l.name LIMIT ?3"
            ))?;
            let mut items = statement
                .query_map(params![execution, after, limit + 1, node], |row| {
                    Ok(
                        json!({"key":row.get::<_,String>(0)?,"node_id":row.get::<_,String>(1)?,
                    "name":row.get::<_,String>(2)?,"artifact_id":row.get::<_,String>(3)?,
                    "sha256":row.get::<_,String>(4)?,"bytes":row.get::<_,u64>(5)?,
                    "producer_run_id":row.get::<_,String>(6)?,"created_ms":row.get::<_,i64>(7)?,
                    "media_type":"application/json","execution_id":execution}),
                    )
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next = if items.len() > limit {
                items.pop();
                items.last().map(|item| item["key"].clone())
            } else {
                None
            };
            Ok(json!({"items":items,"next_page_token":next}))
        }
        "artifact.get" => {
            let node = uuid(request, "node_id")?;
            let name = crate::service::field(request, "name")?;
            let (id, digest, size, payload, run): (String, String, usize, Vec<u8>, String) = db
                .query_row(
                    &format!(
                        "SELECT a.id,a.digest,a.bytes,p.payload,r.id {ARTIFACT_SCOPE}
                    WHERE e.id=?1 AND n.id=?2 AND l.name=?3"
                    ),
                    params![execution, node, name],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    },
                )
                .optional()?
                .context("artifact not found in execution")?;
            ensure!(
                size == payload.len() && store::digest(&payload) == digest,
                "artifact integrity mismatch"
            );
            Ok(
                json!({"execution_id":execution,"node_id":node,"name":name,"artifact_id":id,
                "sha256":digest,"bytes":size,"media_type":"application/json","producer_run_id":run,
                "value":serde_json::from_slice::<Value>(&payload)?}),
            )
        }
        _ => bail!("unknown artifact method"),
    }
}

fn verified_outputs(db: &Connection, node: &str) -> Result<Value> {
    let mut results = serde_json::Map::new();
    let mut stmt = db.prepare(&format!(
        "SELECT l.name,a.digest,a.bytes,p.payload {ARTIFACT_SCOPE}
        WHERE n.id=?1 ORDER BY l.name"
    ))?;
    let rows = stmt.query_map([node], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, usize>(2)?,
            row.get::<_, Vec<u8>>(3)?,
        ))
    })?;
    for row in rows {
        let (name, digest, size, payload) = row?;
        if payload.len() == size && store::digest(&payload) == digest {
            results.insert(name, serde_json::from_slice(&payload)?);
        }
    }
    Ok(Value::Object(results))
}

// Codex usage is cumulative per session. Take the latest high-water mark
// per session before summing, including any currently running siblings.
pub(super) const EXECUTION_TOKENS: &str = "SELECT COALESCE(SUM(COALESCE((
    SELECT MAX(u.total_tokens) FROM turns turn JOIN turn_usage u ON u.turn_id=turn.id
    WHERE turn.session_id=s.id),0)),0)
    FROM sessions s JOIN runs rr ON rr.id=s.run_id JOIN nodes nn ON nn.id=rr.node_id
    WHERE nn.execution_id=";

/// Evaluate durable readiness. No provider, Git or filesystem work runs here.
pub(super) fn advance(tx: &Transaction<'_>, execution: &str, time: i64) -> Result<()> {
    let (project, task, previous, desired, revoked, failure, not_before, control, frozen): (
        String,
        String,
        String,
        String,
        bool,
        String,
        i64,
        bool,
        String,
    ) = tx.query_row(
        "SELECT t.project_id,t.id,e.state,e.desired_state,r.revoked_ms IS NOT NULL,
            json_extract(e.frozen_json,'$.workflow_failure'),e.not_before_ms,
            p.state='enabled' AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
            AND NOT EXISTS(SELECT 1 FROM workflow_execution_control c WHERE c.execution_id=e.id),e.frozen_json
            FROM executions e JOIN tasks t ON t.id=e.task_id JOIN projects p ON p.id=t.project_id
            JOIN workflow_revisions r ON r.id=e.workflow_revision_id WHERE e.id=?1",
        [execution],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        },
    )?;
    let frozen: Value = serde_json::from_str(&frozen)?;
    let exhausted = if let Some(limit) = frozen["soft_token_budget"].as_i64() {
        let used: i64 = tx.query_row(&format!("{EXECUTION_TOKENS}?1"), [execution], |row| {
            row.get(0)
        })?;
        used >= limit
    } else {
        false
    };
    let root = serde_json::from_value(frozen["workflow_inputs"].clone())?;
    let mut statement = tx.prepare(
        "SELECT id,kind,state,config_json,ready_at_ms,node_key,COALESCE(result_json,'null'),
        EXISTS(SELECT 1 FROM worktrees w WHERE w.id=nodes.worktree_id AND w.state='needs_attention'),
        EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=nodes.id)
        FROM nodes WHERE execution_id=?1 ORDER BY node_key",
    )?;
    let mut nodes = statement
        .query_map([execution], |row| {
            let config: String = row.get(3)?;
            Ok(RuntimeNode {
                id: row.get(0)?,
                kind: row.get(1)?,
                state: row.get(2)?,
                config: serde_json::from_str(&config).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        3,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
                due: row.get(4)?,
                key: row.get(5)?,
                result: serde_json::from_str(&row.get::<_, String>(6)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        6,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?,
                prepared_prompt: None,
                prepared_integration: None,
                worktree_uncertain: row.get(7)?,
                paused: row.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut edges = BTreeMap::<String, Vec<String>>::new();
    let mut statement = tx.prepare("SELECT child_id,parent_id FROM node_edges WHERE execution_id=?1 ORDER BY child_id,parent_id")?;
    for edge in statement.query_map([execution], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (child, parent) = edge?;
        edges.entry(child).or_default().push(parent);
    }

    // A locally acknowledged decision can advance the graph while the
    // Scheduler is paused, but readiness waits for current admission.
    if frozen["verified_outputs"] == true {
        for node in nodes
            .iter_mut()
            .filter(|node| node.state == "succeeded" && node.kind == "agent")
        {
            node.result["outputs"] = verified_outputs(tx, &node.id)?;
        }
    }
    loop {
        let states: BTreeMap<_, _> = nodes
            .iter()
            .map(|node| (node.id.clone(), node.state.clone()))
            .collect();
        let outputs = nodes
            .iter()
            .filter(|node| node.state == "succeeded" && node.result["outputs"].is_object())
            .map(|node| (node.key.clone(), node.result["outputs"].clone()))
            .collect();
        let inputs = Inputs {
            root: &root,
            outputs: &outputs,
        };
        let failed = states.values().any(|state| state == "failed");
        let uncertain = states.values().any(|state| state == "blocked");
        let mut changed = false;
        for node in &mut nodes {
            let decision = if matches!(node.state.as_str(), "pending" | "ready" | "waiting_input")
                && (desired == "cancel" || failed && failure == "cancel_remaining")
            {
                Some(("cancelled", "dispatch_cancelled"))
            } else if node.state == "running"
                && (desired == "cancel" || failed && failure == "cancel_remaining")
            {
                Some(("cancelling", "cancellation_requested"))
            } else if exhausted
                && node.kind == "agent"
                && matches!(node.state.as_str(), "pending" | "ready")
            {
                Some(("failed", "execution_soft_token_budget_exhausted"))
            } else if node.state == "waiting_input" && node.due <= time {
                Some(("blocked", "gate_timed_out"))
            } else if matches!(node.state.as_str(), "pending" | "ready" | "waiting_input")
                && revoked
            {
                Some(("blocked", "workflow_revision_revoked"))
            } else if matches!(node.state.as_str(), "pending" | "ready") && node.worktree_uncertain
            {
                Some(("blocked", "worktree_provisioning_unverified"))
            } else if frozen["verified_outputs"] == true
                && matches!(node.state.as_str(), "ready" | "waiting_input")
                && node.config["workflow_v1"] == true
                && !matches!(prepare_node(node, &inputs), Ok(true))
            {
                Some(("blocked", "workflow_input_integrity_failed"))
            } else if node.state != "pending" || uncertain {
                None
            } else {
                let empty = Vec::new();
                let parents = edges.get(&node.id).unwrap_or(&empty);
                let skipped = node.config["allow_skipped"]
                    .as_array()
                    .context("missing skip policy")?;
                let allowed_skip =
                    |parent: &String| skipped.iter().any(|id| id.as_str() == Some(parent));
                if parents.iter().any(|id| {
                    matches!(states[id].as_str(), "failed" | "cancelled")
                        || states[id] == "skipped" && !allowed_skip(id)
                }) {
                    Some(("cancelled", "dependency_failed"))
                } else if control
                    && !node.paused
                    && time >= not_before
                    && parents.iter().all(|id| {
                        states[id] == "succeeded" || states[id] == "skipped" && allowed_skip(id)
                    })
                {
                    match prepare_node(node, &inputs) {
                        Ok(false) => Some(("skipped", "condition_false")),
                        Ok(true) if node.kind == "gate" => {
                            Some(("waiting_input", "operator_decision_required"))
                        }
                        Ok(true) => Some(("ready", "dependencies_satisfied")),
                        Err(_) => Some(("blocked", "workflow_input_unavailable")),
                    }
                } else {
                    None
                }
            };
            if let Some((state, reason)) = decision {
                set_node(tx, node, state, reason, &project, time)?;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    settle_unstarted(tx, execution, time)?;
    let has = |state: &str| nodes.iter().any(|node| node.state == state);
    let outcome = if has("running") || has("cancelling") {
        if desired == "cancel" {
            "cancelling"
        } else {
            "running"
        }
    } else if has("blocked") {
        "blocked"
    } else if desired == "cancel" {
        "cancelled"
    } else if has("ready") {
        "queued"
    } else if has("waiting_input") {
        "awaiting_review"
    } else if has("pending") {
        "queued"
    } else if has("failed")
        || has("cancelled")
        || !nodes
            .iter()
            .any(|node| node.kind == "agent" && node.state == "succeeded")
    {
        "failed"
    } else {
        "succeeded"
    };
    if outcome != previous {
        let terminal = matches!(outcome, "succeeded" | "failed" | "cancelled");
        let revision: i64 = tx.query_row("UPDATE executions SET state=?1,finished_ms=?2,revision=revision+1 WHERE id=?3 RETURNING revision",
            params![outcome,terminal.then_some(time),execution], |row| row.get(0))?;
        tx.execute("UPDATE tasks SET state=?1,desired_state=CASE WHEN ?1='cancelled' THEN 'cancel' WHEN ?2 THEN 'idle' ELSE desired_state END,
                   revision=revision+1,updated_ms=?3 WHERE id=?4",params![outcome,terminal,time,task])?;
        store::event(
            tx,
            "workflow.execution_transition",
            "execution",
            execution,
            revision,
            &project,
            &json!({"state":outcome}),
        )?;
    }
    Ok(())
}

pub(super) fn sweep(db: &mut Connection, time: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut statement = tx.prepare(&format!(
        "SELECT e.id FROM executions e JOIN workflow_revisions r ON r.id=e.workflow_revision_id
         JOIN tasks t ON t.id=e.task_id JOIN projects p ON p.id=t.project_id
         WHERE e.state IN ('queued','running','awaiting_review','cancelling')
          AND json_extract(e.frozen_json,'$.workflow_failure') IS NOT NULL AND (
              r.revoked_ms IS NOT NULL OR
              (json_extract(e.frozen_json,'$.soft_token_budget')<=({EXECUTION_TOKENS}e.id)
              AND EXISTS(SELECT 1 FROM nodes n WHERE n.execution_id=e.id AND n.kind='agent' AND n.state IN ('pending','ready'))) OR
              EXISTS(SELECT 1 FROM nodes n JOIN worktrees w ON w.id=n.worktree_id
                WHERE n.execution_id=e.id AND n.state IN ('pending','ready') AND w.state='needs_attention') OR
              EXISTS(SELECT 1 FROM nodes n WHERE n.execution_id=e.id AND n.state='waiting_input' AND n.ready_at_ms<=?1) OR
              (e.not_before_ms<=?1 AND p.state='enabled' AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
                AND NOT EXISTS(SELECT 1 FROM workflow_execution_control c WHERE c.execution_id=e.id)
                AND EXISTS(SELECT 1 FROM nodes n WHERE n.execution_id=e.id AND n.state='pending'
                 AND NOT EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=n.id)
                 AND NOT EXISTS(SELECT 1 FROM node_edges d JOIN nodes a ON a.id=d.parent_id WHERE d.child_id=n.id
                  AND a.state IN ('pending','ready','running','cancelling','waiting_input','retry_wait')))))
         ORDER BY e.created_ms,e.id LIMIT 32"))?;
    let ids = statement
        .query_map([time], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for id in ids {
        advance(&tx, &id, time)?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn dispatch(service: &mut Service, ns: &str, method: &str, p: &Value) -> Result<Value> {
    let id = uuid(p, "node_id")?;
    match method {
        "gate.get" => gate(&service.db, &id),
        "gate.resolve" => store::mutate(&mut service.db, ns, method, p, |tx| {
            let previous = gate(tx, &id)?;
            ensure!(
                previous["execution_id"] == uuid(p, "execution_id")?,
                "invalid_params: gate binding does not match Execution"
            );
            revision(
                p,
                previous["revision"]
                    .as_i64()
                    .context("missing gate revision")?,
            )?;
            let time = now();
            ensure!(
                previous["state"] == "waiting_input"
                    && previous["desired_state"] == "run"
                    && previous["revoked"] == false
                    && previous["deadline_ms"]
                        .as_i64()
                        .is_some_and(|deadline| deadline > time),
                "invalid_state: gate is not actionable"
            );
            let current = uuid(p, "execution_id")?;
            advance(tx, &current, time)?;
            ensure!(
                gate(tx, &id)?["state"] == "waiting_input",
                "invalid_state: gate inputs changed"
            );
            let action = p["decision"].as_str().context("invalid gate decision")?;
            let state = match action {
                "approve" => "succeeded",
                "reject" | "changes_requested" => "failed",
                _ => bail!("invalid_params: unsupported gate decision"),
            };
            let project = previous["project_id"]
                .as_str()
                .context("gate project missing")?;
            let execution = previous["execution_id"]
                .as_str()
                .context("gate execution missing")?;
            let mut decision =
                json!({"decision":action,"decided_ms":time,"execution_id":execution});
            if action == "approve" {
                let mut stmt = tx.prepare("WITH RECURSIVE ancestors(id) AS (
                    SELECT parent_id FROM node_edges WHERE execution_id=?1 AND child_id=?2
                    UNION SELECT e.parent_id FROM node_edges e JOIN ancestors a ON a.id=e.child_id WHERE e.execution_id=?1)
                    SELECT n.result_json FROM ancestors a JOIN nodes n ON n.id=a.id
                    WHERE n.kind='integrate' ORDER BY n.node_key")?;
                let candidates = stmt
                    .query_map(params![execution, id], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                if !candidates.is_empty() {
                    let repo = crate::service::repository(tx, project)?;
                    let candidates = candidates
                        .iter()
                        .map(|row| {
                            let result: Value = serde_json::from_str(row)?;
                            let candidate = &result["candidate"];
                            let oid = crate::service::field(candidate, "oid")?;
                            let reference = crate::service::field(candidate, "ref")?;
                            ensure!(
                                wmcterm_git::resolve_commit(&repo.root, reference)
                                    .is_ok_and(|current| current == oid),
                                "invalid_state: Integration candidate ref changed"
                            );
                            Ok(json!({"oid":oid,"ref":reference}))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    decision["candidates"] = json!(candidates);
                }
            }
            let rev: i64 = tx.query_row(
                "UPDATE nodes SET state=?1,revision=revision+1,result_json=?2,finished_ms=?3 WHERE id=?4 RETURNING revision",
                params![state,decision.to_string(),time,id],|row| row.get(0),
            )?;
            store::event(
                tx,
                "workflow.gate_decided",
                "node",
                &id,
                rev,
                project,
                &decision,
            )?;
            advance(tx, execution, time)?;
            gate(tx, &id)
        }),
        _ => bail!("method_not_found"),
    }
}

fn gate(db: &Connection, id: &str) -> Result<Value> {
    db.query_row(
        "SELECT e.id,t.project_id,n.state,n.revision,n.ready_at_ms,n.result_json,e.desired_state,r.revoked_ms IS NOT NULL
         FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
         JOIN workflow_revisions r ON r.id=e.workflow_revision_id
         WHERE n.id=?1 AND n.kind='gate' AND json_extract(n.config_json,'$.workflow_v1')=1",
        [id], |row| {
            let result: Option<String> = row.get(5)?;
            let result = result.map(|value|serde_json::from_str::<Value>(&value).map_err(|error|
                rusqlite::Error::FromSqlConversionFailure(5,rusqlite::types::Type::Text,Box::new(error)))).transpose()?;
            Ok(json!({"id":id,"execution_id":row.get::<_,String>(0)?,"project_id":row.get::<_,String>(1)?,
                      "state":row.get::<_,String>(2)?,"revision":row.get::<_,i64>(3)?,"deadline_ms":row.get::<_,i64>(4)?,
                      "result":result,"desired_state":row.get::<_,String>(6)?,"revoked":row.get::<_,bool>(7)?}))
        },
    ).optional()?.context("invalid_state: operator gate not found")
}

pub(super) fn control(service: &mut Service, ns: &str, method: &str, p: &Value) -> Result<Value> {
    let execution = uuid(p, "execution_id")?;
    let pause = method == "execution.pause";
    store::mutate(&mut service.db, ns, method, p, |tx| {
        let (current, project, state): (i64, String, String) = tx.query_row(
            "SELECT e.revision,t.project_id,e.state FROM executions e JOIN tasks t ON t.id=e.task_id
             WHERE e.id=?1 AND json_extract(e.frozen_json,'$.workflow_failure') IS NOT NULL",
            [&execution], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).context("invalid_state: expected a Workflow Execution")?;
        revision(p, current)?;
        ensure!(
            matches!(state.as_str(), "queued" | "running" | "awaiting_review"),
            "invalid_state: Execution has no pausable dispatch"
        );
        let time = now();
        let changed = if pause {
            tx.execute(
                "INSERT INTO workflow_execution_control VALUES (?1,?2) ON CONFLICT DO NOTHING",
                params![execution, time],
            )?
        } else {
            tx.execute(
                "DELETE FROM workflow_execution_control WHERE execution_id=?1",
                [&execution],
            )?
        };
        ensure!(
            changed == 1,
            "invalid_state: dispatch already has requested pause state"
        );
        tx.execute(
            "UPDATE executions SET revision=revision+1 WHERE id=?1",
            [&execution],
        )?;
        store::event(
            tx,
            if pause {
                "workflow.paused"
            } else {
                "workflow.resumed"
            },
            "execution",
            &execution,
            current + 1,
            &project,
            &json!({"paused":pause}),
        )?;
        if !pause {
            advance(tx, &execution, time)?;
        }
        let current: i64 = tx.query_row(
            "SELECT revision FROM executions WHERE id=?1",
            [&execution],
            |row| row.get(0),
        )?;
        Ok(json!({"id":execution,"paused":pause,"revision":current}))
    })
}

pub(super) fn node_control(
    service: &mut Service,
    ns: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    let node = uuid(p, "node_id")?;
    let execution = uuid(p, "execution_id")?;
    let pause = method == "node.pause";
    store::mutate(&mut service.db, ns, method, p, |tx| {
        let (current, project, state): (i64, String, String) = tx.query_row(
            "SELECT n.revision,t.project_id,n.state FROM nodes n JOIN executions e ON n.execution_id=e.id
             JOIN tasks t ON t.id=e.task_id WHERE n.id=?1 AND e.id=?2
             AND json_extract(n.config_json,'$.workflow_v1')=1",
            params![node,execution], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
        ).context("invalid_state: expected a Workflow Node in this Execution")?;
        revision(p, current)?;
        ensure!(
            matches!(state.as_str(), "pending" | "ready"),
            "invalid_state: node pause applies before dispatch or an actionable gate"
        );
        let time = now();
        let changed = if pause {
            tx.execute(
                "INSERT INTO workflow_node_control VALUES (?1,?2) ON CONFLICT DO NOTHING",
                params![node, time],
            )?
        } else {
            tx.execute(
                "DELETE FROM workflow_node_control WHERE node_id=?1",
                [&node],
            )?
        };
        ensure!(
            changed == 1,
            "invalid_state: node already has requested pause state"
        );
        tx.execute("UPDATE nodes SET revision=revision+1 WHERE id=?1", [&node])?;
        store::event(
            tx,
            if pause {
                "workflow.node_paused"
            } else {
                "workflow.node_resumed"
            },
            "node",
            &node,
            current + 1,
            &project,
            &json!({"execution_id":execution,"paused":pause}),
        )?;
        if !pause {
            advance(tx, &execution, time)?;
        }
        let revision: i64 =
            tx.query_row("SELECT revision FROM nodes WHERE id=?1", [&node], |r| {
                r.get(0)
            })?;
        Ok(json!({"id":node,"execution_id":execution,"paused":pause,"revision":revision}))
    })
}
