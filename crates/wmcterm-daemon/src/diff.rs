//! Diff snapshots are captured outside the daemon mutex and published in one transaction.

use crate::{
    service::{Service, uuid},
    store::{self, now},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs,
    os::unix::{ffi::OsStringExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use uuid::Uuid;
use wmcterm_git::{Comparison, FrozenDiff};

const META: &str = "SELECT id,execution_id,project_id,worktree_id,operation_id,comparison,include_untracked,
    base_oid,head_oid,index_oid,working_oid,old_oid,new_oid,fingerprint,status,reason_code,created_ms,finished_ms
    FROM diff_snapshots";

fn metadata(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id":row.get::<_,String>(0)?, "execution_id":row.get::<_,String>(1)?, "project_id":row.get::<_,String>(2)?,
        "worktree_id":row.get::<_,String>(3)?, "operation_id":row.get::<_,String>(4)?,
        "comparison":row.get::<_,String>(5)?, "include_untracked":row.get::<_,bool>(6)?,
        "base_oid":row.get::<_,String>(7)?, "head_oid":row.get::<_,Option<String>>(8)?,"index_oid":row.get::<_,Option<String>>(9)?,
        "working_oid":row.get::<_,Option<String>>(10)?, "old_oid":row.get::<_,Option<String>>(11)?, "new_oid":row.get::<_,Option<String>>(12)?,
        "fingerprint":row.get::<_,Option<String>>(13)?, "status":row.get::<_,String>(14)?, "reason_code":row.get::<_,Option<String>>(15)?,
        "created_ms":row.get::<_,i64>(16)?, "finished_ms":row.get::<_,Option<i64>>(17)?
    }))
}

pub(super) fn dispatch(
    service: &mut Service,
    namespace: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    match method {
        "diff.snapshot" => store::mutate(&mut service.db, namespace, method, p, |tx| {
            plan_snapshot(tx, &service.epoch, p)
        }),
        "diff.get" => {
            let id = uuid(p, "snapshot_id")?;
            let mut result =
                service
                    .db
                    .query_row(&format!("{META} WHERE id=?1"), [&id], metadata)?;
            result["review_artifact"] = json!(service.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM diff_review_artifacts WHERE snapshot_id=?1)",
                [&id],
                |r| r.get::<_, bool>(0)
            )?);
            result["review_commit_oid"] = json!(
                service
                    .db
                    .query_row(
                        "SELECT commit_oid FROM diff_review_artifacts WHERE snapshot_id=?1",
                        [&id],
                        |r| r.get::<_, String>(0)
                    )
                    .optional()?
            );
            result["untracked_count"] = json!(service.db.query_row("SELECT COALESCE(json_array_length(untracked_json),0) FROM diff_snapshots WHERE id=?1", [&id], |r| r.get::<_,i64>(0))?);
            result["superseded"] = json!(service.db.query_row("SELECT EXISTS(SELECT 1 FROM diff_snapshots d
                JOIN diff_snapshots n ON n.execution_id=d.execution_id AND n.comparison=d.comparison AND n.include_untracked=d.include_untracked
                WHERE d.id=?1 AND d.status='ready' AND n.status='ready' AND n.rowid>d.rowid AND n.fingerprint<>d.fingerprint)", [&id], |r|r.get::<_,bool>(0))?);
            Ok(result)
        }
        "diff.list" => {
            let id = uuid(p, "execution_id")?;
            let mut stmt = service.db.prepare(&format!(
                "{META} WHERE execution_id=?1 ORDER BY created_ms DESC,id DESC LIMIT 128"
            ))?;
            let items = stmt
                .query_map([id], metadata)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"items":items}))
        }
        "diff.untracked" => {
            let id = uuid(p, "snapshot_id")?;
            ready(&service.db, &id)?;
            let offset = p["offset"].as_i64().unwrap_or(0).clamp(0, 256);
            let mut statement = service.db.prepare(
                "SELECT item.value FROM diff_snapshots d,json_each(d.untracked_json) item
                WHERE d.id=?1 AND item.key>=?2 ORDER BY item.key LIMIT 21",
            )?;
            let mut values = statement
                .query_map(params![id, offset], |r| r.get::<_, String>(0))?
                .map(|value| Ok(serde_json::from_str::<Value>(&value?)?))
                .collect::<Result<Vec<_>>>()?;
            let next = (values.len() > 20).then_some(offset + 20);
            values.truncate(20);
            Ok(json!({"items":values,"next_offset":next}))
        }
        "diff.page" => files(&service.db, p),
        "diff.file" => patch(&service.db, p),
        "diff.comment.add" | "diff.comment.update" | "diff.comment.list" => {
            comment_rpc(&mut service.db, namespace, method, p)
        }
        _ => bail!("method_not_found"),
    }
}

