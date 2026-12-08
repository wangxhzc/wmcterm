//! Trusted Git integration jobs with durable intent and a private checkout.

use crate::{
    service::{Service, revision, uuid},
    store, workflow_runtime,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::Read,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use uuid::Uuid;
use wmcterm_git::{ConflictResolution, Repository, WorkflowMerge, WorkflowMergeInput};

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
    edits: Option<ConflictResolution>,
}

enum IntegrationResult {
    Merged(wmcterm_git::WorkflowCommit, Box<wmcterm_git::FrozenDiff>),
    Conflict(Vec<Vec<u8>>),
}

fn capture(job: &Job) -> Result<IntegrationResult> {
    match merge(job)? {
        WorkflowMerge::Conflict(paths) => Ok(IntegrationResult::Conflict(paths)),
        WorkflowMerge::Merged(commit) => {
            let scratch = job.checkout.join("candidate-capture");
            std::fs::DirBuilder::new().mode(0o700).create(&scratch)?;
            let diff = wmcterm_git::freeze_workflow_candidate(
                &job.repository,
                &job.base,
                &commit.oid,
                &scratch,
            )?;
            ensure!(
                diff.working_oid == commit.tree,
                "candidate tree changed during capture"
            );
            Ok(IntegrationResult::Merged(commit, Box::new(diff)))
        }
    }
}

enum TrustedJob {
    Integration(Box<Job>),
    Check(Box<CheckJob>),
}

