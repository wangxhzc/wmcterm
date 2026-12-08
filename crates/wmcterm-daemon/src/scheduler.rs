use crate::store;
use crate::{
    runner::{self, Outcome},
    service::Service,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::json;
use std::{
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc::Receiver},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use wmcterm_orchestration::provider::AgentDefinition;

pub(super) struct Claim {
    pub definition: AgentDefinition,
    pub path: PathBuf,
    pub prompt: String,
    pub run: String,
    pub task: String,
    pub project: String,
    pub execution: String,
    pub node: String,
    pub worktree: String,
    pub epoch: String,
    pub generation: i64,
    pub deadline: Instant,
    pub review: Option<crate::review::Target>,
}

#[cfg(test)]
fn claim(
    db: &mut Connection,
    epoch: &str,
    time: i64,
    last_project: &str,
    provider: &str,
) -> Result<Option<Claim>> {
    claim_for_provider(db, epoch, time, last_project, provider, false)
}

fn claim_for_provider(
    db: &mut Connection,
    epoch: &str,
    time: i64,
    last_project: &str,
    provider: &str,
    account_slot: bool,
) -> Result<Option<Claim>> {
    let admitted = Instant::now();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if account_slot && crate::recovery::production_account_wait(&tx)?.is_some() {
        return Ok(None);
    }
    use crate::workflow_runtime::EXECUTION_TOKENS;
    let row = tx.query_row(
        &format!("SELECT t.id,t.project_id,e.id,n.id,n.worktree_id,a.definition_json,w.path,e.frozen_json,n.kind,n.config_json,COALESCE(n.result_json,'null')
         FROM nodes n JOIN executions e ON n.execution_id=e.id JOIN tasks t ON e.task_id=t.id
         JOIN projects p ON t.project_id=p.id JOIN worktrees w ON n.worktree_id=w.id
         JOIN agent_revisions a ON a.id=n.agent_revision_id
         JOIN workflow_revisions wr ON wr.id=e.workflow_revision_id
         WHERE n.state='ready' AND (e.state='queued'
            OR e.state='running' AND json_extract(e.frozen_json,'$.workflow_failure') IS NOT NULL)
          AND e.desired_state='run' AND t.desired_state='run'
          AND NOT EXISTS(SELECT 1 FROM workflow_execution_control c WHERE c.execution_id=e.id)
          AND NOT EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=n.id)
          AND NOT EXISTS (SELECT 1 FROM nodes check_node JOIN operation_intents op ON op.resource_id=check_node.id
              WHERE check_node.execution_id=e.id AND op.resource_type='node'
              AND op.kind='workflow.check' AND op.state IN ('dispatching','uncertain')
              AND json_type(check_node.config_json,'$.test_recipe')='object')
          AND NOT EXISTS (
              SELECT 1 FROM json_each(e.frozen_json,'$.resources') budget
              WHERE budget.key IN ('cpu_millicores','memory_mib','pids')
                AND COALESCE(json_extract(a.definition_json,'$.definition.resources.'||budget.key),
                      CASE budget.key WHEN 'cpu_millicores' THEN 500 WHEN 'memory_mib' THEN 512 ELSE 128 END)
                    + COALESCE((
                        SELECT SUM(COALESCE(json_extract(rr.effective_json,'$.resources.'||budget.key), budget.value))
                        FROM worktree_claims lease
                        JOIN runs rr ON rr.id=lease.run_id JOIN nodes nn ON nn.id=rr.node_id
                        WHERE nn.execution_id=e.id
                    ),0) > budget.value
          )
          AND wr.revoked_ms IS NULL AND n.ready_at_ms<=?1 AND e.not_before_ms<=?1 AND p.state='enabled'
          AND w.state='ready' AND w.origin='managed' AND w.project_id=p.id
          AND (w.id=e.primary_worktree_id OR json_extract(n.config_json,'$.workspace')='branch_write')
          AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=e.id AND b.state='blocked')
          AND (SELECT COUNT(*) FROM runs ar JOIN nodes active ON active.id=ar.node_id WHERE active.execution_id=e.id
               AND ar.state IN ('claimed','starting','running','waiting_input','stopping'))
              < COALESCE(json_extract(e.frozen_json,'$.max_parallel'),1)
          AND (json_extract(e.frozen_json,'$.soft_token_budget') IS NULL
               OR ({EXECUTION_TOKENS}e.id)<json_extract(e.frozen_json,'$.soft_token_budget'))
          AND json_extract(a.definition_json,'$.definition.provider')=?3 AND a.revoked_ms IS NULL
          AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
          AND NOT EXISTS(SELECT 1 FROM worktree_claims c WHERE c.worktree_id=w.id)
          AND NOT EXISTS(SELECT 1 FROM diff_snapshots d WHERE d.worktree_id=w.id AND d.status IN ('pending','capturing'))
          AND NOT EXISTS(SELECT 1 FROM task_dependencies d JOIN tasks ancestor ON ancestor.id=d.requires_task_id
           WHERE d.task_id=t.id AND ancestor.state!='succeeded')
          AND NOT EXISTS(SELECT 1 FROM runs r JOIN nodes rn ON rn.id=r.node_id JOIN executions re ON re.id=rn.execution_id
           WHERE re.task_id=t.id AND r.state='uncertain' AND NOT EXISTS(
               SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run' AND i.kind='run.reconcile' AND i.state='done'))
          AND (SELECT COUNT(*) FROM runs WHERE state IN ('claimed','starting','running','waiting_input','stopping'))<4
          AND (SELECT COUNT(*) FROM runs r JOIN nodes rn ON rn.id=r.node_id
           JOIN executions re ON re.id=rn.execution_id JOIN tasks rt ON rt.id=re.task_id
           WHERE rt.project_id=p.id AND r.state IN ('claimed','starting','running','waiting_input','stopping'))<2
         ORDER BY p.id<=?2,p.id,MIN(5,t.priority+MAX(0,(?1-e.created_ms)/300000)) DESC,e.created_ms,n.id LIMIT 1"),
        params![time,last_project,provider],
        |r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,Vec<u8>>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,String>(9)?,r.get::<_,String>(10)?)),
    ).optional()?;
    let Some((
        task,
        project,
        execution,
        node,
        worktree,
        definition,
        raw_path,
        frozen,
        kind,
        config,
        binding_result,
    )) = row
    else {
        return Ok(None);
    };
    let generation: i64 = tx.query_row(
        "SELECT COALESCE(MAX(generation),0)+1 FROM runs WHERE node_id=?1",
        [&node],
        |r| r.get(0),
    )?;
    let mut definition: AgentDefinition = serde_json::from_value(
        serde_json::from_str::<serde_json::Value>(&definition)?["definition"].clone(),
    )?;
    ensure!(
        definition.resources.valid(),
        "invalid frozen Agent resources"
    );
    let frozen: serde_json::Value = serde_json::from_str(&frozen)?;
    if frozen["verified_outputs"] == true {
        crate::workflow_runtime::advance(&tx, &execution, time)?;
        let eligible: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM nodes n WHERE n.id=?1 AND n.state='ready'
             AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=n.execution_id AND b.state='blocked'))",
            [&node], |row| row.get(0),
        )?;
        if !eligible {
            tx.commit()?;
            return Ok(None);
        }
    }
    let config: serde_json::Value = serde_json::from_str(&config)?;
    if let Some(seconds) = config["timeout_seconds"].as_u64() {
        let seconds = u32::try_from(seconds)?;
        ensure!(
            seconds > 0 && seconds <= definition.wall_seconds,
            "invalid workflow timeout"
        );
        definition.wall_seconds = seconds;
        definition.approval_seconds = definition.approval_seconds.min(seconds);
    }
    let binding_result: serde_json::Value = serde_json::from_str(&binding_result)?;
    let spec = if config["workflow_v1"] == true {
        binding_result["dispatch_prompt"].as_str()
    } else {
        frozen["spec"].as_str()
    }
    .ok_or_else(|| anyhow::anyhow!("missing frozen prompt"))?;
    let prompt = if definition.instructions.is_empty() {
        spec.to_owned()
    } else {
        format!("{}\n\n{}", definition.instructions, spec)
    };
    let run = Uuid::new_v4().to_string();
    tx.execute("INSERT INTO runs (id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms)
        VALUES (?1,?2,?3,?4,?4,?5,'claimed',?8,?6,?7)",
        params![run,node,worktree,generation,epoch,time,time+i64::from(definition.wall_seconds)*1000,json!({"provider":provider,"production_account_slot":account_slot,"resources":definition.resources,"soft_token_budget":definition.soft_token_budget}).to_string()])?;
    let review = if kind == "review" {
        crate::review::reviewer_policy(&definition)?;
        Some(crate::review::claim(&tx, &node, &run, time)?)
    } else {
        None
    };
    tx.execute(
        "INSERT INTO worktree_claims (worktree_id,claim_id,run_id,owner_kind,epoch,acquired_ms)
        VALUES (?1,?2,?3,'run',?4,?5)",
        params![worktree, Uuid::new_v4().to_string(), run, epoch, time],
    )?;
    tx.execute(
        "UPDATE tasks SET state='running',revision=revision+1,updated_ms=?1 WHERE id=?2",
        params![time, task],
    )?;
    tx.execute(
        "UPDATE executions SET state='running',revision=revision+1 WHERE id=?1",
        [&execution],
    )?;
    tx.execute(
        "UPDATE nodes SET state='running',revision=revision+1 WHERE id=?1",
        [&node],
    )?;
    store::event(
        &tx,
        "run.claimed",
        "run",
        &run,
        1,
        &project,
        &json!({"generation":generation}),
    )?;
    tx.commit()?;
    let deadline = admitted + Duration::from_secs(u64::from(definition.wall_seconds));
    Ok(Some(Claim {
        definition,
        path: PathBuf::from(std::ffi::OsString::from_vec(raw_path)),
        prompt,
        run,
        task,
        project,
        execution,
        node,
        worktree,
        epoch: epoch.into(),
        generation,
        deadline,
        review,
    }))
}