pub(super) fn plan_snapshot(
    tx: &rusqlite::Transaction<'_>,
    epoch: &str,
    p: &Value,
) -> Result<Value> {
    let execution = uuid(p, "execution_id")?;
    let comparison = p["comparison"].as_str().unwrap_or("base");
    comparison_kind(comparison)?;
    let include_untracked = p
        .get("include_untracked")
        .map(|v| v.as_bool().context("invalid include_untracked"))
        .transpose()?
        .unwrap_or(false);
    let (project, worktree, base, state): (String,String,String,String) = tx.query_row(
                "SELECT t.project_id,w.id,e.base_oid,e.state FROM executions e JOIN tasks t ON t.id=e.task_id
                 JOIN worktrees w ON w.id=e.primary_worktree_id AND w.project_id=t.project_id
                 WHERE e.id=?1 AND w.origin='managed' AND w.state='ready'",
                [&execution], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    ensure!(
        matches!(
            state.as_str(),
            "succeeded" | "awaiting_review" | "failed" | "cancelled"
        ),
        "invalid_state: execution must settle before Diff capture"
    );
    let busy: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM worktree_claims WHERE worktree_id=?1)
                OR EXISTS(SELECT 1 FROM diff_snapshots WHERE worktree_id=?1 AND status IN ('pending','capturing'))",
                [&worktree], |r| r.get(0))?;
    ensure!(
        !busy,
        "invalid_state: Worktree already owned by a writer or Diff capture"
    );
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM diff_snapshots WHERE status IN ('pending','capturing','ready')",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        count < 128,
        "invalid_state: Diff snapshot retention quota reached"
    );
    let id = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    let time = now();
    tx.execute("INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
                VALUES(?1,'diff.snapshot','snapshot',?2,?3,'planned',?4,?5,?5)",
                params![operation,id,epoch,json!({"execution_id":execution,"worktree_id":worktree,
                    "comparison":comparison,"base_oid":base,"include_untracked":include_untracked}).to_string(),time])?;
    tx.execute("INSERT INTO diff_snapshots(id,execution_id,project_id,worktree_id,operation_id,comparison,include_untracked,base_oid,status,created_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",params![id,execution,project,worktree,operation,comparison,include_untracked,base,time])?;
    let result = tx.query_row(&format!("{META} WHERE id=?1"), [&id], metadata)?;
    store::event(tx, "diff.planned", "snapshot", &id, 0, &project, &result)?;
    Ok(result)
}

fn comparison_kind(comparison: &str) -> Result<Comparison> {
    match comparison {
        "base" => Ok(Comparison::Base),
        "staged" => Ok(Comparison::Staged),
        "unstaged" => Ok(Comparison::Unstaged),
        _ => bail!("invalid_request"),
    }
}

pub(super) fn path_label(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw)
        .chars()
        .flat_map(|ch| {
            if ch.is_control() {
                ch.escape_default().collect::<Vec<_>>()
            } else {
                vec![ch]
            }
        })
        .collect()
}

fn hex(raw: &[u8]) -> String {
    use std::fmt::Write;
    raw.iter()
        .fold(String::with_capacity(raw.len() * 2), |mut output, byte| {
            write!(output, "{byte:02x}").expect("write to string");
            output
        })
}

