use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub(super) const SCHEMA_VERSION: i64 = 10;
const SCHEMA: &str = include_str!("0001.sql");
const P2_SCHEMA: &str = include_str!("0002.sql");
const SCHEDULE_SCHEMA: &str = include_str!("0006.sql");
const WORKFLOW_CONTROL_SCHEMA: &str = include_str!("0005.sql");
const DIFF_SCHEMA: &str = include_str!("0004.sql");
const TRANSCRIPT_SCHEMA: &str = include_str!("0003.sql");
const TRANSCRIPT_MAX_AGE_MS: i64 = 30 * 86_400_000;
const TRANSCRIPT_MAX_OUTPUT_ROWS: i64 = 32_768;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn is_storage_error(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode;
    matches!(
        error
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(
            ErrorCode::DiskFull
                | ErrorCode::SystemIoFailure
                | ErrorCode::DatabaseCorrupt
                | ErrorCode::NotADatabase
                | ErrorCode::ReadOnly
                | ErrorCode::CannotOpen
                | ErrorCode::OutOfMemory
        )
    )
}

pub fn open(path: &Path, epoch: &str) -> Result<Connection> {
    open_at(path, epoch, SCHEMA_VERSION)
}

fn open_at(path: &Path, epoch: &str, target: i64) -> Result<Connection> {
    let mut db = Connection::open(path)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=2500; PRAGMA synchronous=FULL;")?;
    let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
    ensure!(mode == "wal", "database does not support WAL");
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        (0..=target).contains(&version) && target <= SCHEMA_VERSION,
        "unsupported database version {version}"
    );
    let checksum = digest(SCHEMA.as_bytes());
    if version == 0 {
        tx.execute_batch(SCHEMA)?;
        tx.execute(
            "INSERT INTO schema_migrations VALUES (1,?1,?2)",
            params![checksum, now()],
        )?;
        tx.execute(
            "INSERT INTO service_meta VALUES (1,?1,?2,0)",
            params![Uuid::new_v4().to_string(), epoch],
        )?;
        tx.pragma_update(None, "user_version", 1)?;
    } else {
        let recorded: String = tx.query_row(
            "SELECT checksum FROM schema_migrations WHERE version=1",
            [],
            |r| r.get(0),
        )?;
        ensure!(recorded == checksum, "database migration checksum mismatch");
        tx.execute(
            "UPDATE service_meta SET daemon_epoch=?1 WHERE singleton=1",
            [epoch],
        )?;
    }
    if target >= 2 {
        let checksum = digest(P2_SCHEMA.as_bytes());
        if version < 2 {
            tx.execute_batch(P2_SCHEMA)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (2,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 2)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=2",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 2 checksum mismatch"
            );
        }
    }
    if target >= 3 {
        let checksum = digest(TRANSCRIPT_SCHEMA.as_bytes());
        if version < 3 {
            tx.execute_batch(TRANSCRIPT_SCHEMA)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (3,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 3)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=3",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 3 checksum mismatch"
            );
        }
    }
    if target >= 4 {
        let checksum = digest(DIFF_SCHEMA.as_bytes());
        if version < 4 {
            tx.execute_batch(DIFF_SCHEMA)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (4,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 4)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=4",
                [],
                |r| r.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 4 checksum mismatch"
            );
        }
    }
    if target >= 5 {
        let checksum = digest(WORKFLOW_CONTROL_SCHEMA.as_bytes());
        if version < 5 {
            tx.execute_batch(WORKFLOW_CONTROL_SCHEMA)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (5,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 5)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=5",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 5 checksum mismatch"
            );
        }
    }
    if target >= 6 {
        let checksum = digest(SCHEDULE_SCHEMA.as_bytes());
        if version < 6 {
            tx.execute_batch(SCHEDULE_SCHEMA)?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (6,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 6)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=6",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 6 checksum mismatch"
            );
        }
    }
    if target >= 7 {
        let checksum = digest(include_str!("0007.sql").as_bytes());
        if version < 7 {
            tx.execute_batch(include_str!("0007.sql"))?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (7,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 7)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=7",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 7 checksum mismatch"
            );
        }
    }
    if target >= 8 {
        let checksum = digest(include_str!("0008.sql").as_bytes());
        if version < 8 {
            tx.execute_batch(include_str!("0008.sql"))?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (8,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 8)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=8",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 8 checksum mismatch"
            );
        }
    }
    if target >= 9 {
        let checksum = digest(include_str!("0009.sql").as_bytes());
        if version < 9 {
            tx.execute_batch(include_str!("0009.sql"))?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (9,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 9)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=9",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 9 checksum mismatch"
            );
        }
    }
    if target >= 10 {
        let checksum = digest(include_str!("0010.sql").as_bytes());
        if version < 10 {
            tx.execute_batch(include_str!("0010.sql"))?;
            tx.execute(
                "INSERT INTO schema_migrations VALUES (10,?1,?2)",
                params![checksum, now()],
            )?;
            tx.pragma_update(None, "user_version", 10)?;
        } else {
            let recorded: String = tx.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=10",
                [],
                |row| row.get(0),
            )?;
            ensure!(
                recorded == checksum,
                "database migration 10 checksum mismatch"
            );
        }
    }
    tx.commit()?;
    Ok(db)
}

