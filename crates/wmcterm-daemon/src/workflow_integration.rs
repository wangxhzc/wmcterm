//! Trusted Git integration jobs with durable intent and a private checkout.

use crate::{service::Service, store, workflow_runtime};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use uuid::Uuid;
use wmcterm_git::{Repository, WorkflowMerge, WorkflowMergeInput};

struct Job {
    operation: String,
    execution: String,
    node: String,
    project: String,
    base: String,
    reference: String,
    checkout: PathBuf,
    repository: Repository,
    commits: [Value; 2],
}

pub(super) fn start(service: Arc<Mutex<Service>>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        loop {
            let work = {
                let mut service = service.lock().unwrap();
                if service.stop {
                    break;
                }
                claim(&mut service)
            };
            match work {
                Ok(Some(job)) => {
                    let result = merge(&job);
                    let mut service = service.lock().unwrap();
                    if let Err(error) = settle(&mut service.db, &job, result) {
                        crate::runner::log_runtime_error(
                            "workflow_integration_settle",
                            None,
                            &error,
                        );
                    }
                }
                Ok(None) => thread::sleep(Duration::from_millis(150)),
                Err(error) => {
                    crate::runner::log_runtime_error("workflow_integration_claim", None, &error);
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
    })
}

fn claim(service: &mut Service) -> Result<Option<Job>> {
    if service.production_dispatch && service.production_block_reason()?.is_some() {
        return Ok(None);
    }
    let area = service.root.join("integration-checkouts");
    crate::server::private_directory(&area, unsafe { libc::geteuid() })?;
    let tx = service
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let time = store::now();
    let item: Option<(String,String,String,String)> = tx.query_row(
        "SELECT n.id,e.id,t.project_id,e.base_oid
         FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
         JOIN projects p ON p.id=t.project_id JOIN workflow_revisions w ON w.id=e.workflow_revision_id
         WHERE n.kind='integrate' AND n.state='ready' AND n.ready_at_ms<=?1
         AND e.state IN ('queued','running') AND e.desired_state='run' AND t.desired_state='run'
         AND p.state='enabled' AND w.revoked_ms IS NULL
         AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
         AND NOT EXISTS(SELECT 1 FROM workflow_execution_control WHERE execution_id=e.id)
         AND NOT EXISTS(SELECT 1 FROM workflow_node_control WHERE node_id=n.id)
         AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=e.id AND b.state='blocked')
         AND NOT EXISTS(SELECT 1 FROM operation_intents op WHERE op.kind='workflow.integrate'
            AND op.resource_id=n.id)
         ORDER BY e.created_ms,n.id LIMIT 1",[time],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let Some((node, execution, project, base)) = item else {
        return Ok(None);
    };
    workflow_runtime::advance(&tx, &execution, time)?;
    let raw: Option<String> = tx
        .query_row(
            "SELECT result_json FROM nodes WHERE id=?1 AND state='ready'
         AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=?2 AND b.state='blocked')",
            params![node, execution],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        tx.commit()?;
        return Ok(None);
    };
    let prepared: Value = serde_json::from_str(&raw)?;
    let commits: [Value; 2] = serde_json::from_value(prepared["integration_inputs"].clone())?;
    let repository = crate::service::repository(&tx, &project)?;
    let operation = Uuid::new_v4().to_string();
    let reference = format!("refs/wmcterm/integrations/{operation}");
    let checkout = area.join(&operation);
    tx.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
        VALUES (?1,'workflow.integrate','node',?2,?3,'dispatching',?4,?5,?5)",
        params![operation,node,service.epoch,json!({"base_oid":base,"inputs":commits,"publication_ref":reference}).to_string(),time])?;
    record(
        &tx,
        &execution,
        &node,
        &project,
        "running",
        time,
        &json!({"operation_id":operation}),
    )?;
    tx.commit()?;
    Ok(Some(Job {
        operation,
        execution,
        node,
        project,
        base,
        reference,
        checkout,
        repository,
        commits,
    }))
}

