//! Conservative restart seal. Verification and lease release are separate operations.

use crate::store::{self, now};
use anyhow::Result;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;

pub fn quarantine_previous_epoch(db: &mut Connection, epoch: &str) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let runs = {
        let mut query = tx.prepare(
            "SELECT r.id,r.generation,n.id,e.id,t.id,t.project_id
             FROM runs r JOIN nodes n ON n.id=r.node_id
             JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
             WHERE r.daemon_epoch<>?1 AND r.state IN ('claimed','starting','running','waiting_input','stopping') ORDER BY r.id",
        )?;
        query
            .query_map([epoch], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (run, generation, node, execution, task, project) in runs {
        let time = now();
        tx.execute(
            "UPDATE runs SET state='uncertain',finished_ms=?1,reason_code='daemon_epoch_changed',
            revision=revision+1 WHERE id=?2",
            params![time, run],
        )?;
        tx.execute(
            "UPDATE reviews SET state='uncertain',updated_ms=?1,revision=revision+1
            WHERE run_id=?2 AND state='running'",
            params![time, run],
        )?;
        tx.execute("UPDATE sessions SET state='detached',updated_ms=?1 WHERE run_id=?2 AND state IN ('created','attached')",
            params![time,run])?;
        tx.execute("UPDATE turns SET state='uncertain',finished_ms=?1
            WHERE state IN ('prepared','dispatching','running') AND session_id IN (SELECT id FROM sessions WHERE run_id=?2)",
            params![time,run])?;
        tx.execute("UPDATE agent_requests SET state=CASE WHEN state='pending' THEN 'expired' ELSE 'uncertain' END,
            decision_json=CASE WHEN state='decided' THEN NULL ELSE decision_json END, revision=revision+1,updated_ms=?1 WHERE state IN ('pending','decided','sent') AND session_id IN (SELECT id FROM sessions WHERE run_id=?2)",
            params![time,run])?;
        tx.execute("UPDATE operation_intents SET state=CASE WHEN state='planned' THEN 'failed' ELSE 'uncertain' END,
             input_json=CASE WHEN kind='run.continue' THEN '{}' ELSE input_json END,updated_ms=?1
             WHERE state IN ('planned','dispatching') AND
            ((resource_type='run' AND resource_id=?2) OR id IN (SELECT intent_id FROM turns JOIN sessions ON turns.session_id=sessions.id WHERE sessions.run_id=?2))",
            params![time,run])?;
        tx.execute("UPDATE nodes SET state='blocked',revision=revision+1 WHERE id=?1 AND state IN ('running','waiting_input','cancelling')",[node])?;
        tx.execute("UPDATE executions SET state='blocked',revision=revision+1 WHERE id=?1 AND state IN ('running','cancelling')",[execution])?;
        tx.execute("UPDATE tasks SET state='blocked',revision=revision+1,updated_ms=?1 WHERE id=?2 AND state IN ('running','cancelling')",params![time,task])?;
        let revision: i64 = tx.query_row("SELECT revision FROM runs WHERE id=?1", [&run], |r| {
            r.get(0)
        })?;
        store::event(
            &tx,
            "run.quarantined",
            "run",
            &run,
            revision,
            &project,
            &json!({"state":"uncertain","reason_code":"daemon_epoch_changed","generation":generation}),
        )?;
        // A Worktree claim remains even when the Run stops counting as active.
        // PID expiry is not evidence that a process and its side effects are gone.
    }
    tx.commit()?;
    Ok(())
}

#[derive(serde::Serialize)]
struct RunEvidence {
    run: String,
    revision: i64,
    state: String,
    reason: Option<String>,
    task: String,
    execution: String,
    node: String,
    project: String,
    worktree: String,
    epoch: String,
    generation: i64,
    lease: bool,
    scope_empty: bool,
    offline_boundary: bool,
    production_before_turn: bool,
    git_baseline_clean: bool,
    connections_closed: bool,
    side_effects_bounded: bool,
}

impl RunEvidence {
    fn ready(&self) -> bool {
        self.state == "uncertain"
            && self.lease
            && self.scope_empty
            && (self.offline_boundary || self.production_before_turn)
            && self.git_baseline_clean
            && self.connections_closed
            && self.side_effects_bounded
    }
}

fn evidence(db: &Connection, id: &str) -> Result<RunEvidence> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};
    let (mut result, raw_path, branch, base): (RunEvidence, Vec<u8>, String, String) = db.query_row(
        "SELECT r.revision,r.state,r.reason_code,t.id,e.id,n.id,t.project_id,w.id,r.daemon_epoch,r.generation,
              EXISTS(SELECT 1 FROM worktree_claims c WHERE c.run_id=r.id AND c.epoch=r.daemon_epoch AND c.worktree_id=w.id),
              COALESCE(json_extract(r.process_json,'$.exit.scope_empty')=1 OR
                       json_extract(r.process_json,'$.restart_scope_empty')=1,0),
              EXISTS(SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run'
                AND i.kind='runner.launch' AND i.daemon_epoch=r.daemon_epoch AND i.generation=r.generation
                AND json_extract(i.input_json,'$.effect_boundary') IN ('isolated_loopback','in_process_fake','local_daemon_acceptance')),
              NOT EXISTS(SELECT 1 FROM sessions s WHERE s.run_id=r.id AND s.state IN ('created','attached')),
              NOT EXISTS(SELECT 1 FROM sessions s JOIN agent_requests q ON s.id=q.session_id
                WHERE s.run_id=r.id AND (q.state IN ('pending','decided','sent','uncertain') OR
                  COALESCE(json_extract(q.decision_json,'$.kind'),'decline') NOT IN ('decline','timed_out')))
                AND NOT EXISTS(SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run'
                  AND (i.state IN ('planned','dispatching') OR i.kind NOT IN ('runner.launch','turn.start','run.continue','run.finish','run.interrupt','run.reconcile'))),
              EXISTS(SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run'
                AND i.kind='runner.launch' AND i.daemon_epoch=r.daemon_epoch AND i.generation=r.generation
                AND json_extract(i.input_json,'$.effect_boundary')='production_online')
                AND NOT EXISTS(SELECT 1 FROM operation_intents i WHERE i.resource_id=r.id AND i.resource_type='run' AND i.kind='turn.start')
                AND NOT EXISTS(SELECT 1 FROM sessions s JOIN turns u ON u.session_id=s.id WHERE s.run_id=r.id),
              w.path,w.branch_ref,e.base_oid
         FROM runs r JOIN nodes n ON n.id=r.node_id JOIN executions e ON e.id=n.execution_id
         JOIN tasks t ON t.id=e.task_id JOIN worktrees w ON w.id=r.worktree_id AND w.id=n.worktree_id AND w.project_id=t.project_id
         WHERE r.id=?1", [id], |row| Ok((RunEvidence {
             run:id.into(),revision:row.get(0)?,state:row.get(1)?,reason:row.get(2)?,task:row.get(3)?,
             execution:row.get(4)?,node:row.get(5)?,project:row.get(6)?,worktree:row.get(7)?,
             epoch:row.get(8)?,generation:row.get(9)?,lease:row.get(10)?,scope_empty:row.get(11)?,
             offline_boundary:row.get(12)?,git_baseline_clean:false,connections_closed:row.get(13)?,
             side_effects_bounded:row.get(14)?,production_before_turn:row.get(15)?,
         },row.get(16)?,row.get(17)?,row.get(18)?)))?;
    let path = PathBuf::from(OsString::from_vec(raw_path));
    let git_check = || -> Result<bool> {
        let repo = crate::service::repository(db, &result.project)?;
        let linked = wmcterm_git::discover(&path)?;
        Ok(linked.root == path
            && linked.identity == repo.identity
            && wmcterm_git::resolve_commit(&path, "HEAD")? == base
            && wmcterm_git::worktrees(&repo.root)?.iter().any(|tree| {
                tree.path == path && tree.branch.as_deref() == Some(&branch) && !tree.locked
            })
            && wmcterm_git::worktree_clean(&path)?)
    };
    result.git_baseline_clean = git_check().unwrap_or(false);
    Ok(result)
}