fn ready(db: &Connection, id: &str) -> Result<()> {
    let state: String =
        db.query_row("SELECT status FROM diff_snapshots WHERE id=?1", [id], |r| {
            r.get(0)
        })?;
    ensure!(
        state == "ready",
        "invalid_state: Diff snapshot is not ready"
    );
    Ok(())
}

fn files(db: &Connection, p: &Value) -> Result<Value> {
    let id = uuid(p, "snapshot_id")?;
    ready(db, &id)?;
    let after = p["after_file_id"].as_i64().unwrap_or(0).max(0);
    let limit = p["limit"].as_i64().unwrap_or(20).clamp(1, 40) as usize;
    let directory = p["directory_hex"].as_str().unwrap_or_default();
    ensure!(
        directory.len() <= 8192 && directory.len().is_multiple_of(2),
        "invalid directory filter"
    );
    let prefix = directory
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair)?, 16).map_err(Into::into))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        prefix.is_empty() || prefix.ends_with(b"/"),
        "invalid directory filter"
    );
    let mut stmt = db.prepare("SELECT file_id,path,old_path,change_type,old_mode,new_mode,additions,deletions,binary,untracked,truncated
        FROM diff_files WHERE snapshot_id=?1 AND file_id>?2 AND (length(?4)=0 OR substr(path,1,length(?4))=?4)
        ORDER BY file_id LIMIT ?3")?;
    let mut items = stmt.query_map(params![id,after,limit+1,prefix], |r| {
        let path:Vec<u8> = r.get(1)?;
        let old:Option<Vec<u8>> = r.get(2)?;
        Ok(json!({"file_id":r.get::<_,i64>(0)?,"path":path_label(&path),"path_hex":hex(&path),
           "old_path":old.as_deref().map(path_label),"old_path_hex":old.as_deref().map(hex),"status":r.get::<_,String>(3)?,
           "old_mode":r.get::<_,String>(4)?,"new_mode":r.get::<_,String>(5)?,"additions":r.get::<_,Option<i64>>(6)?,
           "deletions":r.get::<_,Option<i64>>(7)?,"binary":r.get::<_,bool>(8)?,
           "untracked":r.get::<_,bool>(9)?,"truncated":r.get::<_,bool>(10)?}))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = if more {
        items.last().and_then(|item| item["file_id"].as_i64())
    } else {
        None
    };
    Ok(json!({"items":items,"next_after_file_id":next}))
}

fn patch(db: &Connection, p: &Value) -> Result<Value> {
    let id = uuid(p, "snapshot_id")?;
    ready(db, &id)?;
    let file = p["file_id"]
        .as_i64()
        .filter(|n| *n > 0)
        .context("invalid file_id")?;
    let (payload, digest, truncated, binary): (Vec<u8>, String, bool, bool) = db.query_row(
        "SELECT patch,patch_digest,truncated,binary FROM diff_files WHERE snapshot_id=?1 AND file_id=?2",
        params![id,file], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    ensure!(
        store::digest(&payload) == digest,
        "invalid Diff patch integrity"
    );
    let text = String::from_utf8_lossy(&payload);
    let offset = p["offset"].as_u64().unwrap_or(0) as usize;
    ensure!(
        offset <= text.len() && text.is_char_boundary(offset),
        "invalid Diff byte offset"
    );
    let mut end = (offset + 16 * 1024).min(text.len());
    if let Some((column, _)) = text.as_bytes()[offset..end]
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(159)
    {
        end = offset + column + 1;
    }
    if end < text.len() {
        if let Some(line) = text.as_bytes()[offset..end]
            .iter()
            .rposition(|b| *b == b'\n')
        {
            end = offset + line + 1;
        } else {
            while !text.is_char_boundary(end) {
                end -= 1;
            }
        }
    }
    let mut hunks = Vec::new();
    let mut byte = 0;
    for line in text.split_inclusive('\n') {
        if line.starts_with("@@ ") {
            let label = line.split_once(" @@").map_or("@@", |(header, _)| header);
            hunks.push(json!({"offset":byte,"label":label.chars().take(80).collect::<String>()}));
            if hunks.len() == 128 {
                break;
            }
        }
        byte += line.len();
    }
    Ok(
        json!({"file_id":file,"offset":offset,"next_offset":(end<text.len()).then_some(end),"text":&text[offset..end],
       "lines":patch_lines(&text,offset,end),"hunks":hunks,
       "binary":binary,"truncated":truncated,"patch_digest":digest}),
    )
}

pub(super) fn patch_lines(text: &str, from: usize, through: usize) -> Vec<Value> {
    let mut old = None;
    let mut new = None;
    let mut byte = 0;
    let mut output = Vec::new();
    for line in text.split_inclusive('\n') {
        let end = byte + line.len();
        if byte >= through {
            break;
        }
        let (kind, left, right) = if let Some(header) = line.strip_prefix("@@ ") {
            let mut fields = header.split_ascii_whitespace();
            let start = |field: Option<&str>, sign: char| {
                field?
                    .strip_prefix(sign)?
                    .split(',')
                    .next()?
                    .parse::<u64>()
                    .ok()
            };
            old = start(fields.next(), '-');
            new = start(fields.next(), '+');
            ("hunk", old, new)
        } else if old.is_some() && new.is_some() {
            match line.as_bytes().first() {
                Some(b'-') => {
                    let previous = old;
                    old = old.and_then(|n| n.checked_add(1));
                    ("deleted", previous, None)
                }
                Some(b'+') => {
                    let previous = new;
                    new = new.and_then(|n| n.checked_add(1));
                    ("added", None, previous)
                }
                Some(b' ') => {
                    let left = old;
                    let right = new;
                    old = old.and_then(|n| n.checked_add(1));
                    new = new.and_then(|n| n.checked_add(1));
                    ("context", left, right)
                }
                _ => ("metadata", None, None),
            }
        } else {
            ("metadata", None, None)
        };
        if end > from {
            let visible = &text[from.max(byte)..through.min(end)];
            output.push(
                json!({"kind":kind,"old_line":left,"new_line":right,"offset":byte,
                "text":visible.trim_end_matches('\n')}),
            );
        }
        byte = end;
    }
    output
}

struct Job {
    id: String,
    operation: String,
    project: String,
    path: PathBuf,
    identity: Vec<u8>,
    base: String,
    comparison: Comparison,
    include_untracked: bool,
    review_artifact: bool,
}

fn claim(service: &mut Service) -> Result<Option<Job>> {
    let tx = service
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row = tx.query_row("SELECT d.id,d.operation_id,d.project_id,w.path,r.identity_key,d.base_oid,d.comparison,d.include_untracked,
        NOT EXISTS(SELECT 1 FROM review_decisions v WHERE v.validation_snapshot_id=d.id)
        FROM diff_snapshots d JOIN worktrees w ON w.id=d.worktree_id JOIN projects p ON p.id=d.project_id
        JOIN repositories r ON r.id=p.repository_id WHERE d.status='pending' ORDER BY d.created_ms,d.id LIMIT 1", [], |r|
        Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Vec<u8>>(3)?,
            r.get::<_,Vec<u8>>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,bool>(7)?,r.get::<_,bool>(8)?))).optional()?;
    let Some((
        id,
        operation,
        project,
        path,
        identity,
        base,
        comparison,
        include_untracked,
        review_artifact,
    )) = row
    else {
        return Ok(None);
    };
    let comparison = comparison_kind(&comparison)?;
    tx.execute(
        "UPDATE diff_snapshots SET status='capturing' WHERE id=?1",
        [&id],
    )?;
    tx.execute(
        "UPDATE operation_intents SET state='dispatching',updated_ms=?2 WHERE id=?1",
        params![operation, now()],
    )?;
    tx.commit()?;
    Ok(Some(Job {
        id,
        operation,
        project,
        path: PathBuf::from(OsString::from_vec(path)),
        identity,
        base,
        comparison,
        include_untracked,
        review_artifact,
    }))
}

fn capture(job: &Job, scratch: &Path) -> Result<FrozenDiff> {
    let repo = wmcterm_git::discover(&job.path)?;
    ensure!(
        repo.root == job.path && repo.identity.as_bytes() == job.identity,
        "Diff repository identity changed"
    );
    wmcterm_git::freeze(
        &repo,
        &job.base,
        job.comparison,
        job.include_untracked,
        job.review_artifact,
        scratch,
    )
}

fn finish(db: &mut Connection, job: &Job, result: Result<FrozenDiff>) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    complete_capture(&tx, job, result)?;
    tx.commit()?;
    Ok(())
}