fn finish(
    db: &mut Connection,
    claim: &Claim,
    generation: i64,
    outcome: Outcome,
    time: i64,
) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (run_state, task_state) = outcome.states();
    let affected = tx.execute(
        "UPDATE runs SET state=?1,finished_ms=?2,revision=revision+1,reason_code=?6
        WHERE id=?3 AND state IN ('claimed','starting','running','waiting_input','stopping') AND daemon_epoch=?4 AND generation=?5
        AND daemon_epoch=(SELECT daemon_epoch FROM service_meta WHERE singleton=1)",
        params![run_state, time, claim.run, claim.epoch, generation, outcome.reason()],
    )?;
    ensure!(affected == 1, "stale runner completion");
    crate::requests::close(&tx, &claim.run)?;
    tx.execute("UPDATE sessions SET state=CASE WHEN ?2='uncertain' THEN 'detached' ELSE 'closed' END,updated_ms=?3 WHERE run_id=?1",
        params![claim.run,run_state,time])?;
    tx.execute("UPDATE turns SET state=CASE WHEN ?2='uncertain' THEN 'uncertain' ELSE 'interrupted' END,finished_ms=?3
        WHERE state IN ('prepared','dispatching','running') AND session_id IN (SELECT id FROM sessions WHERE run_id=?1)",
        params![claim.run,run_state,time])?;
    tx.execute("UPDATE operation_intents SET state=CASE WHEN ?2='uncertain' THEN 'uncertain' ELSE 'failed' END,updated_ms=?3
        WHERE state IN ('planned','dispatching') AND resource_type='run' AND resource_id=?1",
        params![claim.run,run_state,time])?;
    if run_state != "uncertain" {
        let released = tx.execute(
            "DELETE FROM worktree_claims WHERE run_id=?1 AND worktree_id=?2 AND epoch=?3",
            params![claim.run, claim.worktree, claim.epoch],
        )?;
        ensure!(released == 1, "missing worktree lease");
    }
    let workflow: bool = tx.query_row(
        "SELECT json_extract(frozen_json,'$.workflow_failure') IS NOT NULL
        FROM executions WHERE id=?1",
        [&claim.execution],
        |row| row.get(0),
    )?;
    let mut aggregate = task_state;
    if let Some(review) = &claim.review {
        tx.execute(
            "UPDATE reviews SET state=CASE WHEN ?2='uncertain' THEN 'uncertain'
            WHEN ?2='completed' AND output_json IS NOT NULL THEN 'reviewed' ELSE 'failed' END,
            revision=revision+1,updated_ms=?3 WHERE id=?1 AND run_id=?4 AND state='running'",
            params![review.id, run_state, time, claim.run],
        )?;
        if !matches!(run_state, "uncertain" | "cancelled") {
            aggregate = "awaiting_review";
        }
    }
    if workflow {
        let state = if let Some(review) = &claim.review
            && task_state == "succeeded"
        {
            let reviewed: bool = tx.query_row(
                "SELECT state='reviewed' FROM reviews WHERE id=?1",
                [&review.id],
                |r| r.get(0),
            )?;
            if reviewed { "succeeded" } else { "failed" }
        } else {
            task_state
        };
        if state == "succeeded"
            && let Some(review) = &claim.review
        {
            let raw: String = tx.query_row(
                "SELECT output_json FROM reviews WHERE id=?1 AND snapshot_id=?2",
                params![review.id, review.snapshot],
                |r| r.get(0),
            )?;
            let output: serde_json::Value = serde_json::from_str(&raw)?;
            crate::workflow_runtime::candidate_artifact(
                &tx,
                &claim.execution,
                &claim.node,
                &review.snapshot,
                ("review_findings", None, Some(&claim.run)),
                &output,
                time,
            )?;
        }
        crate::workflow_runtime::complete_agent(&tx, &claim.node, &claim.run, state, time)?;
        crate::workflow_runtime::advance(&tx, &claim.execution, time)?;
    } else {
        tx.execute(
            "UPDATE nodes SET state=?1,finished_ms=CASE WHEN ?1='blocked' THEN NULL ELSE ?2 END,
            revision=revision+1 WHERE id=?3",
            params![task_state, time, claim.node],
        )?;
        tx.execute(
        "UPDATE executions SET state=?1,finished_ms=CASE WHEN ?1='blocked' THEN NULL ELSE ?2 END,revision=revision+1 WHERE id=?3",
        params![aggregate, time, claim.execution],
    )?;
        tx.execute("UPDATE tasks SET state=?1,desired_state=CASE WHEN ?1='cancelled' THEN 'cancel' ELSE 'idle' END,updated_ms=?2,revision=revision+1 WHERE id=?3",
        params![aggregate,time,claim.task])?;
    }
    store::event(
        &tx,
        "run.ended",
        "run",
        &claim.run,
        tx.query_row("SELECT revision FROM runs WHERE id=?1", [&claim.run], |r| {
            r.get(0)
        })?,
        &claim.project,
        &json!({"state":run_state,"reason_code":outcome.reason()}),
    )?;
    tx.commit()?;
    Ok(())
}

