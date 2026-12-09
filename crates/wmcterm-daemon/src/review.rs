//! The reviewer runs in a private Git checkout assembled from the captured pack.

use crate::{
    service::{revision, uuid},
    store::{self, now},
};
use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use std::path::Path;
use uuid::Uuid;
use wmcterm_orchestration::provider::{AgentDefinition, Approval, Sandbox};

#[derive(Clone)]
pub(super) struct Target {
    pub id: String,
    pub snapshot: String,
    pub commit: String,
}

const REVIEW: &str =
    "SELECT r.id,r.execution_id,r.snapshot_id,r.node_id,r.run_id,r.state,r.revision,
    r.output_json,r.created_ms,r.updated_ms FROM reviews r";

fn summary(row: &rusqlite::Row<'_>, detail: bool) -> rusqlite::Result<Value> {
    let state: String = row.get(5)?;
    let output: Option<String> = if detail
        && matches!(
            state.as_str(),
            "reviewed" | "approved" | "rejected" | "changes_requested" | "stale"
        ) {
        row.get(7)?
    } else {
        None
    };
    Ok(
        json!({"id":row.get::<_,String>(0)?,"execution_id":row.get::<_,String>(1)?,"snapshot_id":row.get::<_,String>(2)?,
        "node_id":row.get::<_,String>(3)?,"run_id":row.get::<_,Option<String>>(4)?,"state":state,
        "revision":row.get::<_,i64>(6)?,"result":output.and_then(|text|serde_json::from_str::<Value>(&text).ok()),
        "created_ms":row.get::<_,i64>(8)?,"updated_ms":row.get::<_,i64>(9)?}),
    )
}