pub(super) fn production_account_available(db: &Connection) -> Result<bool> {
    // An unresolved worktree effect retains its own lease. Unresolved process
    // ownership also blocks reuse of the shared, writable provider home.
    Ok(db.query_row("SELECT NOT EXISTS(SELECT 1 FROM runs r JOIN operation_intents i
        ON i.resource_id=r.id AND i.resource_type='run' AND i.kind='runner.launch'
        AND i.daemon_epoch=r.daemon_epoch AND i.generation=r.generation
        WHERE r.state='uncertain' AND json_extract(i.input_json,'$.effect_boundary')='production_online'
        AND COALESCE(json_extract(r.process_json,'$.exit.scope_empty')=1
          OR json_extract(r.process_json,'$.restart_scope_empty')=1,0)=0)", [], |r| r.get(0))?)
}

pub(super) fn production_account_wait(db: &Connection) -> Result<Option<&'static str>> {
    if !production_account_available(db)? {
        return Ok(Some("provider_account_scope_unverified"));
    }
    let held: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM runs WHERE state IN ('claimed','starting','running','waiting_input','stopping')
          AND json_extract(effective_json,'$.production_account_slot')=1)",
        [], |r|r.get(0)
    )?;
    Ok(held.then_some("provider_account_busy"))
}