pub(super) fn prune_transcript(db: &mut Connection, time: i64) -> Result<usize> {
    let cutoff = time.saturating_sub(TRANSCRIPT_MAX_AGE_MS);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let candidates = {
        let mut stmt = tx.prepare("SELECT e.seq,e.object_id FROM events e JOIN runs r ON r.id=e.object_id
            WHERE e.kind='run.output' AND e.object_type='run' AND r.state IN ('completed','failed','interrupted','cancelled')
            AND r.finished_ms IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM sessions s WHERE s.run_id=r.id AND (s.state IN ('created','attached','detached')
              OR EXISTS(SELECT 1 FROM agent_requests q WHERE q.session_id=s.id AND q.state IN ('pending','decided','sent','uncertain'))))
            AND (e.time_ms<?1 OR e.seq<=COALESCE((SELECT seq FROM events WHERE kind='run.output' AND object_type='run'
              ORDER BY seq DESC LIMIT 1 OFFSET ?2),0)) ORDER BY e.seq LIMIT 512")?;
        stmt.query_map(params![cutoff, TRANSCRIPT_MAX_OUTPUT_ROWS], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    {
        let mut delete = tx.prepare("DELETE FROM events WHERE seq=?1")?;
        let mut mark = tx.prepare("UPDATE runs SET effective_json=json_set(effective_json,'$.transcript_pruned_through',?2)
            WHERE id=?1 AND COALESCE(json_extract(effective_json,'$.transcript_pruned_through'),0)<?2")?;
        for (seq, run) in &candidates {
            mark.execute(params![run, seq])?;
            delete.execute([seq])?;
        }
    }
    tx.commit()?;
    Ok(candidates.len())
}

pub fn stream(db: &Connection) -> rusqlite::Result<String> {
    db.query_row(
        "SELECT database_id FROM service_meta WHERE singleton=1",
        [],
        |r| r.get(0),
    )
}

pub fn watermark(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row("SELECT COALESCE(MAX(seq),0) FROM events", [], |r| r.get(0))
}

pub fn event(
    tx: &Transaction<'_>,
    kind: &str,
    object_type: &str,
    id: &str,
    revision: i64,
    project: &str,
    payload: &Value,
) -> Result<i64> {
    tx.execute("INSERT INTO events(time_ms,kind,object_type,object_id,object_revision,project_id,event_json) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![now(), kind, object_type, id, revision, project, payload.to_string()])?;
    Ok(tx.last_insert_rowid())
}

pub fn mutate(
    db: &mut Connection,
    namespace: &str,
    method: &str,
    payload: &Value,
    apply: impl FnOnce(&Transaction<'_>) -> Result<Value>,
) -> Result<Value> {
    let key = payload["idempotency_key"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("idempotency_key is required"))?;
    ensure!(
        (16..=128).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()),
        "invalid idempotency_key"
    );
    let mut canonical = payload.clone();
    canonical.as_object_mut().unwrap().remove("idempotency_key");
    let hash = digest(&serde_json::to_vec(&(method, canonical))?);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let saved: Option<(String, String)> = tx.query_row(
        "SELECT request_hash,result_json FROM command_dedup WHERE principal='local' AND client_namespace=?1 AND idempotency_key=?2",
        params![namespace, key], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
    if let Some((previous, result)) = saved {
        ensure!(previous == hash, "idempotency_conflict");
        return Ok(serde_json::from_str(&result)?);
    }
    let result = apply(&tx)?;
    tx.execute(
        "INSERT INTO command_dedup VALUES ('local',?1,?2,?3,?4,?5,?6)",
        params![
            namespace,
            key,
            hash,
            result.to_string(),
            now(),
            now() + 30 * 86400 * 1000
        ],
    )?;
    tx.commit()?;
    Ok(result)
}

pub fn events(db: &Connection, after: i64, limit: i64) -> Result<Value> {
    let mut statement = db.prepare("SELECT seq,time_ms,kind,object_type,object_id,object_revision,project_id,event_json FROM events WHERE seq>?1 ORDER BY seq LIMIT ?2")?;
    let mut rows = statement.query(params![after, limit + 1])?;
    let mut result = Vec::new();
    let mut cursor = after;
    while let Some(row) = rows.next()? {
        if result.len() == limit as usize {
            return Ok(json!({"events":result, "next_after_seq":cursor, "has_more":true}));
        }
        cursor = row.get::<_, i64>(0)?;
        result.push(
            json!({"seq":cursor,"time_ms":row.get::<_,i64>(1)?,"kind":row.get::<_,String>(2)?,
            "object_type":row.get::<_,String>(3)?,"object_id":row.get::<_,String>(4)?,
            "revision":row.get::<_,i64>(5)?,"project_id":row.get::<_,String>(6)?,
            "payload":serde_json::from_str::<Value>(&row.get::<_,String>(7)?)?}),
        );
    }
    Ok(json!({"events":result, "next_after_seq":cursor, "has_more":false}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_reopen_and_rollback() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("wmcterm-store-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(dir);
        let file = scratch.0.join("test.db");
        let mut db = open_at(&file, "first", 1)?;
        db.execute_batch("
            INSERT INTO repositories VALUES ('repo',x'01',x'02','unix_bytes','sha1',0);
            INSERT INTO projects VALUES ('project','repo','legacy',x'03','HEAD','paused','{}',3,0,0);
            INSERT INTO worktrees VALUES ('tree','project',x'04',x'04','refs/heads/fixture','base','managed','ready',2,0,0);
        ")?;
        let old_checksum = digest(SCHEMA.as_bytes());
        let database_id = stream(&db)?;
        let params = json!({"idempotency_key":"test-command-key"});
        assert!(
            mutate(&mut db, "test", "project.register", &params, |tx| {
                event(tx, "test", "test", "id", 1, "id", &json!({}))?;
                anyhow::bail!("injected transaction failure")
            })
            .is_err()
        );
        assert_eq!(watermark(&db)?, 0);
        let first = mutate(&mut db, "test", "project.register", &params, |tx| {
            let seq = event(tx, "test", "test", "id", 1, "id", &json!({}))?;
            Ok(json!({"event_seq":seq}))
        })?;
        drop(db);
        let p2 = open_at(&file, "p2", 3)?;
        p2.execute("INSERT INTO tasks(id,project_id,title,spec,requested_worktree_id,priority,state,desired_state,created_ms,updated_ms)
            VALUES ('task','project','existing P2 task','','tree',3,'draft','idle',0,0)", [])?;
        let p2_checksums = {
            let mut rows = p2.prepare(
                "SELECT checksum FROM schema_migrations WHERE version IN (2,3) ORDER BY version",
            )?;
            rows.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        drop(p2);
        let p3 = open_at(&file, "p3", 4)?;
        let p3_checksum: String = p3.query_row(
            "SELECT checksum FROM schema_migrations WHERE version=4",
            [],
            |row| row.get(0),
        )?;
        drop(p3);
        let mut db = open(&file, "second")?;
        assert_eq!(
            db.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=4",
                [],
                |row| row.get::<_, String>(0)
            )?,
            p3_checksum
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM workflow_execution_control",
                [],
                |row| row.get::<_, i64>(0)
            )?,
            0
        );
        let checksums = {
            let mut rows = db.prepare(
                "SELECT checksum FROM schema_migrations WHERE version IN (2,3) ORDER BY version",
            )?;
            rows.query_map([], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        assert_eq!(checksums, p2_checksums);
        assert_eq!(
            db.query_row("SELECT title FROM tasks WHERE id='task'", [], |r| r
                .get::<_, String>(0))?,
            "existing P2 task"
        );
        assert_eq!(stream(&db)?, database_id);
        assert_eq!(
            db.pragma_query_value::<i64, _>(None, "user_version", |r| r.get(0))?,
            10
        );
        assert_eq!(
            db.query_row(
                "SELECT checksum FROM schema_migrations WHERE version=1",
                [],
                |r| r.get::<_, String>(0)
            )?,
            old_checksum
        );
        assert_eq!(
            db.query_row(
                "SELECT p.state,w.revision FROM projects p JOIN worktrees w ON w.project_id=p.id",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            )?,
            ("paused".into(), 2)
        );
        assert!(
            !db.query_row("SELECT paused FROM scheduler_control", [], |r| r
                .get::<_, bool>(0))?
        );
        assert_eq!(
            mutate(&mut db, "test", "project.register", &params, |_| panic!(
                "replayed command"
            ))?,
            first
        );
        assert_eq!(watermark(&db)?, 1);

        let backup = scratch.0.join("backup.db");
        db.backup(rusqlite::MAIN_DB, &backup, rusqlite::backup::NO_PROGRESS)?;
        let snapshot = open(&backup, "backup-test")?;
        assert_eq!(stream(&snapshot)?, database_id);
        assert_eq!(watermark(&snapshot)?, 1);
        drop(snapshot);

        let pages: i64 = db.pragma_query_value(None, "page_count", |r| r.get(0))?;
        db.pragma_update(None, "max_page_count", pages)?;
        let full = mutate(
            &mut db,
            "test",
            "project.register",
            &json!({"idempotency_key":"test-disk-full-key"}),
            |tx| {
                event(
                    tx,
                    "test",
                    "test",
                    "id",
                    1,
                    "id",
                    &json!({"payload":"x".repeat(1024 * 1024)}),
                )?;
                Ok(json!({}))
            },
        )
        .unwrap_err();
        assert!(is_storage_error(&full));
        assert_eq!(
            full.downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code),
            Some(rusqlite::ErrorCode::DiskFull)
        );
        assert_eq!(watermark(&db)?, 1);
        db.pragma_update(None, "user_version", 100)?;
        drop(db);
        assert!(open(&file, "third").is_err());
        Ok(())
    }
}