fn complete_capture(
    tx: &rusqlite::Transaction<'_>,
    job: &Job,
    result: Result<FrozenDiff>,
) -> Result<()> {
    let time = now();
    let (status, reason, fingerprint) = match result {
        Ok(diff) => {
            let untracked: Vec<_> = diff
                .untracked
                .iter()
                .map(|path| json!({"path":path_label(path),"path_hex":hex(path)}))
                .collect();
            let fingerprint = store::digest(serde_json::to_string(&json!({
                "base_oid":job.base,"head_oid":diff.head_oid,"index_oid":diff.index_oid,"working_oid":diff.working_oid,
                "old_oid":diff.old_oid,"new_oid":diff.new_oid,"include_untracked":job.include_untracked,"untracked":untracked
            }))?.as_bytes());
            for (number, file) in diff.files.iter().enumerate() {
                tx.execute(
                    "INSERT INTO diff_files VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
                    params![
                        job.id,
                        number + 1,
                        file.path,
                        file.old_path,
                        file.status,
                        file.old_mode,
                        file.new_mode,
                        file.additions,
                        file.deletions,
                        file.binary,
                        file.untracked,
                        file.truncated,
                        file.patch,
                        store::digest(&file.patch)
                    ],
                )?;
            }
            if let Some(artifact) = diff.review {
                let stored: i64 = tx.query_row(
                    "SELECT COALESCE(sum(length(pack)),0) FROM diff_review_artifacts",
                    [],
                    |r| r.get(0),
                )?;
                if stored + artifact.pack.len() as i64 <= 128 * 1024 * 1024 {
                    tx.execute(
                        "INSERT INTO diff_review_artifacts VALUES(?1,?2,?3,?4)",
                        params![
                            job.id,
                            artifact.commit_oid,
                            store::digest(&artifact.pack),
                            artifact.pack
                        ],
                    )?;
                }
            }
            let changed = tx.execute("UPDATE diff_snapshots SET status='ready',head_oid=?2,index_oid=?3,working_oid=?4,old_oid=?5,
                new_oid=?6,fingerprint=?7,untracked_json=?8,finished_ms=?9 WHERE id=?1 AND status='capturing'",
                params![job.id,diff.head_oid,diff.index_oid,diff.working_oid,diff.old_oid,diff.new_oid,fingerprint,
                    json!(untracked).to_string(),time])?;
            ensure!(changed == 1, "stale Diff operation");
            ("ready", None, Some(fingerprint))
        }
        Err(error) => {
            let message = error.to_string();
            let reason = if message == "diff_content_changed" {
                "diff_content_changed"
            } else if message == "diff_publish_failed" {
                "diff_publish_failed"
            } else if message.contains("timed out") {
                "diff_capture_timeout"
            } else if message.contains("exceeds limit")
                || message.contains("byte limit")
                || message.contains("oversized")
            {
                "diff_capacity_exceeded"
            } else {
                "diff_capture_failed"
            };
            tx.execute("UPDATE diff_snapshots SET status='failed',reason_code=?2,finished_ms=?3 WHERE id=?1 AND status='capturing'",
                params![job.id,reason,time])?;
            ("failed", Some(reason), None)
        }
    };
    if status == "ready" {
        crate::review::supersede(tx, &job.id)?;
    }
    crate::review::settle_decision(tx, &job.id, status, reason)?;
    let summary = json!({"status":status,"reason_code":reason,"fingerprint":fingerprint});
    tx.execute("UPDATE operation_intents SET state=?2,outcome_json=?3,updated_ms=?4 WHERE id=?1 AND state='dispatching'",
        params![job.operation,if status=="ready" {"done"} else {"failed"},summary.to_string(),time])?;
    store::event(
        tx,
        if status == "ready" {
            "diff.ready"
        } else {
            "diff.failed"
        },
        "snapshot",
        &job.id,
        0,
        &job.project,
        &summary,
    )?;
    Ok(())
}