pub(super) fn inspect(db: &Connection, params: &serde_json::Value) -> Result<serde_json::Value> {
    let id = crate::service::uuid(params, "run_id")?;
    let found = evidence(db, &id)?;
    let mut stmt=db.prepare("SELECT id,kind,state FROM operation_intents WHERE resource_type='run' AND resource_id=?1 ORDER BY created_ms,id LIMIT 100")?;
    let intents=stmt.query_map([id], |r|Ok(json!({"id":r.get::<_,String>(0)?,"kind":r.get::<_,String>(1)?,"state":r.get::<_,String>(2)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"evidence":found,"can_release_for_retry":found.ready(),"operation_intents":intents}))
}

pub(super) fn reconcile(
    db: &mut Connection,
    namespace: &str,
    params: &serde_json::Value,
) -> Result<serde_json::Value> {
    use anyhow::{Context, ensure};
    let id = crate::service::uuid(params, "run_id")?;
    let note = crate::service::field(params, "operator_note")?;
    ensure!(
        note.len() <= 1024 && params["decision"] == "release_for_retry",
        "invalid reconciliation decision"
    );
    store::mutate(db, namespace, "run.reconcile", params, |tx| {
        let found = evidence(tx, &id)?;
        crate::service::revision(params, found.revision)?;
        ensure!(found.ready(), "ambiguous_external_effect");
        let changed = tx.execute(
            "DELETE FROM worktree_claims WHERE run_id=?1 AND worktree_id=?2 AND epoch=?3",
            params![id, found.worktree, found.epoch],
        )?;
        ensure!(changed == 1, "ambiguous_external_effect");
        let time = now();
        // Preserve the original uncertain Run and its evidence. Only the aggregate becomes retryable.
        tx.execute("UPDATE runs SET revision=revision+1 WHERE id=?1", [&id])?;
        let custom: bool = tx.query_row("SELECT json_extract(frozen_json,'$.workflow_failure') IS NOT NULL FROM executions WHERE id=?1",
            [&found.execution], |row| row.get(0))?;
        if custom {
            ensure!(
                tx.execute(
                    "UPDATE nodes SET state='failed',finished_ms=?1,revision=revision+1
                WHERE id=?2 AND state='blocked'",
                    params![time, found.node]
                )? == 1,
                "invalid_state: blocked node changed"
            );
            // A retry creates a new Execution. Cancel unstarted work in this one
            // while retaining any siblings whose lease still needs reconciliation.
            tx.execute(
                "UPDATE executions SET desired_state='cancel' WHERE id=?1",
                [&found.execution],
            )?;
            crate::workflow_runtime::advance(tx, &found.execution, time)?;
        } else {
            for (sql, target) in [
                (
                    "UPDATE nodes SET state='failed',finished_ms=?1,revision=revision+1 WHERE id=?2 AND state='blocked'",
                    &found.node,
                ),
                (
                    "UPDATE executions SET state='failed',finished_ms=?1,revision=revision+1 WHERE id=?2 AND state='blocked'",
                    &found.execution,
                ),
                (
                    "UPDATE tasks SET state='failed',desired_state='idle',updated_ms=?1,revision=revision+1 WHERE id=?2 AND state='blocked'",
                    &found.task,
                ),
            ] {
                ensure!(
                    tx.execute(sql, params![time, target])? == 1,
                    "invalid_state: blocked execution changed"
                );
            }
        }
        let intent = uuid::Uuid::new_v4().to_string();
        let record = json!({"decision":"release_for_retry","operator_note":note,"verified":found,"principal":"local_socket_owner"});
        let epoch: String = tx
            .query_row(
                "SELECT daemon_epoch FROM service_meta WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .context("missing service epoch")?;
        tx.execute("INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,outcome_json,created_ms,updated_ms)
            VALUES (?1,'run.reconcile','run',?2,?3,?4,'done','{}',?5,?6,?6)",
            params![intent,id,epoch,found.generation,record.to_string(),time])?;
        let seq = store::event(
            tx,
            "run.reconciled",
            "run",
            &id,
            found.revision + 1,
            &found.project,
            &json!({"operation_id":intent,"decision":"release_for_retry"}),
        )?;
        Ok(
            json!({"run_id":id,"state":"uncertain","revision":found.revision+1,"operation_id":intent,"event_seq":seq}),
        )
    })
}