#[derive(Clone)]
pub(super) enum Dispatch {
    Disabled,
    LocalAcceptance(Arc<runner::codex_launcher::LocalAcceptance>),
    Production(Arc<runner::codex_launcher::ProductionLauncher>),
    #[cfg(feature = "runtime-fixture")]
    Fixture(Arc<runner::FixtureHost>),
}

impl Dispatch {
    pub fn launch_evidence(&self, _run: &str) -> Result<serde_json::Value> {
        match self {
            Self::Disabled => Ok(json!({})),
            Self::LocalAcceptance(host) => host.launch_evidence(_run),
            Self::Production(host) => host.launch_evidence(_run),
            #[cfg(feature = "runtime-fixture")]
            Self::Fixture(host) => host.launch_evidence(_run),
        }
    }

    pub fn recover_scopes(&self, _db: &Connection, _epoch: &str) -> Result<()> {
        match self {
            Self::Disabled => Ok(()),
            Self::LocalAcceptance(host) => host.recover_scopes(_db, _epoch),
            Self::Production(host) => host.recover_scopes(_db, _epoch),
            #[cfg(feature = "runtime-fixture")]
            Self::Fixture(host) => host.recover_scopes(_db, _epoch),
        }
    }

    pub(super) fn single_run(&self) -> bool {
        match self {
            Self::Disabled | Self::LocalAcceptance(_) => false,
            Self::Production(host) => host.single_run(),
            #[cfg(feature = "runtime-fixture")]
            Self::Fixture(host) => host.single_run(),
        }
    }