pub(super) fn publish_candidate(
    tx: &rusqlite::Transaction<'_>,
    execution: &str,
    node: &str,
    integration: &str,
    reference: &str,
    diff: FrozenDiff,
) -> Result<String> {
    let (project, worktree, base, epoch): (String, String, String, String) = tx.query_row(
        "SELECT t.project_id,e.primary_worktree_id,e.base_oid,m.daemon_epoch
         FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
         JOIN service_meta m ON m.singleton=1 WHERE n.id=?1 AND e.id=?2",
        params![node, execution],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM diff_snapshots WHERE status IN ('pending','capturing','ready')",
        [],
        |r| r.get(0),
    )?;
    ensure!(count < 128, "candidate snapshot retention quota reached");
    let id = Uuid::new_v4().to_string();
    let operation = Uuid::new_v4().to_string();
    let head = diff.head_oid.clone();
    let time = now();
    let input = json!({"execution_id":execution,"node_id":node,"integration_operation_id":integration,
        "candidate_ref":reference,"candidate_oid":head,"base_oid":base});
    tx.execute("INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,state,input_json,created_ms,updated_ms)
        VALUES (?1,'diff.snapshot','snapshot',?2,?3,'dispatching',?4,?5,?5)",params![operation,id,epoch,input.to_string(),time])?;
    tx.execute("INSERT INTO diff_snapshots(id,execution_id,project_id,worktree_id,operation_id,comparison,include_untracked,base_oid,status,created_ms)
        VALUES (?1,?2,?3,?4,?5,'base',0,?6,'capturing',?7)",params![id,execution,project,worktree,operation,base,time])?;
    let job = Job {
        id: id.clone(),
        operation,
        project,
        path: PathBuf::new(),
        identity: Vec::new(),
        base,
        comparison: Comparison::Base,
        include_untracked: false,
        review_artifact: true,
    };
    complete_capture(tx, &job, Ok(diff))?;
    let reviewable: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM diff_review_artifacts WHERE snapshot_id=?1)",
        [&id],
        |r| r.get(0),
    )?;
    ensure!(reviewable, "candidate review storage quota reached");
    Ok(id)
}

