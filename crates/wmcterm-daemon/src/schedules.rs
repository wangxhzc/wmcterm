//! UTC recurrence and atomic, non-overlapping submission to the shared Scheduler.

use crate::{
    service::{Service, revision, uuid},
    store::{self, now},
    tasks, workflow_runtime,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Row, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use uuid::Uuid;

const COLUMNS: &str = "id,project_id,workflow_revision_id,state,interval_ms,first_due_ms,next_due_ms,last_due_ms,inputs_json,reason_code,revision";
const MAX_TIME: i64 = 253_402_300_799_999;

pub(super) fn dispatch(service: &mut Service, ns: &str, method: &str, p: &Value) -> Result<Value> {
    let db = &mut service.db;
    match method {
        "schedule.validate" => {
            let project = uuid(p, "project_id")?;
            let (workflow, interval, first, inputs) = definition(db, &project, p)?;
            Ok(
                json!({"project_id":project,"workflow_revision_id":workflow,"interval_ms":interval,
                "first_due_ms":first,"inputs":inputs,"timezone":"UTC"}),
            )
        }
        "schedule.delete" => store::mutate(db, ns, method, p, |tx| delete(tx, p)),
        "schedule.create" => store::mutate(db, ns, method, p, |tx| create(tx, p)),
        "schedule.update" => store::mutate(db, ns, method, p, |tx| update(tx, p)),
        "schedule.pause" | "schedule.resume" | "schedule.disable" => {
            store::mutate(db, ns, method, p, |tx| {
                let next = match method {
                    "schedule.pause" => "paused",
                    "schedule.resume" => "enabled",
                    _ => "disabled",
                };
                control(tx, p, next)
            })
        }
        "schedule.get" => {
            let id = uuid(p, "schedule_id")?;
            let mut result = read(db, &id)?;
            check_scope(p, &result)?;
            let mut statement = db.prepare(
                "SELECT o.due_at_ms,o.task_id,o.execution_id,o.created_ms,e.state FROM schedule_occurrences o
                 JOIN executions e ON e.id=o.execution_id
                 WHERE o.schedule_id=?1 ORDER BY o.due_at_ms DESC LIMIT 20",
            )?;
            result["occurrences"] = json!(statement.query_map([id],|row| {
                    let mut occurrence = json!({
                        "due_at_ms":row.get::<_,i64>(0)?,"task_id":row.get::<_,String>(1)?,
                        "execution_id":row.get::<_,String>(2)?,"created_ms":row.get::<_,i64>(3)?,
                    });
                    if p["metadata"]==true {
                        occurrence["execution_state"]=json!(row.get::<_,String>(4)?);
                    }
                    Ok(occurrence)
                })?.collect::<rusqlite::Result<Vec<_>>>()?);
            Ok(result)
        }
        "schedule.list" => {
            let project = uuid(p, "project_id")?;
            let limit = p["limit"].as_u64().unwrap_or(20).clamp(1, 50) as usize;
            // List responses carry only scheduling metadata. Inputs are read by ID.
            let after = p
                .get("page_token")
                .map(|_| uuid(p, "page_token"))
                .transpose()?
                .unwrap_or_default();
            let mut statement = db.prepare(&format!(
                "SELECT {COLUMNS} FROM schedules WHERE project_id=?1 AND id>?2 ORDER BY id LIMIT ?3"
            ))?;
            let mut items = statement
                .query_map(params![project, after, limit + 1], |row| {
                    let mut item = view(row)?;
                    item.as_object_mut()
                        .expect("schedule object")
                        .remove("inputs");
                    Ok(item)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next = if items.len() > limit {
                items.pop();
                items.last().map(|item| item["id"].clone())
            } else {
                None
            };
            Ok(json!({"items":items,"next_page_token":next}))
        }
        _ => bail!("method_not_found"),
    }
}

fn view(row: &Row<'_>) -> rusqlite::Result<Value> {
    let source: String = row.get(8)?;
    let inputs: Value = serde_json::from_str(&source).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(
        json!({"id":row.get::<_,String>(0)?,"project_id":row.get::<_,String>(1)?,
        "workflow_revision_id":row.get::<_,String>(2)?,"state":row.get::<_,String>(3)?,
        "interval_ms":row.get::<_,i64>(4)?,"first_due_ms":row.get::<_,i64>(5)?,
        "next_due_ms":row.get::<_,i64>(6)?,"last_due_ms":row.get::<_,Option<i64>>(7)?,
        "timezone":"UTC","inputs":inputs,"reason_code":row.get::<_,Option<String>>(9)?,"revision":row.get::<_,i64>(10)?}),
    )
}

fn read(db: &Connection, id: &str) -> Result<Value> {
    Ok(db.query_row(
        &format!("SELECT {COLUMNS} FROM schedules WHERE id=?1"),
        [id],
        view,
    )?)
}

fn definition(db: &Connection, project: &str, p: &Value) -> Result<(String, i64, i64, Value)> {
    let workflow = uuid(p, "workflow_revision_id")?;
    let interval = p["interval_ms"]
        .as_i64()
        .filter(|v| (60_000..=MAX_TIME).contains(v))
        .context("invalid_params: interval_ms must be at least 60000")?;
    let first = p["first_due_ms"]
        .as_i64()
        .filter(|v| (0..=MAX_TIME - interval).contains(v))
        .context("invalid_params: first_due_ms is outside the UTC range")?;
    let inputs = p.get("inputs").cloned().unwrap_or_else(|| json!({}));
    let plan = workflow_runtime::plan(db, project, &workflow, &inputs)?
        .context("invalid_state: schedule requires a compiled workflow revision")?;
    Ok((
        workflow,
        interval,
        first,
        serde_json::to_value(plan.inputs)?,
    ))
}

fn event(tx: &Transaction<'_>, kind: &str, record: &mut Value) -> Result<()> {
    let id = record["id"].as_str().context("missing schedule id")?;
    let project = record["project_id"]
        .as_str()
        .context("missing schedule project")?;
    let revision = record["revision"]
        .as_i64()
        .context("missing schedule revision")?;
    record["event_seq"] = store::event(tx,kind,"schedule",id,revision,project,
        &json!({"state":record["state"],"next_due_ms":record["next_due_ms"],"reason_code":record["reason_code"]}))?.into();
    Ok(())
}

fn create(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let project = uuid(p, "project_id")?;
    let (workflow, interval, first, inputs) = definition(tx, &project, p)?;
    let enabled = p
        .get("enabled")
        .map(|value| {
            value
                .as_bool()
                .context("invalid_params: expected enabled boolean")
        })
        .transpose()?
        .unwrap_or(false);
    let id = Uuid::new_v4().to_string();
    let time = now();
    tx.execute(
        "INSERT INTO schedules(id,project_id,workflow_revision_id,state,interval_ms,first_due_ms,
        next_due_ms,inputs_json,created_ms,updated_ms) VALUES (?1,?2,?3,?4,?5,?6,?6,?7,?8,?8)",
        params![
            id,
            project,
            workflow,
            if enabled { "enabled" } else { "paused" },
            interval,
            first,
            inputs.to_string(),
            time
        ],
    )?;
    let mut result = read(tx, &id)?;
    event(tx, "schedule.created", &mut result)?;
    Ok(result)
}

fn update(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "schedule_id")?;
    let previous = read(tx, &id)?;
    check_scope(p, &previous)?;
    revision(
        p,
        previous["revision"]
            .as_i64()
            .context("missing schedule revision")?,
    )?;
    let project = previous["project_id"]
        .as_str()
        .context("missing schedule project")?;
    let mut merged = previous.clone();
    for key in [
        "workflow_revision_id",
        "interval_ms",
        "first_due_ms",
        "inputs",
    ] {
        if let Some(replacement) = p.get(key) {
            merged[key] = replacement.clone();
        }
    }
    let (workflow, interval, first, inputs) = definition(tx, project, &merged)?;
    let cadence_changed = previous["interval_ms"] != interval || previous["first_due_ms"] != first;
    let next = if cadence_changed {
        ensure!(
            previous["last_due_ms"]
                .as_i64()
                .is_none_or(|last| first > last),
            "invalid_params: a new cadence must start after the last occurrence"
        );
        first
    } else {
        previous["next_due_ms"]
            .as_i64()
            .context("missing schedule deadline")?
    };
    tx.execute("UPDATE schedules SET workflow_revision_id=?1,interval_ms=?2,first_due_ms=?3,next_due_ms=?4,
               inputs_json=?5,revision=revision+1,retry_after_ms=0,reason_code=NULL,updated_ms=?6 WHERE id=?7",
               params![workflow,interval,first,next,inputs.to_string(),now(),id])?;
    let mut result = read(tx, &id)?;
    event(tx, "schedule.updated", &mut result)?;
    Ok(result)
}

fn control(tx: &Transaction<'_>, p: &Value, next: &str) -> Result<Value> {
    let id = uuid(p, "schedule_id")?;
    let previous = read(tx, &id)?;
    check_scope(p, &previous)?;
    revision(
        p,
        previous["revision"]
            .as_i64()
            .context("missing schedule revision")?,
    )?;
    ensure!(
        previous["state"] != next,
        "invalid_state: schedule already has requested state"
    );
    if next == "enabled" {
        let project = previous["project_id"]
            .as_str()
            .context("missing schedule project")?;
        definition(tx, project, &previous)?;
    }
    tx.execute("UPDATE schedules SET state=?1,revision=revision+1,retry_after_ms=0,reason_code=NULL,updated_ms=?2 WHERE id=?3",
               params![next,now(),id])?;
    let mut result = read(tx, &id)?;
    event(tx, "schedule.state_changed", &mut result)?;
    Ok(result)
}

fn check_scope(p: &Value, record: &Value) -> Result<()> {
    ensure!(
        p["project_id"].is_null() || record["project_id"] == uuid(p, "project_id")?,
        "invalid_params: Schedule outside project"
    );
    Ok(())
}

fn delete(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let id = uuid(p, "schedule_id")?;
    let project = uuid(p, "project_id")?;
    let mut previous = read(tx, &id)?;
    check_scope(p, &previous)?;
    revision(
        p,
        previous["revision"]
            .as_i64()
            .context("missing schedule revision")?,
    )?;
    let has_history: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM schedule_occurrences WHERE schedule_id=?1)",
        [&id],
        |row| row.get(0),
    )?;
    ensure!(
        previous["state"] != "enabled" && !has_history,
        "invalid_state: disable an active Schedule first; Schedules with history remain available for audit"
    );
    tx.execute(
        "DELETE FROM schedules WHERE id=?1 AND project_id=?2",
        params![id, project],
    )?;
    previous["state"] = json!("deleted");
    event(tx, "schedule.deleted", &mut previous)?;
    Ok(previous)
}

