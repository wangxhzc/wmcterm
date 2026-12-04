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