pub(super) fn start(service: Arc<Mutex<Service>>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        loop {
            let work = {
                let mut service = service.lock().unwrap();
                if service.stop {
                    break;
                }
                match claim_check(&mut service) {
                    Ok(Some(job)) => Ok(Some(TrustedJob::Check(Box::new(job)))),
                    Ok(None) => claim(&mut service)
                        .map(|job| job.map(|job| TrustedJob::Integration(Box::new(job)))),
                    Err(error) => Err(error),
                }
            };
            match work {
                Ok(Some(TrustedJob::Integration(job))) => {
                    let result = capture(&job);
                    let mut service = service.lock().unwrap();
                    if let Err(error) = settle(&mut service.db, &job, result) {
                        crate::runner::log_runtime_error(
                            "workflow_integration_settle",
                            None,
                            &error,
                        );
                    }
                }
                Ok(Some(TrustedJob::Check(job))) => {
                    let result = job.run();
                    let mut service = service.lock().unwrap();
                    if let Err(error) = job.settle(&mut service.db, result) {
                        crate::runner::log_runtime_error("workflow_check_settle", None, &error);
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
    if let Some(job) = claim_resolution(&tx, &service.epoch, &area, time)? {
        tx.commit()?;
        return Ok(Some(job));
    }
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
    let input: Vec<Value> = serde_json::from_value(prepared["integration_inputs"].clone())?;
    let commits = match input.as_slice() {
        [only] => [only.clone(), only.clone()],
        [first, second] => [first.clone(), second.clone()],
        _ => anyhow::bail!("expected one or two Integration commits"),
    };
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
        edits: None,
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
        job.edits.as_ref(),
    )
}

fn settle(db: &mut Connection, job: &Job, result: Result<IntegrationResult>) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (operation_state, node_state, details) = match result {
        Ok(IntegrationResult::Merged(commit, diff)) => {
            let snapshot = crate::diff::publish_candidate(
                &tx,
                &job.execution,
                &job.node,
                &job.operation,
                &job.reference,
                *diff,
            )?;
            (
                "done",
                "succeeded",
                json!({"kind":"git_commit","oid":commit.oid,"tree_oid":commit.tree,
                "base_oid":job.base,"ref":job.reference,"snapshot_id":snapshot}),
            )
        }
        Ok(IntegrationResult::Conflict(paths)) => {
            let meta = std::fs::symlink_metadata(&job.checkout)?;
            (
                "failed",
                "blocked",
                json!({"reason_code":"integration_conflict",
                "paths":paths.iter().map(|p|crate::diff::path_label(p)).collect::<Vec<_>>(),
                "checkout":job.checkout,"paths_raw":paths,"checkout_device":meta.dev(),"checkout_inode":meta.ino()}),
            )
        }
        Err(error) => {
            crate::runner::log_runtime_error("workflow_integration_git", None, &error);
            (
                "uncertain",
                "blocked",
                json!({"reason_code":"integration_unverified"}),
            )
        }
    };
    let time = store::now();
    let changed = tx.execute("UPDATE operation_intents SET state=?1,outcome_json=?2,updated_ms=?3
        WHERE id=?4 AND state='dispatching' AND daemon_epoch=(SELECT daemon_epoch FROM service_meta WHERE singleton=1)",
        params![operation_state,details.to_string(),time,job.operation])?;
    ensure!(changed == 1, "stale Integration intent");
    let mut candidate = details.clone();
    if let Some(fields) = candidate.as_object_mut() {
        for internal in ["paths_raw", "checkout_device", "checkout_inode"] {
            fields.remove(internal);
        }
    }
    let mut result = json!({"operation_id":job.operation,"candidate":candidate,"reason_code":details["reason_code"]});
    if node_state == "succeeded" {
        let snapshot = uuid(&details, "snapshot_id")?;
        workflow_runtime::candidate_artifact(
            &tx,
            &job.execution,
            &job.node,
            &snapshot,
            ("candidate_snapshot", Some(&job.operation), None),
            &details,
            time,
        )?;
    }
    if node_state == "succeeded" {
        let raw: String = tx.query_row(
            "SELECT json_extract(config_json,'$.outputs') FROM nodes WHERE id=?1",
            [&job.node],
            |r| r.get(0),
        )?;
        let outputs: serde_json::Map<String, Value> = serde_json::from_str(&raw)?;
        result["outputs"] = Value::Object(
            outputs
                .keys()
                .map(|name| (name.clone(), details.clone()))
                .collect(),
        );
    }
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
           WHERE o.kind IN ('workflow.integrate','workflow.integrate.resolve','workflow.check') AND o.state='dispatching'")?;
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

fn claim_resolution(
    tx: &Transaction<'_>,
    epoch: &str,
    area: &std::path::Path,
    now: i64,
) -> Result<Option<Job>> {
    let item: Option<(String,String,String,String,String,String)> = tx.query_row(
        "SELECT o.id,n.id,e.id,t.project_id,e.base_oid,o.input_json
         FROM operation_intents o JOIN nodes n ON n.id=o.resource_id JOIN executions e ON e.id=n.execution_id
         JOIN tasks t ON t.id=e.task_id JOIN projects p ON p.id=t.project_id
         JOIN workflow_revisions w ON w.id=e.workflow_revision_id
         WHERE o.kind='workflow.integrate.resolve' AND o.state='planned' AND n.state='blocked'
           AND e.state='blocked' AND e.desired_state='run' AND t.desired_state='run'
           AND p.state='enabled' AND w.revoked_ms IS NULL
           AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
           AND NOT EXISTS(SELECT 1 FROM workflow_execution_control WHERE execution_id=e.id)
           AND NOT EXISTS(SELECT 1 FROM nodes other WHERE other.execution_id=e.id AND other.id<>n.id AND other.state='blocked')
           ORDER BY o.created_ms,o.id LIMIT 1",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
    ).optional()?;
    let Some((operation, node, execution, project, base, raw)) = item else {
        return Ok(None);
    };
    let input: Value = serde_json::from_str(&raw)?;
    let edits = serde_json::to_vec(&input["edits"])?;
    ensure!(
        input["edits_sha256"] == store::digest(&edits),
        "Integration edits integrity mismatch"
    );
    let repository = crate::service::repository(tx, &project)?;
    tx.execute("UPDATE operation_intents SET state='dispatching',daemon_epoch=?1,updated_ms=?2 WHERE id=?3",
        params![epoch,now,operation])?;
    record(
        tx,
        &execution,
        &node,
        &project,
        "running",
        now,
        &json!({"operation_id":operation}),
    )?;
    Ok(Some(Job {
        reference: format!("refs/wmcterm/integrations/{operation}"),
        checkout: area.join(&operation),
        operation,
        execution,
        node,
        project,
        base,
        repository,
        commits: serde_json::from_value(input["inputs"].clone())?,
        edits: Some(serde_json::from_slice(&edits)?),
    }))
}

pub(super) fn conflict_control(
    service: &mut Service,
    ns: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    let execution = uuid(p, "execution_id")?;
    let node = uuid(p, "node_id")?;
    let area = service.root.join("integration-checkouts");
    let epoch = service.epoch.clone();
    store::mutate(&mut service.db, ns, method, p, |tx| {
        let (rev,project,result):(i64,String,String)=tx.query_row(
            "SELECT n.revision,t.project_id,n.result_json FROM nodes n JOIN executions e ON e.id=n.execution_id
             JOIN tasks t ON t.id=e.task_id WHERE n.id=?1 AND e.id=?2 AND n.kind='integrate'
             AND n.state='blocked' AND e.desired_state='run' AND t.desired_state='run'",
            params![node,execution],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
        ).context("invalid_state: Integration conflict unavailable")?;
        revision(p, rev)?;
        let result: Value = serde_json::from_str(&result)?;
        ensure!(
            result["reason_code"] == "integration_conflict",
            "invalid_state: expected a confirmed conflict"
        );
        let origin = uuid(&result, "operation_id")?;
        let checkout = area.join(&origin);
        let pending: Option<(String,String)> = tx.query_row(
            "SELECT id,kind FROM operation_intents WHERE resource_type='node' AND resource_id=?1
             AND kind IN ('workflow.conflict.edit','workflow.integrate.resolve') AND state='planned'",
            [&node],|r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        let time = store::now();
        let reply = if method == "integration.edit.begin" {
            ensure!(
                pending.is_none(),
                "invalid_state: conflict already reserved"
            );
            let lease = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
                VALUES (?1,'workflow.conflict.edit','node',?2,?3,'planned',?4,?5,?5)",
                params![lease,node,epoch,json!({"origin":origin}).to_string(),time])?;
            json!({"edit_id":lease,"checkout":checkout,"state":"editing"})
        } else {
            let lease = uuid(p, "edit_id")?;
            let (id, kind) = pending.context("invalid_state: conflict edit unavailable")?;
            ensure!(id == lease, "invalid_state: conflict edit lease changed");
            if method == "integration.edit.cancel" {
                tx.execute("UPDATE operation_intents SET state='failed',outcome_json=json_object('reason','operator_cancelled'),updated_ms=?1 WHERE id=?2",
                    params![time,lease])?;
                json!({"edit_id":lease,"state":"cancelled"})
            } else {
                ensure!(
                    kind == "workflow.conflict.edit",
                    "invalid_state: conflict edit already submitted"
                );
                let (input,evidence):(String,String)=tx.query_row(
                    "SELECT input_json,outcome_json FROM operation_intents WHERE id=?1 AND kind='workflow.integrate' AND state='failed'",
                    [&origin],|r|Ok((r.get(0)?,r.get(1)?)))?;
                let input: Value = serde_json::from_str(&input)?;
                let evidence: Value = serde_json::from_str(&evidence)?;
                let edits = read_edits(&checkout, &evidence)?;
                let encoded = serde_json::to_vec(&edits)?;
                let operation = Uuid::new_v4().to_string();
                let payload = json!({"origin":origin,"inputs":input["inputs"],"edits":edits,"edits_sha256":store::digest(&encoded),
                    "publication_ref":format!("refs/wmcterm/integrations/{operation}")});
                tx.execute("UPDATE operation_intents SET state='done',outcome_json=json_object('resolution_operation',?1),updated_ms=?2 WHERE id=?3",
                    params![operation,time,lease])?;
                tx.execute("INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
                    VALUES (?1,'workflow.integrate.resolve','node',?2,?3,'planned',?4,?5,?5)",
                    params![operation,node,epoch,payload.to_string(),time])?;
                json!({"edit_id":operation,"state":"queued"})
            }
        };
        tx.execute("UPDATE nodes SET revision=revision+1 WHERE id=?1", [&node])?;
        store::event(tx, method, "node", &node, rev + 1, &project, &reply)?;
        Ok(json!({"node_id":node,"execution_id":execution,"revision":rev+1,"edit":reply}))
    })
}

fn read_edits(checkout: &std::path::Path, evidence: &Value) -> Result<ConflictResolution> {
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(checkout)?;
    let meta = directory.metadata()?;
    ensure!(
        evidence["checkout_device"] == meta.dev() && evidence["checkout_inode"] == meta.ino(),
        "invalid_state: Integration checkout identity changed"
    );
    let paths: Vec<Vec<u8>> = serde_json::from_value(evidence["paths_raw"].clone())?;
    let mut total = 0;
    let mut edits = Vec::with_capacity(paths.len());
    for name in paths {
        let filename = CString::new(name.as_slice())?;
        let mut how: libc::open_how = unsafe { std::mem::zeroed() };
        how.flags = (libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK) as u64;
        how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS | libc::RESOLVE_NO_XDEV;
        let fd = unsafe {
            libc::syscall(
                libc::SYS_openat2,
                directory.as_raw_fd(),
                filename.as_ptr(),
                &how,
                std::mem::size_of_val(&how),
            )
        };
        let content = if fd < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
            None
        } else {
            let file = unsafe { File::from_raw_fd(fd as i32) };
            let before = file.metadata()?;
            ensure!(
                before.is_file() && before.nlink() == 1 && before.uid() == meta.uid(),
                "invalid_state: expected an owned regular conflict file"
            );
            let mut contents = String::new();
            (&file).take(64 * 1024 + 1).read_to_string(&mut contents)?;
            let after = file.metadata()?;
            ensure!(
                before.len() == after.len()
                    && before.mtime() == after.mtime()
                    && before.mtime_nsec() == after.mtime_nsec()
                    && before.ctime() == after.ctime()
                    && before.ctime_nsec() == after.ctime_nsec(),
                "invalid_state: conflict file changed during submission"
            );
            total += contents.len();
            ensure!(
                contents.len() <= 64 * 1024 && total <= 512 * 1024,
                "invalid_state: conflict edits exceed bounds"
            );
            ensure!(
                !contents
                    .lines()
                    .any(|line| ["<<<<<<< ", "=======", ">>>>>>> "]
                        .iter()
                        .any(|mark| line.starts_with(mark))),
                "invalid_state: conflict marker remains"
            );
            Some(contents)
        };
        edits.push((name, content));
    }
    Ok(edits)
}

struct CheckJob {
    operation: String,
    execution: String,
    node: String,
    project: String,
    snapshot: String,
    base: String,
    oid: String,
    reference: String,
    repository: Repository,
}

fn claim_check(service: &mut Service) -> Result<Option<CheckJob>> {
    if service.production_dispatch && service.production_block_reason()?.is_some() {
        return Ok(None);
    }
    let tx = service
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let item:Option<(String,String,String,String,String,String,String)>=tx.query_row(
        "SELECT n.id,e.id,t.project_id,s.id,s.base_oid,s.head_oid,json_extract(op.input_json,'$.candidate_ref')
        FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
        JOIN projects p ON p.id=t.project_id JOIN workflow_revisions w ON w.id=e.workflow_revision_id
        JOIN diff_snapshots s ON s.id=json_extract(n.result_json,'$.snapshot_id') AND s.execution_id=e.id AND s.status='ready'
        JOIN operation_intents op ON op.id=s.operation_id AND op.kind='diff.snapshot' AND op.state='done'
        WHERE n.kind='check' AND n.state='ready' AND e.state IN ('queued','running')
        AND e.desired_state='run' AND t.desired_state='run' AND p.state='enabled' AND w.revoked_ms IS NULL
        AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
        AND NOT EXISTS(SELECT 1 FROM workflow_execution_control WHERE execution_id=e.id)
        AND NOT EXISTS(SELECT 1 FROM workflow_node_control WHERE node_id=n.id)
        AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=e.id AND b.state='blocked')
        ORDER BY e.created_ms,n.id LIMIT 1",[],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?;
    let Some((node, execution, project, snapshot, base, oid, reference)) = item else {
        return Ok(None);
    };
    let repository = crate::service::repository(&tx, &project)?;
    let operation = Uuid::new_v4().to_string();
    let time = store::now();
    let input = json!({"snapshot_id":snapshot,"base_oid":base,"candidate_oid":oid,"recipe":"git-diff-check"});
    tx.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
        VALUES (?1,'workflow.check','node',?2,?3,'dispatching',?4,?5,?5)",
        params![operation,node,service.epoch,input.to_string(),time])?;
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
    Ok(Some(CheckJob {
        operation,
        execution,
        node,
        project,
        snapshot,
        base,
        oid,
        reference,
        repository,
    }))
}

impl CheckJob {
    fn run(&self) -> Result<i32> {
        ensure!(
            wmcterm_git::resolve_commit(&self.repository.root, &self.reference)? == self.oid,
            "candidate ref changed before test"
        );
        let exit = wmcterm_git::candidate_diff_check(&self.repository, &self.base, &self.oid)?;
        ensure!(
            wmcterm_git::resolve_commit(&self.repository.root, &self.reference)? == self.oid,
            "candidate ref changed during test"
        );
        Ok(exit)
    }

    fn settle(self, db: &mut Connection, result: Result<i32>) -> Result<()> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let time = store::now();
        let (operation_state, node_state, test) = match result {
            Ok(exit) => (
                "done",
                if exit == 0 { "succeeded" } else { "failed" },
                json!({"snapshot_id":self.snapshot,"candidate_oid":self.oid,"base_oid":self.base,"exit_code":exit,
                    "argv":["git","diff","--no-ext-diff","--no-textconv","--check",&self.base,&self.oid,"--"],
                    "timeout_seconds":10,"output_limit_bytes":2097152}),
            ),
            Err(error) => {
                crate::runner::log_runtime_error("workflow_check_execute", None, &error);
                (
                    "uncertain",
                    "blocked",
                    json!({"reason_code":"workflow_test_unverified","snapshot_id":self.snapshot}),
                )
            }
        };
        tx.execute("UPDATE operation_intents SET state=?1,outcome_json=?2,updated_ms=?3
            WHERE id=?4 AND state='dispatching' AND daemon_epoch=(SELECT daemon_epoch FROM service_meta WHERE singleton=1)",
            params![operation_state,test.to_string(),time,self.operation])?;
        if operation_state == "done" {
            workflow_runtime::candidate_artifact(
                &tx,
                &self.execution,
                &self.node,
                &self.snapshot,
                ("test_report", Some(&self.operation), None),
                &test,
                time,
            )?;
        }
        record(
            &tx,
            &self.execution,
            &self.node,
            &self.project,
            node_state,
            time,
            &json!({"operation_id":self.operation,"test":test,"reason_code":test["reason_code"]}),
        )?;
        tx.commit()?;
        Ok(())
    }
}
