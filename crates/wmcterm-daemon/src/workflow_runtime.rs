//! Transactional execution of the admitted subset of the Workflow DSL.

use crate::{
    service::{Service, revision, uuid},
    store::{self, now},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use uuid::Uuid;
use wmcterm_orchestration::workflow::{
    Binding, Failure, Kind, Output, Scalar, ValueType, Workflow, Workspace, render_template,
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
        let recipe = node
            .check
            .as_deref()
            .filter(|key| *key != "git-diff-check")
            .map(|key| crate::test_recipe::get(db, project, key))
            .transpose()?;
        ensure!(
            recipe
                .as_ref()
                .zip(workflow.resources.as_ref())
                .is_none_or(|(recipe, budget)| recipe.fits(budget)),
            "invalid_state: test recipe exceeds Workflow resource budget"
        );
        ensure!(
            !node.outputs.contains_key("test_report"),
            "invalid_state: test_report is reserved"
        );
        ensure!(
            (node.kind == Kind::Agent
                && matches!(
                    node.workspace,
                    Workspace::TaskWrite | Workspace::BranchWrite
                )
                || node.kind == Kind::Agent
                    && node.workspace == Workspace::SnapshotRead
                    && compiled.agent.as_ref().is_some_and(
                        |p| p.definition.role == "planner" && p.definition.max_turns == 1
                    ))
                || (node.kind == Kind::Gate)
                || (node.kind == Kind::Check
                    && (node.check.as_deref() == Some("git-diff-check") || recipe.is_some())
                    && (node.outputs.is_empty() || recipe.is_some())
                    && node.timeout_seconds.is_none())
                || (node.kind == Kind::Review
                    && node.workspace == Workspace::SnapshotRead
                    && node.outputs.is_empty())
                || (node.kind == Kind::Integrate
                    && (1..=2).contains(&node.inputs.len())
                    && node
                        .outputs
                        .values()
                        .all(|out| out.source == "managed.snapshot")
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
                if let Some(name) = output.source.strip_prefix("file.") {
                    return node.kind == Kind::Check && output.kind == ValueType::Artifact
                        && recipe.as_ref().is_some_and(|recipe| recipe.files.contains_key(name));
                }
                matches!(
                    (output.source.as_str(), output.kind),
                    ("result.status", ValueType::String)
                        | ("result.succeeded", ValueType::Bool)
                        | ("result.plan", ValueType::String)
                        | ("managed.commit", ValueType::GitCommit)
                        | ("managed.snapshot", ValueType::Snapshot) if node.kind == Kind::Integrate || output.source != "managed.snapshot"
                )
            }),
            "invalid_state: nodes.{} requires an unsupported artifact executor",
            node.id
        );
        ensure!(
            !node
                .outputs
                .values()
                .any(|output| output.source == "result.plan")
                || compiled
                    .agent
                    .as_ref()
                    .is_some_and(|p| p.definition.role == "planner"),
            "invalid_state: plans require the dedicated Planner role"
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
                           "timeout_seconds":node.timeout_seconds,"test_recipe":recipe,"gate_policy":node.gate,"allow_skipped":allowed,"bindings":node.inputs,"outputs":node.outputs}),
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
                Kind::Review => "review",
                Kind::Check => "check",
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
    prepared_snapshot: Option<Value>,
    prepared_files: Option<Value>,
    worktree_uncertain: bool,
    paused: bool,
    inherited_node: Option<String>,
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
    if matches!(node.kind.as_str(), "review" | "check")
        || node.config["gate_policy"] == "review_approval"
    {
        let reference = bindings
            .get("snapshot")
            .and_then(|binding| binding.reference.as_deref())
            .context("missing candidate snapshot reference")?;
        let ["nodes", source, "outputs", alias] = reference.split('.').collect::<Vec<_>>()[..]
        else {
            bail!("invalid candidate snapshot reference");
        };
        let candidate = inputs
            .outputs
            .get(source)
            .and_then(|out| out.get(alias))
            .context("candidate snapshot output missing")?;
        ensure!(
            candidate["snapshot_id"].is_string() && candidate["oid"].is_string(),
            "invalid candidate snapshot output"
        );
        if node.kind == "check" && !node.config["test_recipe"].is_null() {
            let mut files = serde_json::Map::new();
            for (name, binding) in bindings
                .iter()
                .filter(|(name, _)| name.as_str() != "snapshot")
            {
                let reference = binding
                    .reference
                    .as_deref()
                    .context("missing file reference")?;
                let ["nodes", producer, "outputs", artifact] =
                    reference.split('.').collect::<Vec<_>>()[..]
                else {
                    bail!("invalid file input reference");
                };
                let item = inputs
                    .outputs
                    .get(producer)
                    .and_then(|outputs| outputs.get(artifact))
                    .filter(|item| {
                        item["kind"] == "file" && item["snapshot_id"] == candidate["snapshot_id"]
                    })
                    .context("missing compatible file artifact")?;
                files.insert(name.clone(), item.clone());
            }
            node.prepared_files = Some(Value::Object(files));
        }
        node.prepared_snapshot = Some(candidate.clone());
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
                "result.plan" => {
                    let plan: Option<String> = tx.query_row(
                        "SELECT json_extract(effective_json,'$.verified_plan')
                        FROM runs WHERE id=?1",
                        [run],
                        |r| r.get(0),
                    )?;
                    plan.map_or(Value::Null, Value::String)
                }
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
    if matches!(state, "ready" | "waiting_input")
        && let Some(candidate) = node.prepared_snapshot.take()
    {
        let snapshot = uuid(&candidate, "snapshot_id")?;
        let commit = crate::service::field(&candidate, "oid")?;
        let scope:Option<String>=tx.query_row(
            "SELECT d.execution_id FROM diff_snapshots d JOIN diff_review_artifacts a ON a.snapshot_id=d.id
             JOIN nodes n ON n.execution_id=d.execution_id WHERE d.id=?1 AND d.head_oid=?2 AND n.id=?3 AND d.status='ready'",
             params![snapshot,commit,node.id],|r|r.get(0)).optional()?;
        let execution = scope.context("candidate snapshot is unavailable in this Execution")?;
        if node.kind == "review" {
            let review = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO reviews (id,execution_id,snapshot_id,node_id,state,created_ms,updated_ms)
                VALUES (?1,?2,?3,?4,'queued',?5,?5) ON CONFLICT(node_id) DO NOTHING",
                params![review,execution,snapshot,node.id,time])?;
            result["dispatch_prompt"] = json!("Review the frozen Workflow candidate.");
        }
        result["file_inputs"] = node.prepared_files.take().unwrap_or(Value::Null);
        result["snapshot_id"] = json!(snapshot);
        result["candidate"] = candidate;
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

pub(super) fn candidate_artifact(
    tx: &Transaction<'_>,
    execution: &str,
    node: &str,
    snapshot: &str,
    producer: (&str, Option<&str>, Option<&str>),
    value: &Value,
    time: i64,
) -> Result<()> {
    let (name, operation, run) = producer;
    let payload = serde_json::to_vec(value)?;
    tx.execute(
        "INSERT INTO workflow_candidate_artifacts VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            Uuid::new_v4().to_string(),
            execution,
            node,
            name,
            snapshot,
            operation,
            run,
            payload,
            store::digest(&payload),
            time
        ],
    )?;
    Ok(())
}