fn merge(job: &Job) -> Result<WorkflowMerge> {
    let parse = |value: &Value, index: usize| -> Result<(String, String, String)> {
        ensure!(
            value["base_oid"] == job.base,
            "Integration input has the wrong base"
        );
        let source = crate::service::field(value, "source_ref")?;
        ensure!(
            wmcterm_git::resolve_commit(&job.repository.root, source)? == job.base,
            "source branch advanced after capture"
        );
        let id = crate::service::uuid(value, "worktree_id")?;
        let area = job.checkout.parent().context("Integration area missing")?;
        let root = area
            .parent()
            .context("daemon data root missing")?
            .join("worktrees");
        let checkout = root.join(id);
        let repo = wmcterm_git::discover(&checkout)?;
        ensure!(
            repo.root == checkout && repo.identity == job.repository.identity,
            "Integration input Worktree identity changed"
        );
        ensure!(
            wmcterm_git::worktrees(&repo.root)?
                .iter()
                .any(|entry| entry.path == checkout
                    && entry.head == job.base
                    && entry.branch.as_deref() == Some(source)),
            "Integration input Worktree branch changed"
        );
        let scratch = area.join(format!("{}-verify-{index}", job.operation));
        std::fs::DirBuilder::new().mode(0o700).create(&scratch)?;
        let captured = wmcterm_git::freeze(
            &repo,
            &job.base,
            wmcterm_git::Comparison::Base,
            true,
            false,
            &scratch,
        );
        let cleaned = std::fs::remove_dir_all(&scratch);
        let captured = captured?;
        cleaned?;
        ensure!(
            captured.head_oid == job.base && value["tree_oid"] == captured.working_oid,
            "Integration input Worktree content changed"
        );
        Ok((
            crate::service::field(value, "ref")?.to_owned(),
            crate::service::field(value, "oid")?.to_owned(),
            source.to_owned(),
        ))
    };
    let left = parse(&job.commits[0], 0)?;
    let right = parse(&job.commits[1], 1)?;
    wmcterm_git::merge_workflow_commits(
        &job.repository,
        &job.base,
        [
            WorkflowMergeInput {
                reference: &left.0,
                oid: &left.1,
                source_branch: &left.2,
            },
            WorkflowMergeInput {
                reference: &right.0,
                oid: &right.1,
                source_branch: &right.2,
            },
        ],
        &job.reference,
        &job.checkout,
    )
}

fn settle(db: &mut Connection, job: &Job, result: Result<WorkflowMerge>) -> Result<()> {
    let (operation_state, node_state, details) = match result {
        Ok(WorkflowMerge::Merged(commit)) => (
            "done",
            "succeeded",
            json!({"kind":"git_commit","oid":commit.oid,"tree_oid":commit.tree,"base_oid":job.base,"ref":job.reference}),
        ),
        Ok(WorkflowMerge::Conflict(paths)) => (
            "failed",
            "blocked",
            json!({"reason_code":"integration_conflict","paths":paths.iter().map(|p|crate::diff::path_label(p)).collect::<Vec<_>>(),
                "checkout":job.checkout}),
        ),
        Err(error) => {
            crate::runner::log_runtime_error("workflow_integration_git", None, &error);
            (
                "uncertain",
                "blocked",
                json!({"reason_code":"integration_unverified"}),
            )
        }
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let time = store::now();
    let changed = tx.execute("UPDATE operation_intents SET state=?1,outcome_json=?2,updated_ms=?3
        WHERE id=?4 AND state='dispatching' AND daemon_epoch=(SELECT daemon_epoch FROM service_meta WHERE singleton=1)",
        params![operation_state,details.to_string(),time,job.operation])?;
    ensure!(changed == 1, "stale Integration intent");
    let result = json!({"operation_id":job.operation,"candidate":details,"reason_code":details["reason_code"]});
    record(
        &tx,
        &job.execution,
        &job.node,
        &job.project,
        node_state,
        time,
        &result,
    )?;
    tx.commit()?;
    if node_state == "succeeded" {
        std::fs::remove_dir_all(&job.checkout)?;
    }
    Ok(())
}

fn record(
    tx: &Transaction<'_>,
    execution: &str,
    node: &str,
    project: &str,
    state: &str,
    time: i64,
    result: &Value,
) -> Result<()> {
    let revision: i64 = tx.query_row(
        "UPDATE nodes SET state=?1,result_json=?2,revision=revision+1,
        finished_ms=CASE WHEN ?1='succeeded' THEN ?3 END WHERE id=?4 RETURNING revision",
        params![state, result.to_string(), time, node],
        |r| r.get(0),
    )?;
    store::event(
        tx,
        "workflow.integration_transition",
        "node",
        node,
        revision,
        project,
        &json!({"state":state,"operation_id":result["operation_id"]}),
    )?;
    workflow_runtime::advance(tx, execution, time)
}

pub(super) fn recover(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let entries = {
        let mut stmt = tx.prepare("SELECT o.id,n.id,e.id,t.project_id FROM operation_intents o
           JOIN nodes n ON n.id=o.resource_id JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
           WHERE o.kind='workflow.integrate' AND o.state='dispatching'")?;
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (operation, node, execution, project) in entries {
        let time = store::now();
        let result =
            json!({"reason_code":"integration_restart_unverified","operation_id":operation});
        tx.execute("UPDATE operation_intents SET state='uncertain',outcome_json=?1,updated_ms=?2 WHERE id=?3",
            params![result.to_string(),time,operation])?;
        record(&tx, &execution, &node, &project, "blocked", time, &result)
            .context("quarantine Integration")?;
    }
    tx.commit()?;
    Ok(())
}