pub(super) fn dispatch(
    db: &mut Connection,
    namespace: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    match method {
        "review.get" => {
            let id = uuid(p, "review_id")?;
            let mut row = db.query_row(&format!("{REVIEW} WHERE r.id=?1"), [&id], |row| {
                summary(row, true)
            })?;
            let mut query = db.prepare(
                "SELECT id,decision,state,note,reason_code,created_ms
                FROM review_decisions WHERE review_id=?1 ORDER BY created_ms DESC,id DESC LIMIT 8",
            )?;
            let decisions = query.query_map([id], |r| Ok(json!({"id":r.get::<_,String>(0)?,
                "decision":r.get::<_,String>(1)?,"state":r.get::<_,String>(2)?,"note":r.get::<_,String>(3)?,
                "reason_code":r.get::<_,Option<String>>(4)?,"created_ms":r.get::<_,i64>(5)?})))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            row["decisions"] = json!(decisions);
            Ok(row)
        }
        "review.list" => {
            let execution = uuid(p, "execution_id")?;
            let mut query = db.prepare(&format!(
                "{REVIEW} WHERE r.execution_id=?1 ORDER BY r.created_ms DESC,r.id DESC LIMIT 20"
            ))?;
            let items = query
                .query_map([execution], |row| summary(row, false))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"items":items}))
        }
        "review.start" => store::mutate(db, namespace, method, p, |tx| {
            let snapshot = uuid(p, "snapshot_id")?;
            let execution = uuid(p, "execution_id")?;
            let workflow: bool = tx.query_row(
                "SELECT json_extract(frozen_json,'$.workflow_failure') IS NOT NULL
                FROM executions WHERE id=?1",
                [&execution],
                |row| row.get(0),
            )?;
            ensure!(
                !workflow,
                "invalid_state: Workflow reviews must be executed by their frozen graph"
            );
            let agent = uuid(p, "agent_revision_id")?;
            let (task,project,tree,state,expected):(String,String,String,String,i64)=tx.query_row(
                "SELECT t.id,d.project_id,d.worktree_id,e.state,e.revision FROM diff_snapshots d
                 JOIN diff_review_artifacts a ON a.snapshot_id=d.id JOIN executions e ON e.id=d.execution_id
                 JOIN tasks t ON t.id=e.task_id WHERE d.id=?1 AND e.id=?2 AND d.status='ready' AND d.comparison='base'
                 AND NOT EXISTS(SELECT 1 FROM executions n WHERE n.task_id=e.task_id AND n.execution_no>e.execution_no)
                 AND NOT EXISTS(SELECT 1 FROM diff_snapshots n WHERE n.execution_id=e.id AND n.status='ready' AND n.comparison='base'
                    AND n.rowid>d.rowid AND n.fingerprint<>d.fingerprint)",params![snapshot,execution],
                |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
            revision(p, expected)?;
            ensure!(
                matches!(state.as_str(), "succeeded" | "awaiting_review"),
                "invalid_state: execution is not ready for Review"
            );
            let raw:String=tx.query_row("SELECT a.definition_json FROM agent_revisions a JOIN agent_definitions d ON d.id=a.definition_id
                WHERE a.id=?1 AND d.project_id=?2 AND a.revoked_ms IS NULL AND d.archived_ms IS NULL",params![agent,project],|r|r.get(0))?;
            let config: Value = serde_json::from_str(&raw)?;
            let definition: AgentDefinition = serde_json::from_value(config["definition"].clone())?;
            reviewer_policy(&definition)?;
            let id = Uuid::new_v4().to_string();
            let node = Uuid::new_v4().to_string();
            let time = now();
            tx.execute("INSERT INTO nodes(id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
                VALUES(?1,?2,?3,?4,?5,'review','ready','{}',?6)",params![node,execution,format!("review-{id}"),tree,agent,time])?;
            tx.execute("INSERT INTO reviews(id,execution_id,snapshot_id,node_id,state,created_ms,updated_ms)
                VALUES(?1,?2,?3,?4,'queued',?5,?5)",params![id,execution,snapshot,node,time])?;
            tx.execute("UPDATE executions SET state='queued',desired_state='run',finished_ms=NULL,revision=revision+1 WHERE id=?1",[&execution])?;
            tx.execute("UPDATE tasks SET state='queued',desired_state='run',updated_ms=?2,revision=revision+1 WHERE id=?1",params![task,time])?;
            let row = tx.query_row(&format!("{REVIEW} WHERE r.id=?1"), [&id], |row| {
                summary(row, false)
            })?;
            store::event(
                tx,
                "review.queued",
                "review",
                &id,
                1,
                &project,
                &json!({"snapshot_id":snapshot,"node_id":node}),
            )?;
            Ok(row)
        }),
        _ => bail!("method_not_found"),
    }
}

pub(super) fn reviewer_policy(definition: &AgentDefinition) -> Result<()> {
    ensure!(
        definition.sandbox == Sandbox::ReadOnly
            && definition.approval == Approval::Deny
            && definition.max_turns == 1
            && definition.wall_seconds <= 180
            && matches!(definition.provider.as_str(), "codex" | "fake"),
        "invalid_state: Reviewer requires read-only, deny approval, one Turn and at most 180 seconds"
    );
    Ok(())
}

pub(super) fn claim(tx: &Transaction<'_>, node: &str, run: &str, time: i64) -> Result<Target> {
    let target=tx.query_row("SELECT r.id,r.snapshot_id,a.commit_oid FROM reviews r JOIN diff_review_artifacts a ON a.snapshot_id=r.snapshot_id
        JOIN diff_snapshots d ON d.id=r.snapshot_id AND d.execution_id=r.execution_id
        WHERE r.node_id=?1 AND r.state='queued' AND d.status='ready'",[node],|r|Ok(Target{id:r.get(0)?,snapshot:r.get(1)?,commit:r.get(2)?}))?;
    tx.execute("UPDATE reviews SET state='running',run_id=?2,updated_ms=?3,revision=revision+1 WHERE id=?1",
        params![target.id,run,time])?;
    Ok(target)
}

pub(super) fn pack(db: &Connection, target: &Target) -> Result<Vec<u8>> {
    let (pack, digest): (Vec<u8>, String) = db.query_row(
        "SELECT pack,pack_digest FROM diff_review_artifacts WHERE snapshot_id=?1 AND commit_oid=?2",
        params![target.snapshot, target.commit],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        store::digest(&pack) == digest,
        "invalid Review artifact digest"
    );
    Ok(pack)
}

pub(super) fn cleanup_closed_checkouts(service: &crate::service::Service) -> Result<()> {
    let area = service.root.join("review-scratch");
    crate::server::private_directory(&area, unsafe { libc::geteuid() })?;
    for entry in std::fs::read_dir(area)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| Uuid::parse_str(name).is_ok()) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let closed: bool = service.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM reviews v JOIN runs r ON r.id=v.run_id WHERE r.id=?1
             AND r.daemon_epoch<>?2 AND (json_extract(r.process_json,'$.exit.scope_empty')=1
                  OR json_extract(r.process_json,'$.restart_scope_empty')=1))",
            params![name, service.epoch],
            |r| r.get(0),
        )?;
        if closed {
            std::fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

pub(super) fn materialize(path: &Path, target: &Target, pack: Vec<u8>) -> Result<()> {
    wmcterm_git::materialize_review(path, &target.commit, pack)
}

// Codex 0.174.0 renders native review comments as Markdown. Parse only its
// observed comment block. The path and every line are verified against the snapshot.
fn display_findings(text: &str) -> Vec<Value> {
    let Some((_, comments)) = text
        .split_once("\nReview comment:\n")
        .or_else(|| text.split_once("\nReview comments:\n"))
        .or_else(|| text.split_once("\nFull review comments:\n"))
    else {
        return Vec::new();
    };
    let mut lines = comments.lines().peekable();
    let mut result = Vec::new();
    while let Some(line) = lines.next() {
        let Some((priority, heading)) = line
            .strip_prefix("- [P")
            .and_then(|line| line.split_once("] "))
        else {
            continue;
        };
        let Some((title, location)) = heading.rsplit_once(" — ") else {
            continue;
        };
        let Some((path, range)) = location.rsplit_once(':') else {
            continue;
        };
        let (start, end) = range.split_once('-').unwrap_or((range, range));
        let (Ok(priority), Ok(start), Ok(end)) = (
            priority.parse::<u64>(),
            start.parse::<u64>(),
            end.parse::<u64>(),
        ) else {
            continue;
        };
        let mut body = String::new();
        while let Some(indented) = lines.next_if(|line| line.starts_with("  ")) {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(indented.trim());
        }
        result.push(json!({"title":title,"body":body,"priority":priority,
            "code_location":{"absolute_file_path":path,"line_range":{"start":start,"end":end}}}));
        if result.len() == 64 {
            break;
        }
    }
    result
}

pub(super) fn record(
    tx: &Transaction<'_>,
    target: &Target,
    run: &str,
    turn: &str,
    text: &str,
) -> Result<()> {
    ensure!(text.len() <= 64 * 1024, "review result exceeds limit");
    let parsed = serde_json::from_str::<Value>(text).ok();
    let candidates = parsed
        .as_ref()
        .and_then(|value| value["findings"].as_array())
        .cloned()
        .unwrap_or_else(|| display_findings(text));
    let mut findings = Vec::new();
    for initial in candidates.iter().take(64) {
        let location = &initial["code_location"];
        let Some(path) = location["absolute_file_path"]
            .as_str()
            .and_then(|path| path.strip_prefix("/workspace/"))
        else {
            continue;
        };
        let (Some(start), Some(end), Some(title), Some(body), Some(priority)) = (
            location["line_range"]["start"].as_i64(),
            location["line_range"]["end"].as_i64(),
            initial["title"].as_str(),
            initial["body"].as_str(),
            initial["priority"].as_u64(),
        ) else {
            continue;
        };
        if start < 1
            || end < start
            || end - start >= 100
            || title.is_empty()
            || title.len() > 500
            || body.is_empty()
            || body.len() > 8192
            || priority > 3
        {
            continue;
        }
        let found = tx.query_row(
            "SELECT file_id,patch,patch_digest FROM diff_files WHERE snapshot_id=?1 AND path=?2",
            params![target.snapshot, path.as_bytes()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?, r.get::<_, String>(2)?)),
        ).optional()?;
        let Some((file_id, patch, patch_digest)) = found else {
            continue;
        };
        let patch = String::from_utf8_lossy(&patch);
        let lines = crate::diff::patch_lines(&patch, 0, patch.len());
        let visible: std::collections::HashMap<_, _> = lines
            .iter()
            .filter(|row| matches!(row["kind"].as_str(), Some("added" | "context")))
            .filter_map(|row| Some((row["new_line"].as_i64()?, row["offset"].as_i64()?)))
            .collect();
        let Some(offset) = visible.get(&start) else {
            continue;
        };
        if !(start..=end).all(|number| visible.contains_key(&number)) {
            continue;
        }
        let suggestion = initial["suggestion"]
            .as_str()
            .filter(|value| value.len() <= 4096);
        findings.push(json!({"id":Uuid::new_v4(),"severity":priority,"title":title,"description":body,
            "file_id":file_id,"path":path,"start_line":start,"end_line":end,"snapshot_id":target.snapshot,
            "run_id":run,"turn_id":turn,"source":"provider_review","suggestion":suggestion,
            "evidence":{"patch_digest":patch_digest,"offset":offset}}));
    }
    let changed=tx.execute("UPDATE reviews SET output_json=?3,updated_ms=?4 WHERE id=?1 AND run_id=?2 AND state='running' AND output_json IS NULL",
        params![target.id,run,json!({"source":"provider_review","snapshot_id":target.snapshot,"run_id":run,"turn_id":turn,
            "untrusted_text":text,"findings":findings}).to_string(),now()])?;
    ensure!(changed == 1, "stale or duplicate Review result");
    Ok(())
}

pub(super) fn decide(
    db: &mut Connection,
    epoch: &str,
    namespace: &str,
    p: &Value,
) -> Result<Value> {
    store::mutate(db, namespace, "review.decide", p, |tx| {
        let id = uuid(p, "review_id")?;
        let snapshot = uuid(p, "snapshot_id")?;
        let execution = uuid(p, "execution_id")?;
        let decision = crate::service::field(p, "decision")?;
        ensure!(
            matches!(decision, "approved" | "rejected" | "changes_requested"),
            "invalid_request"
        );
        let note = p["note"].as_str().unwrap_or("");
        ensure!(note.len() <= 4096, "invalid_request");
        let (version,execution_version,include):(i64,i64,bool)=tx.query_row("SELECT r.revision,e.revision,s.include_untracked
            FROM reviews r JOIN executions e ON e.id=r.execution_id JOIN diff_snapshots s ON s.id=r.snapshot_id
            WHERE r.id=?1 AND r.snapshot_id=?2 AND r.execution_id=?3 AND r.state='reviewed' AND e.state='awaiting_review' AND json_extract(e.frozen_json,'$.workflow_failure') IS NULL",
            params![id,snapshot,execution],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        revision(p, version)?;
        ensure!(
            p["expected_execution_revision"].as_i64() == Some(execution_version),
            "revision_conflict"
        );
        let validation = crate::diff::plan_snapshot(
            tx,
            epoch,
            &json!({"execution_id":execution,"comparison":"base","include_untracked":include}),
        )?;
        let decision_id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO review_decisions(id,review_id,validation_snapshot_id,expected_revision,expected_execution_revision,decision,note,state,created_ms)
            VALUES(?1,?2,?3,?4,?5,?6,?7,'pending',?8)",params![decision_id,id,validation["id"].as_str(),version,execution_version,decision,note,now()])?;
        Ok(
            json!({"id":decision_id,"review_id":id,"validation_snapshot_id":validation["id"],"state":"pending"}),
        )
    })
}

pub(super) fn decision(db: &Connection, p: &Value) -> Result<Value> {
    Ok(db.query_row("SELECT review_id,validation_snapshot_id,decision,state,reason_code FROM review_decisions WHERE id=?1",
        [uuid(p,"decision_id")?],|r|Ok(json!({"review_id":r.get::<_,String>(0)?,"validation_snapshot_id":r.get::<_,String>(1)?,
            "decision":r.get::<_,String>(2)?,"state":r.get::<_,String>(3)?,"reason_code":r.get::<_,Option<String>>(4)?})))?)
}

pub(super) fn supersede(tx: &Transaction<'_>, new: &str) -> Result<()> {
    let affected = {
        let mut stmt=tx.prepare("SELECT r.id,r.execution_id,t.id,t.project_id,r.state FROM reviews r
            JOIN diff_snapshots prior ON prior.id=r.snapshot_id JOIN diff_snapshots current ON current.execution_id=prior.execution_id AND current.id=?1
            JOIN executions e ON e.id=r.execution_id JOIN tasks t ON t.id=e.task_id
            WHERE r.state IN ('reviewed','approved') AND current.comparison=prior.comparison
              AND current.include_untracked=prior.include_untracked AND current.fingerprint<>prior.fingerprint")?;
        stmt.query_map([new], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (review, execution, task, project, state) in affected {
        let time = now();
        tx.execute(
            "UPDATE reviews SET state='stale',revision=revision+1,updated_ms=?2 WHERE id=?1",
            params![review, time],
        )?;
        if state == "approved" {
            let changed=tx.execute("UPDATE executions SET state='awaiting_review',finished_ms=NULL,revision=revision+1
                WHERE id=?1 AND state='succeeded' AND NOT EXISTS(SELECT 1 FROM executions n JOIN executions p ON p.id=?1
                    WHERE n.task_id=p.task_id AND n.execution_no>p.execution_no)",[&execution])?;
            if changed == 1 {
                tx.execute("UPDATE tasks SET state='awaiting_review',updated_ms=?2,revision=revision+1 WHERE id=?1 AND state='succeeded'",params![task,time])?;
            }
        }
        store::event(
            tx,
            "review.stale",
            "review",
            &review,
            0,
            &project,
            &json!({"new_snapshot_id":new}),
        )?;
    }
    Ok(())
}

pub(super) fn settle_decision(
    tx: &Transaction<'_>,
    snapshot: &str,
    status: &str,
    capture_reason: Option<&str>,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let pending=tx.query_row("SELECT d.id,r.id,r.execution_id,e.task_id,t.project_id,d.decision,d.expected_revision,
            d.expected_execution_revision,r.revision,e.revision,r.state,e.state,a.fingerprint,b.fingerprint,
            a.execution_id=e.id AND b.execution_id=e.id
            AND a.worktree_id=e.primary_worktree_id AND b.worktree_id=e.primary_worktree_id
            AND a.project_id=t.project_id AND b.project_id=t.project_id
            AND a.base_oid=e.base_oid AND b.base_oid=e.base_oid
            AND a.comparison='base' AND b.comparison='base'
            AND a.include_untracked=b.include_untracked
        FROM review_decisions d JOIN reviews r ON r.id=d.review_id JOIN executions e ON e.id=r.execution_id JOIN tasks t ON t.id=e.task_id
        JOIN diff_snapshots a ON a.id=r.snapshot_id JOIN diff_snapshots b ON b.id=d.validation_snapshot_id
        WHERE d.validation_snapshot_id=?1 AND d.state='pending'",[snapshot],|r|
        Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,
            r.get::<_,String>(5)?,r.get::<_,i64>(6)?,r.get::<_,i64>(7)?,r.get::<_,i64>(8)?,r.get::<_,i64>(9)?,
            r.get::<_,String>(10)?,r.get::<_,String>(11)?,r.get::<_,Option<String>>(12)?,r.get::<_,Option<String>>(13)?,r.get::<_,Option<bool>>(14)? == Some(true)))).optional()?;
    let Some((
        id,
        review,
        execution,
        task,
        project,
        decision,
        expected,
        expected_execution,
        version,
        execution_version,
        review_state,
        execution_state,
        old,
        new,
        binding_matches,
    )) = pending
    else {
        return Ok(());
    };
    let time = now();
    let reason = if status != "ready" {
        Some(capture_reason.unwrap_or("diff_capture_failed"))
    } else if !binding_matches || old.is_none() || old != new {
        Some("diff_content_changed")
    } else if version != expected
        || execution_version != expected_execution
        || review_state != "reviewed"
        || execution_state != "awaiting_review"
    {
        Some("revision_conflict")
    } else {
        None
    };
    if let Some(reason) = reason {
        tx.execute(
            "UPDATE review_decisions SET state='failed',reason_code=?2,finished_ms=?3 WHERE id=?1",
            params![id, reason, time],
        )?;
    } else {
        let aggregate = if decision == "approved" {
            "succeeded"
        } else {
            "failed"
        };
        tx.execute(
            "UPDATE reviews SET state=?2,revision=revision+1,updated_ms=?3 WHERE id=?1",
            params![review, decision, time],
        )?;
        tx.execute(
            "UPDATE executions SET state=?2,finished_ms=?3,revision=revision+1 WHERE id=?1",
            params![execution, aggregate, time],
        )?;
        tx.execute("UPDATE tasks SET state=?2,desired_state='idle',updated_ms=?3,revision=revision+1 WHERE id=?1",params![task,aggregate,time])?;
        tx.execute(
            "UPDATE review_decisions SET state='applied',finished_ms=?2 WHERE id=?1",
            params![id, time],
        )?;
    }
    store::event(
        tx,
        "review.decision",
        "review",
        &review,
        version,
        &project,
        &json!({"decision_id":id,"decision":decision,"reason_code":reason}),
    )?;
    Ok(())
}