fn candidate_payload(
    db: &Connection,
    execution: &str,
    node: &str,
    name: &str,
) -> Result<Option<Value>> {
    let found=db.query_row("SELECT id,snapshot_id,operation_id,run_id,payload,sha256 FROM workflow_candidate_artifacts
        WHERE execution_id=?1 AND node_id=?2 AND name=?3",params![execution,node,name],|r|Ok((
            r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,
            r.get::<_,Vec<u8>>(4)?,r.get::<_,String>(5)?,
        ))).optional()?;
    let Some((id, snapshot, operation, run, payload, hash)) = found else {
        return Ok(None);
    };
    ensure!(
        store::digest(&payload) == hash,
        "artifact integrity mismatch"
    );
    Ok(Some(
        json!({"execution_id":execution,"node_id":node,"name":name,"artifact_id":id,
        "snapshot_id":snapshot,"sha256":hash,"bytes":payload.len(),"media_type":"application/json",
        "producer_run_id":run,"producer_operation_id":operation,"value":serde_json::from_slice::<Value>(&payload)?}),
    ))
}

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
                "SELECT page_key,node_id,name,id,digest,bytes,run_id,created_ms,snapshot,operation,media_type FROM (
                    SELECT n.id||':'||l.name page_key,n.id node_id,l.name,a.id,a.digest,a.bytes,r.id run_id,
                        p.created_ms,NULL snapshot,NULL operation,'application/json' media_type {ARTIFACT_SCOPE} WHERE e.id=?1
                    UNION ALL SELECT node_id||':'||name,node_id,name,id,sha256,length(payload),run_id,created_ms,
                        snapshot_id,operation_id,'application/json' FROM workflow_candidate_artifacts WHERE execution_id=?1
                    UNION ALL SELECT node_id||':'||name,node_id,name,id,sha256,bytes,NULL,created_ms,
                        snapshot_id,operation_id,media_type FROM workflow_file_artifacts WHERE execution_id=?1)
                 WHERE page_key>?2 AND (?4 IS NULL OR node_id=?4) ORDER BY page_key LIMIT ?3"
            ))?;
            let mut items = statement
                .query_map(params![execution, after, limit + 1, node], |row| {
                    Ok(
                        json!({"key":row.get::<_,String>(0)?,"node_id":row.get::<_,String>(1)?,
                    "name":row.get::<_,String>(2)?,"artifact_id":row.get::<_,String>(3)?,
                    "sha256":row.get::<_,String>(4)?,"bytes":row.get::<_,u64>(5)?,
                    "producer_run_id":row.get::<_,Option<String>>(6)?,"created_ms":row.get::<_,i64>(7)?,
                    "media_type":row.get::<_,String>(10)?,"execution_id":execution,"snapshot_id":row.get::<_,Option<String>>(8)?,"producer_operation_id":row.get::<_,Option<String>>(9)?}),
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
            if let Some(item) = candidate_payload(db, &execution, &node, name)? {
                return Ok(item);
            }
            if let Some(file) = crate::workflow_files::load(db, &execution, &node, name)? {
                return crate::workflow_files::page(file, request);
            }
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
        EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=nodes.id),inherited_node_id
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
                prepared_snapshot: None,
                prepared_files: None,
                worktree_uncertain: row.get(7)?,
                paused: row.get(8)?,
                inherited_node: row.get(9)?,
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
    for node in nodes
        .iter_mut()
        .filter(|node| node.inherited_node.is_some())
    {
        let inherited = node.inherited_node.as_deref().unwrap_or_default();
        node.result["outputs"] = verified_outputs(tx, inherited)?;
    }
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
            .map(|node| {
                (
                    node.id.clone(),
                    if node.inherited_node.is_some() {
                        "succeeded".to_string()
                    } else {
                        node.state.clone()
                    },
                )
            })
            .collect();
        let outputs = nodes
            .iter()
            .filter(|node| {
                (node.state == "succeeded" || node.inherited_node.is_some())
                    && node.result["outputs"].is_object()
            })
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
        || !nodes.iter().any(|node| {
            node.kind == "agent" && (node.state == "succeeded" || node.inherited_node.is_some())
        })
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
            if let Some(review) = workflow_gate_review(tx, &id)? {
                ensure!(
                    p["expected_review_revision"] == review["revision"],
                    "revision_conflict: stale Workflow Review"
                );
                let snapshot = uuid(&review, "snapshot_id")?;
                let review_node = uuid(&review, "node_id")?;
                let findings = candidate_payload(tx, execution, &review_node, "review_findings")?
                    .context("invalid_state: Workflow Review artifact missing")?;
                ensure!(
                    findings["snapshot_id"] == snapshot
                        && findings["value"]["snapshot_id"] == snapshot,
                    "invalid_state: Workflow Review candidate differs"
                );
                let mut checks = tx.prepare(
                    "SELECT n.id,n.state,n.config_json FROM node_edges edge JOIN nodes n ON n.id=edge.parent_id
                     JOIN nodes gate ON gate.id=edge.child_id
                     WHERE edge.child_id=?1 AND n.kind='check'
                     AND NOT (n.state='skipped' AND EXISTS (
                        SELECT 1 FROM json_each(gate.config_json,'$.allow_skipped') WHERE value=n.id
                     )) ORDER BY n.id",
                )?;
                let checks = checks
                    .query_map([&id], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                ensure!(
                    !checks.is_empty(),
                    "invalid_state: candidate has no trusted tests"
                );
                let (head,base,producer,pack,digest):(String,String,String,Vec<u8>,String)=tx.query_row(
                    "SELECT s.head_oid,s.base_oid,json_extract(o.input_json,'$.node_id'),a.pack,a.pack_digest
                     FROM diff_snapshots s JOIN diff_review_artifacts a ON a.snapshot_id=s.id
                     JOIN operation_intents o ON o.id=s.operation_id WHERE s.id=?1 AND s.execution_id=?2 AND s.status='ready'",
                    params![snapshot,execution],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)),
                ).context("invalid_state: frozen candidate pack missing")?;
                let candidate = candidate_payload(tx, execution, &producer, "candidate_snapshot")?
                    .context("invalid_state: candidate identity artifact missing")?;
                ensure!(
                    store::digest(&pack) == digest
                        && candidate["snapshot_id"] == snapshot
                        && candidate["value"]["oid"] == head
                        && candidate["value"]["base_oid"] == base,
                    "invalid_state: frozen candidate evidence changed"
                );
                for (test_node, state, config) in checks {
                    let test = candidate_payload(tx, execution, &test_node, "test_report")?
                        .context("invalid_state: trusted test report missing")?;
                    ensure!(
                        state == "succeeded"
                            && test["snapshot_id"] == snapshot
                            && test["value"]["candidate_oid"] == head
                            && test["value"]["base_oid"] == base
                            && test["value"]["exit_code"] == 0,
                        "invalid_state: candidate has no passed trusted test"
                    );
                    let config: Value = serde_json::from_str(&config)?;
                    if !config["test_recipe"].is_null() {
                        crate::test_recipe::verify_report(
                            &config["test_recipe"],
                            &test["value"]["project_test"],
                        )?;
                    }
                }
                let mapped = match action {
                    "approve" => "approved",
                    "reject" => "rejected",
                    _ => "changes_requested",
                };
                let review_id = uuid(&review, "id")?;

                let current_execution: i64 = tx.query_row(
                    "SELECT revision FROM executions WHERE id=?1",
                    [execution],
                    |r| r.get(0),
                )?;
                ensure!(tx.execute("UPDATE reviews SET state=?1,revision=revision+1,updated_ms=?2 WHERE id=?3 AND state='reviewed'",
                    params![mapped,time,review_id])?==1,"invalid_state: Workflow Review unavailable");
                tx.execute("INSERT INTO review_decisions(id,review_id,validation_snapshot_id,expected_revision,
                    expected_execution_revision,decision,note,state,created_ms,finished_ms)
                    VALUES (?1,?2,?3,?4,?5,?6,'','applied',?7,?7)",
                    params![Uuid::new_v4().to_string(),review_id,snapshot,review["revision"].as_i64(),
                        current_execution,mapped,time])?;
                decision["review_id"] = json!(review_id);
                decision["snapshot_id"] = json!(snapshot);
                decision["review_revision"] = review["revision"].clone();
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

fn workflow_gate_review(db: &Connection, id: &str) -> Result<Option<Value>> {
    let policy: Option<String> = db.query_row(
        "SELECT json_extract(config_json,'$.gate_policy') FROM nodes WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    if policy.as_deref() != Some("review_approval") {
        return Ok(None);
    }
    let review=db.query_row("SELECT r.id,r.snapshot_id,r.revision,r.state,r.node_id FROM nodes n
        JOIN node_edges d ON d.child_id=n.id AND d.execution_id=n.execution_id
        JOIN reviews r ON r.node_id=d.parent_id AND r.execution_id=n.execution_id
        JOIN diff_snapshots ds ON ds.id=r.snapshot_id AND ds.execution_id=n.execution_id AND ds.status='ready'
        WHERE n.id=?1 AND r.snapshot_id=json_extract(n.result_json,'$.snapshot_id') ORDER BY r.id LIMIT 1",
        [id],|r|Ok(json!({"id":r.get::<_,String>(0)?,"snapshot_id":r.get::<_,String>(1)?,
            "revision":r.get::<_,i64>(2)?,"state":r.get::<_,String>(3)?,"node_id":r.get::<_,String>(4)?}))).optional()?;
    Ok(Some(review.context(
        "invalid_state: no Review for Workflow candidate",
    )?))
}

fn gate(db: &Connection, id: &str) -> Result<Value> {
    let mut item = db.query_row(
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
    ).optional()?.context("invalid_state: operator gate not found")?;
    if item["state"] == "waiting_input"
        && let Some(review) = workflow_gate_review(db, id)?
    {
        item["review"] = review;
    }
    Ok(item)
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

pub(super) fn plan_selective_retry(
    tx: &Transaction<'_>,
    execution: &str,
    parent: &str,
    selected: &Value,
    now: i64,
) -> Result<Value> {
    let selection: Vec<String> = serde_json::from_value(selected.clone())?;
    let mut rerun: BTreeSet<_> = selection.iter().cloned().collect();
    ensure!(
        !rerun.is_empty() && rerun.len() == selection.len(),
        "invalid_state: select distinct workflow nodes"
    );
    let (unchanged, project, base): (bool, String, String) = tx.query_row(
        "SELECT COALESCE(e.workflow_revision_id=prior.workflow_revision_id AND e.base_oid=prior.base_oid
          AND e.primary_worktree_id=prior.primary_worktree_id
          AND json_extract(e.frozen_json,'$.workflow_inputs')=json_extract(prior.frozen_json,'$.workflow_inputs')
          AND json_extract(e.frozen_json,'$.spec')=json_extract(prior.frozen_json,'$.spec'),0),t.project_id,e.base_oid
          FROM executions e JOIN executions prior ON prior.id=e.parent_execution_id AND prior.id=?2
          AND prior.task_id=e.task_id JOIN tasks t ON t.id=e.task_id WHERE e.id=?1",
        params![execution,parent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    )?;
    let mut stmt = tx.prepare(
        "SELECT n.node_key,n.id,n.config_json,old.id,COALESCE(old.inherited_node_id,old.id),
            COALESCE(json_remove(old.config_json,'$.allow_skipped','$.test_recipe')=json_remove(n.config_json,'$.allow_skipped','$.test_recipe')
                AND n.kind='agent' AND old.agent_revision_id=n.agent_revision_id
                AND (old.state='succeeded' OR old.inherited_node_id IS NOT NULL),0)
          FROM nodes n LEFT JOIN nodes old ON old.execution_id=?2 AND old.node_key=n.node_key
          WHERE n.execution_id=?1 ORDER BY n.node_key",
    )?;
    let nodes = stmt
        .query_map(params![execution, parent], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        rerun
            .iter()
            .all(|key| nodes.iter().any(|node| &node.0 == key)),
        "invalid_state: selected node is absent from the frozen workflow"
    );
    let mut reusable = BTreeMap::new();
    for (key, id, config, old, source, policy_matches) in nodes {
        if rerun.contains(&key) {
            continue;
        }
        let config: Value = serde_json::from_str(&config)?;
        let Some((old, source)) = old.zip(source).filter(|_| unchanged && policy_matches) else {
            rerun.insert(key);
            continue;
        };
        let output = verified_outputs(tx, &source)?;
        let mut commit = false;
        let complete = config["outputs"].as_object().is_some_and(|declared| {
            !declared.is_empty()
                && declared.iter().all(|(name, spec)| {
                    let Some(value) = output.get(name).filter(|value| !value.is_null()) else {
                        return false;
                    };
                    match spec["source"].as_str() {
                        Some("managed.commit") if config["workspace"] == "branch_write" => {
                            commit = true;
                            pinned_reusable_commit(tx, &project, &source, &base, value)
                                .unwrap_or(false)
                        }
                        Some(source) if source.starts_with("result.") => true,
                        _ => false,
                    }
                })
        }) && (config["workspace"] == "snapshot_read" || commit);
        if complete {
            reusable.insert(key, (id, old, source));
        } else {
            rerun.insert(key);
        }
    }
    let mut stmt = tx.prepare(
        "SELECT child.node_key,parent.node_key FROM node_edges edge
         JOIN nodes child ON child.id=edge.child_id JOIN nodes parent ON parent.id=edge.parent_id
         WHERE edge.execution_id=?1",
    )?;
    let edges = stmt
        .query_map([execution], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    loop {
        let required: Vec<_> = edges
            .iter()
            .filter_map(|(child, parent)| rerun.contains(parent).then_some(child.clone()))
            .collect();
        let before = rerun.len();
        rerun.extend(required);
        if rerun.len() == before {
            break;
        }
    }

    let mut reused = BTreeMap::new();
    for (key, (id, old, source)) in reusable {
        if rerun.contains(&key) {
            continue;
        }
        let evidence = json!({"reason_code":"verified_artifacts_reused","source_node_id":source,
            "parent_node_id":old,"parent_execution_id":parent});
        let revision: i64 = tx.query_row(
            "UPDATE nodes SET state='skipped',inherited_node_id=?2,finished_ms=?3,
                revision=revision+1,result_json=?4 WHERE id=?1 RETURNING revision",
            params![id, source, now, evidence.to_string()],
            |r| r.get(0),
        )?;
        store::event(
            tx,
            "workflow.node_reused",
            "node",
            &id,
            revision,
            &project,
            &evidence,
        )?;
        reused.insert(key, evidence);
    }
    let plan = json!({"parent_execution_id":parent,"selected_nodes":selection,
        "rerun_nodes":rerun,"reused_nodes":reused});
    tx.execute(
        "UPDATE executions SET frozen_json=json_set(frozen_json,'$.selective_retry',json(?2)) WHERE id=?1",
        params![execution,plan.to_string()],
    )?;
    Ok(plan)
}

fn pinned_reusable_commit(
    db: &Connection,
    project: &str,
    producer: &str,
    base: &str,
    artifact: &Value,
) -> Result<bool> {
    let worktree = uuid(artifact, "worktree_id")?;
    let (path, branch): (Vec<u8>, String) = db.query_row(
        "SELECT w.path,w.branch_ref FROM nodes n JOIN worktrees w ON w.id=n.worktree_id
         WHERE n.id=?1 AND w.id=?2 AND w.project_id=?3 AND w.origin='managed' AND w.state='ready'
         AND NOT EXISTS(SELECT 1 FROM worktree_claims c WHERE c.worktree_id=w.id)",
        params![producer, worktree, project],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let repository = crate::service::repository(db, project)?;
    let reference = crate::service::field(artifact, "ref")?;
    let oid = crate::service::field(artifact, "oid")?;
    let checkout = Path::new(std::ffi::OsStr::from_bytes(&path));
    Ok(artifact["kind"] == "git_commit"
        && artifact["base_oid"] == base && artifact["source_ref"] == branch
        && reference.starts_with("refs/wmcterm/commits/")
            // Every integration validates the source Worktree again before publishing the candidate.
        && wmcterm_git::discover(checkout)?.identity == repository.identity
        && wmcterm_git::resolve_commit(checkout, "HEAD")? == base
        && wmcterm_git::resolve_commit(&repository.root, &branch)? == base
        && wmcterm_git::resolve_commit(&repository.root, reference)? == oid)
}