    pub fn fixture_provider(&self) -> Option<&'static str> {
        match self {
            Self::Disabled | Self::LocalAcceptance(_) | Self::Production(_) => None,
            #[cfg(feature = "runtime-fixture")]
            Self::Fixture(host) => Some(host.provider()),
        }
    }

    pub(super) fn scheduler_provider(&self) -> Option<&'static str> {
        match self {
            Self::LocalAcceptance(_) | Self::Production(_) => Some("codex"),
            _ => self.fixture_provider(),
        }
    }

    pub(super) fn production(&self) -> bool {
        matches!(self, Self::Production(host) if !host.single_run())
    }

    pub(super) fn requires_chatgpt(&self) -> bool {
        matches!(self, Self::Production(_)) || self.single_run()
    }
}

pub(super) struct Scheduler;
impl Scheduler {
    pub fn start(
        service: Arc<Mutex<Service>>,
        dispatch: Dispatch,
        wake: Receiver<()>,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let Some(provider) = dispatch.scheduler_provider() else {
                return;
            };
            let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
            let mut last_project = String::new();
            loop {
                workers.retain(|handle| !handle.is_finished());
                let result = {
                    let mut service = service.lock().unwrap();
                    if service.stop {
                        break;
                    }
                    if dispatch.single_run() {
                        let used =
                            service
                                .db
                                .query_row("SELECT EXISTS(SELECT 1 FROM runs)", [], |row| {
                                    row.get::<_, bool>(0)
                                });
                        if !matches!(used, Ok(false)) {
                            break;
                        }
                    }
                    let epoch = service.epoch.clone();
                    let can_claim = if dispatch.production() {
                        service
                            .production_block_reason()
                            .map(|reason| reason.is_none())
                    } else {
                        Ok(true)
                    };
                    can_claim.and_then(|ready| {
                        if ready {
                            if !dispatch.single_run() {
                                crate::schedules::tick(&mut service.db, store::now(), provider)?;
                            }
                            crate::workflow_runtime::sweep(&mut service.db, store::now())?;
                            service.provision_workflow_branches(provider, store::now())?;
                            claim_for_provider(
                                &mut service.db,
                                &epoch,
                                store::now(),
                                &last_project,
                                provider,
                                dispatch.production(),
                            )
                        } else {
                            Ok(None)
                        }
                    })
                };
                match result {
                    Ok(Some(claim)) => {
                        last_project.clone_from(&claim.project);
                        let service = Arc::clone(&service);
                        let dispatch = dispatch.clone();
                        workers.push(thread::spawn(move || {
                            let outcome = runner::execute(&service, &claim, &dispatch);
                            let mut service = service.lock().unwrap();
                            if let Err(error) = finish(
                                &mut service.db,
                                &claim,
                                claim.generation,
                                outcome,
                                store::now(),
                            ) {
                                if dispatch.production() {
                                    service.production_dispatch_fault = true;
                                }
                                runner::log_runtime_error(
                                    "persist_runner_completion",
                                    Some(&claim.run),
                                    &error,
                                );
                            }
                        }));
                        continue;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if dispatch.production() && store::is_storage_error(&error) {
                            service.lock().unwrap().production_dispatch_fault = true;
                        }
                        runner::log_runtime_error("scheduler_claim", None, &error);
                    }
                }
                let _ = wake.recv_timeout(std::time::Duration::from_millis(250));
            }
            for worker in workers {
                let _ = worker.join();
            }
        })
    }
}

#[cfg(test)]
#[path = "fixture_scheduler.rs"]
mod invariant_tests;