fn coalesce(next: i64, interval: i64, time: i64) -> Option<(i64, i64)> {
    if time < next {
        return None;
    }
    let due = time - (time - next) % interval;
    Some((due, due.checked_add(interval)?))
}

fn blocked(tx: &Transaction<'_>, schedule: &Value, reason: &str, time: i64) -> Result<()> {
    let id = schedule["id"].as_str().context("missing schedule id")?;
    let changed = schedule["reason_code"] != reason;
    tx.execute(
        "UPDATE schedules SET retry_after_ms=?1,reason_code=?2,revision=revision+?3,
               updated_ms=CASE WHEN ?3 THEN ?4 ELSE updated_ms END WHERE id=?5",
        params![time + 1000, reason, changed, time, id],
    )?;
    if changed {
        let mut updated = read(tx, id)?;
        event(tx, "schedule.blocked", &mut updated)?;
    }
    Ok(())
}

pub(super) fn tick(db: &mut Connection, time: i64, provider: &str) -> Result<()> {
    let ids = {
        let mut select = db.prepare("SELECT s.id FROM schedules s JOIN projects p ON p.id=s.project_id
            WHERE s.state='enabled' AND s.next_due_ms<=?1 AND s.retry_after_ms<=?1 AND p.state='enabled'
            AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
            ORDER BY s.next_due_ms,s.id LIMIT 16")?;
        select
            .query_map([time], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    if ids.is_empty() {
        return Ok(());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for id in ids {
        let schedule = read(&tx, &id)?;
        if schedule["state"] != "enabled" {
            continue;
        }
        let project = uuid(&schedule, "project_id")?;
        let active: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM schedule_occurrences o JOIN executions e ON e.task_id=o.task_id
            WHERE o.schedule_id=?1 AND e.state IN ('queued','running','awaiting_review','blocked','cancelling'))",
            [&id],|row|row.get(0))?;
        if active {
            blocked(&tx, &schedule, "previous_occurrence_active", time)?;
            continue;
        }
        let (due, next) = coalesce(
            schedule["next_due_ms"]
                .as_i64()
                .context("missing schedule due")?,
            schedule["interval_ms"]
                .as_i64()
                .context("missing schedule interval")?,
            time,
        )
        .context("invalid schedule cadence")?;
        tx.execute_batch("SAVEPOINT schedule_submission")?;
        let result = submit(&tx, &schedule, &project, provider);
        match result {
            Ok((task, execution)) => {
                tx.execute(
                    "INSERT INTO schedule_occurrences VALUES (?1,?2,?3,?4,?5)",
                    params![id, due, task, execution, time],
                )?;
                tx.execute("UPDATE schedules SET last_due_ms=?1,next_due_ms=?2,retry_after_ms=0,reason_code=NULL,
                    revision=revision+1,updated_ms=?3 WHERE id=?4",params![due,next,time,id])?;
                let current = read(&tx, &id)?;
                store::event(
                    &tx,
                    "schedule.triggered",
                    "schedule",
                    &id,
                    current["revision"]
                        .as_i64()
                        .context("missing schedule revision")?,
                    &project,
                    &json!({"due_at_ms":due,"task_id":task,"execution_id":execution}),
                )?;
                tx.execute_batch("RELEASE schedule_submission")?;
            }
            Err(error) => {
                if store::is_storage_error(&error) {
                    return Err(error);
                }
                tx.execute_batch("ROLLBACK TO schedule_submission; RELEASE schedule_submission")?;
                let reason = if error.to_string().contains("no ready managed worktree") {
                    "worktree_unavailable"
                } else if error.to_string().contains("schedule provider") {
                    "provider_unavailable"
                } else {
                    "workflow_admission_rejected"
                };
                blocked(&tx, &schedule, reason, time)?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}

fn submit(
    tx: &Transaction<'_>,
    schedule: &Value,
    project: &str,
    provider: &str,
) -> Result<(String, String)> {
    let id = uuid(schedule, "id")?;
    let workflow = uuid(schedule, "workflow_revision_id")?;
    let supported: bool = tx.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM workflow_revisions r,json_each(r.ir_json,'$.nodes') n
          WHERE r.id=?1 AND json_type(n.value,'$.agent')='object'
          AND COALESCE(json_extract(n.value,'$.agent.definition.provider'),'')<>?2)",
        params![workflow, provider],
        |row| row.get(0),
    )?;
    ensure!(supported, "invalid_state: schedule provider unavailable");
    let task = tasks::create(
        tx,
        &json!({"project_id":project,"title":format!("Scheduled workflow {id}"),
        "spec":"Run the pinned scheduled workflow."}),
    )?;
    let execution = tasks::enqueue(
        tx,
        &json!({"task_id":task["id"],"expected_revision":task["revision"],
        "workflow_revision_id":workflow,"inputs":schedule["inputs"]}),
        false,
    )?;
    Ok((uuid(&task, "id")?, uuid(&execution, "execution_id")?))
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_forward_jump_coalesces_and_backward_jump_waits() {
        assert_eq!(super::coalesce(60_000, 60_000, 59_999), None);
        assert_eq!(
            super::coalesce(60_000, 60_000, 240_100),
            Some((240_000, 300_000))
        );
        assert_eq!(super::coalesce(300_000, 60_000, 120_000), None);
        assert_eq!(
            super::coalesce(300_000, 60_000, 300_000),
            Some((300_000, 360_000))
        );
    }
}