pub(super) fn start(service: Arc<Mutex<Service>>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        loop {
            let (job, root) = {
                let mut service = service.lock().unwrap();
                if service.stop {
                    break;
                }
                (claim(&mut service), service.root.clone())
            };
            match job {
                Ok(Some(job)) => {
                    let scratch = root.join("diff-scratch").join(&job.id);
                    let result = fs::DirBuilder::new()
                        .mode(0o700)
                        .create(&scratch)
                        .map_err(Into::into)
                        .and_then(|()| capture(&job, &scratch));
                    let _ = fs::remove_dir_all(&scratch);
                    let mut service = service.lock().unwrap();
                    if let Err(error) = finish(&mut service.db, &job, result) {
                        crate::runner::log_runtime_error("diff_capture", None, &error);
                        if let Err(error) = finish(
                            &mut service.db,
                            &job,
                            Err(anyhow::anyhow!("diff_publish_failed")),
                        ) {
                            crate::runner::log_runtime_error("diff_publish", None, &error);
                        }
                    }
                }
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(error) => {
                    crate::runner::log_runtime_error("diff_claim", None, &error);
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    })
}

pub(super) fn prune(db: &mut Connection, time: i64) -> Result<()> {
    const RETENTION_MS: i64 = 30 * 24 * 60 * 60 * 1000;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let victims = {
        let mut query = tx.prepare(
            "SELECT d.id,d.project_id FROM diff_snapshots d
            WHERE d.status='ready' AND d.finished_ms<?1
            AND NOT EXISTS(SELECT 1 FROM reviews r WHERE r.snapshot_id=d.id)
            AND NOT EXISTS(SELECT 1 FROM review_decisions v WHERE v.validation_snapshot_id=d.id)
            AND NOT EXISTS(SELECT 1 FROM diff_comments c WHERE c.snapshot_id=d.id)
            AND NOT EXISTS(SELECT 1 FROM workflow_candidate_artifacts a JOIN executions e ON e.id=a.execution_id
                WHERE a.snapshot_id=d.id AND e.state IN ('queued','running','awaiting_review','blocked','cancelling'))
            ORDER BY d.finished_ms LIMIT 8",
        )?;
        query
            .query_map([time - RETENTION_MS], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (id, project) in victims {
        tx.execute(
            "DELETE FROM diff_review_artifacts WHERE snapshot_id=?1",
            [&id],
        )?;
        tx.execute("DELETE FROM diff_files WHERE snapshot_id=?1", [&id])?;
        tx.execute(
            "UPDATE diff_snapshots SET status='expired',untracked_json=NULL,
            reason_code='diff_retention_elapsed' WHERE id=?1",
            [&id],
        )?;
        store::event(
            &tx,
            "diff.expired",
            "snapshot",
            &id,
            0,
            &project,
            &json!({}),
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn recover(service: &mut Service) -> Result<()> {
    let scratch = service.root.join("diff-scratch");
    crate::server::private_directory(&scratch, unsafe { libc::geteuid() })?;
    let mut stmt = service.db.prepare(
        "SELECT id,operation_id,project_id FROM diff_snapshots WHERE status='capturing'",
    )?;
    let crashed = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (id, operation, project) in crashed {
        let dir = scratch.join(Uuid::parse_str(&id)?.to_string());
        match fs::remove_dir_all(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let tx = service.db.transaction()?;
        let time = now();
        tx.execute("UPDATE diff_snapshots SET status='failed',reason_code='diff_capture_interrupted',finished_ms=?2 WHERE id=?1",params![id,time])?;
        tx.execute("UPDATE operation_intents SET state='failed',outcome_json='{\"reason_code\":\"diff_capture_interrupted\"}',updated_ms=?2 WHERE id=?1",
            params![operation,time])?;
        crate::review::settle_decision(&tx, &id, "failed", Some("diff_capture_interrupted"))?;
        store::event(
            &tx,
            "diff.failed",
            "snapshot",
            &id,
            0,
            &project,
            &json!({"reason_code":"diff_capture_interrupted"}),
        )?;
        tx.commit()?;
    }
    Ok(())
}

fn comment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"id":row.get::<_,String>(0)?,"snapshot_id":row.get::<_,String>(1)?,"file_id":row.get::<_,i64>(2)?,
        "side":row.get::<_,Option<String>>(3)?,"line":row.get::<_,Option<i64>>(4)?,"context_digest":row.get::<_,String>(5)?,
        "body":row.get::<_,String>(6)?,"resolved":row.get::<_,bool>(7)?,"revision":row.get::<_,i64>(8)?,
        "created_ms":row.get::<_,i64>(9)?,"updated_ms":row.get::<_,i64>(10)?}),
    )
}

const COMMENT: &str = "SELECT id,snapshot_id,file_id,side,line_no,context_digest,body,resolved,revision,created_ms,updated_ms FROM diff_comments";

fn comment_body(p: &Value) -> Result<&str> {
    let body = crate::service::field(p, "body")?;
    ensure!(
        body.len() <= 2048,
        "invalid_request: Diff comment exceeds 2048 bytes"
    );
    Ok(body)
}

fn comment_rpc(db: &mut Connection, namespace: &str, method: &str, p: &Value) -> Result<Value> {
    let snapshot = uuid(p, "snapshot_id")?;
    ready(db, &snapshot)?;
    let file = p["file_id"]
        .as_i64()
        .filter(|n| *n > 0)
        .context("invalid file_id")?;
    if method == "diff.comment.list" {
        let mut stmt = db.prepare(&format!(
            "{COMMENT} WHERE snapshot_id=?1 AND file_id=?2 ORDER BY created_ms,id LIMIT 50"
        ))?;
        let items = stmt
            .query_map(params![snapshot, file], comment)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        return Ok(json!({"items":items}));
    }
    store::mutate(db, namespace, method, p, |tx| {
        let (project, payload, digest, truncated):(String,Vec<u8>,String,bool) = tx.query_row(
            "SELECT d.project_id,f.patch,f.patch_digest,f.truncated FROM diff_snapshots d JOIN diff_files f ON f.snapshot_id=d.id
             WHERE d.id=?1 AND f.file_id=?2",params![snapshot,file],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        ensure!(
            store::digest(&payload) == digest,
            "invalid Diff patch integrity"
        );
        let time = now();
        let id = if method == "diff.comment.add" {
            let body = comment_body(p)?;
            let (side, line, anchor) = match (p["side"].as_str(), p["line"].as_i64()) {
                (None, None) if p["side"].is_null() && p["line"].is_null() => (None, None, digest),
                (Some(side @ ("old" | "new")), Some(line)) if line > 0 => {
                    let text = String::from_utf8_lossy(&payload);
                    let text = if truncated {
                        text.rsplit_once('\n')
                            .map(|(prefix, _)| prefix)
                            .unwrap_or("")
                    } else {
                        &text
                    };
                    let field = if side == "old" {
                        "old_line"
                    } else {
                        "new_line"
                    };
                    let rows = patch_lines(text, 0, text.len());
                    let row = rows
                        .iter()
                        .find(|row| row["kind"] != "hunk" && row[field].as_i64() == Some(line))
                        .context("invalid_state: comment line not present in captured Diff")?;
                    let anchor = store::digest(
                        json!([digest, side, line, row["text"]])
                            .to_string()
                            .as_bytes(),
                    );
                    (Some(side), Some(line), anchor)
                }
                _ => bail!("invalid_request"),
            };
            let count: i64 = tx.query_row(
                "SELECT count(*) FROM diff_comments WHERE snapshot_id=?1 AND file_id=?2",
                params![snapshot, file],
                |r| r.get(0),
            )?;
            ensure!(count < 50, "invalid_state: Diff comment quota reached");
            let id = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO diff_comments(id,snapshot_id,file_id,side,line_no,context_digest,body,created_ms,updated_ms)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)",params![id,snapshot,file,side,line,anchor,body,time])?;
            id
        } else {
            let id = uuid(p, "comment_id")?;
            let current = tx.query_row(
                &format!("{COMMENT} WHERE id=?1 AND snapshot_id=?2 AND file_id=?3"),
                params![id, snapshot, file],
                comment,
            )?;
            crate::service::revision(
                p,
                current["revision"]
                    .as_i64()
                    .context("missing comment revision")?,
            )?;
            let body = if p.get("body").is_some() {
                comment_body(p)?
            } else {
                current["body"].as_str().context("missing comment body")?
            };
            let resolved = p
                .get("resolved")
                .map(|value| value.as_bool().context("invalid resolved"))
                .transpose()?
                .unwrap_or(current["resolved"] == true);
            tx.execute("UPDATE diff_comments SET body=?2,resolved=?3,revision=revision+1,updated_ms=?4 WHERE id=?1",params![id,body,resolved,time])?;
            id
        };
        let next = tx.query_row(&format!("{COMMENT} WHERE id=?1"), [&id], comment)?;
        store::event(
            tx,
            if method == "diff.comment.add" {
                "diff.comment_added"
            } else {
                "diff.comment_updated"
            },
            "diff_comment",
            &id,
            next["revision"].as_i64().unwrap_or(1),
            &project,
            &json!({"snapshot_id":snapshot,"file_id":file,"resolved":next["resolved"]}),
        )?;
        Ok(next)
    })
}
