//! Bounded file artifacts share the node settlement transaction.
use crate::store;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

pub(super) struct FileArtifact {
    pub id: String,
    pub media_type: String,
    pub hash: String,
    pub bytes: Vec<u8>,
}

pub(super) fn load(
    db: &Connection,
    execution: &str,
    node: &str,
    name: &str,
) -> Result<Option<FileArtifact>> {
    let row = db
        .query_row(
            "SELECT id,media_type,sha256,payload FROM workflow_file_artifacts
         WHERE execution_id=?1 AND node_id=?2 AND name=?3",
            params![execution, node, name],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((id, media_type, hash, bytes)) = row else {
        return Ok(None);
    };
    let item = FileArtifact {
        id,
        media_type,
        hash,
        bytes: bytes.context("file artifact payload expired")?,
    };
    ensure!(
        store::digest(&item.bytes) == item.hash,
        "file artifact integrity mismatch"
    );
    Ok(Some(item))
}

pub(super) fn prune(db: &Connection, now: i64) -> Result<()> {
    db.execute(
        "UPDATE workflow_file_artifacts AS f SET payload=NULL,expired_ms=?1
         WHERE f.id IN (
            SELECT a.id FROM workflow_file_artifacts a JOIN executions e ON e.id=a.execution_id
            JOIN nodes producer ON producer.id=a.node_id
            WHERE a.expired_ms IS NULL AND e.state IN ('succeeded','failed','cancelled')
            AND e.finished_ms<=?2 AND NOT EXISTS (
                SELECT 1 FROM node_edges edge JOIN nodes child ON child.id=edge.child_id
                JOIN json_each(child.config_json,'$.bindings') arg
                WHERE edge.execution_id=a.execution_id AND edge.parent_id=producer.id
                AND json_extract(arg.value,'$.ref')='nodes.'||producer.node_key||'.outputs.'||a.name
            ) ORDER BY a.created_ms LIMIT 32
         )",
        params![now, now - 30 * 86_400_000],
    )?;
    Ok(())
}

pub(super) fn for_consumer(
    tx: &Transaction<'_>,
    execution: &str,
    consumer: &str,
    snapshot: &str,
    value: &Value,
) -> Result<std::collections::BTreeMap<String, Vec<u8>>> {
    let mut inputs = std::collections::BTreeMap::new();
    if let Some(values) = value.as_object() {
        ensure!(values.len() <= 8, "too many file inputs");
        for (alias, value) in values {
            let producer = crate::service::uuid(value, "node_id")?;
            let name = crate::service::field(value, "name")?;
            let authorized: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM node_edges edge JOIN workflow_file_artifacts f
                 ON f.node_id=edge.parent_id AND f.execution_id=edge.execution_id
                 WHERE edge.execution_id=?1 AND edge.child_id=?2 AND edge.parent_id=?3
                 AND f.name=?4 AND f.snapshot_id=?5)",
                params![execution, consumer, producer, name, snapshot],
                |r| r.get(0),
            )?;
            ensure!(
                authorized,
                "file artifact is absent or outside the consumer scope"
            );
            let file = load(tx, execution, &producer, name)?.context("missing file artifact")?;
            ensure!(
                value["sha256"] == file.hash && value["artifact_id"] == file.id,
                "file artifact identity mismatch"
            );
            inputs.insert(alias.clone(), file.bytes);
        }
    }
    Ok(inputs)
}

pub(super) fn page(artifact: FileArtifact, request: &Value) -> Result<Value> {
    let offset = request["offset"].as_u64().unwrap_or_default();
    ensure!(
        offset <= artifact.bytes.len() as u64,
        "invalid file artifact offset"
    );
    let offset = offset as usize;
    let end = (offset + 8192).min(artifact.bytes.len());
    Ok(
        json!({"artifact_id":artifact.id,"media_type":artifact.media_type,"sha256":artifact.hash,
        "bytes":artifact.bytes.len(),"offset":offset,"next_offset":(end<artifact.bytes.len()).then_some(end),
        "content":&artifact.bytes[offset..end]}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_file_identity_capacity_and_reference_retention() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON;
             CREATE TABLE projects(id TEXT PRIMARY KEY);
             CREATE TABLE executions(id TEXT PRIMARY KEY,state TEXT,finished_ms INTEGER);
             CREATE TABLE nodes(id TEXT PRIMARY KEY,execution_id TEXT,node_key TEXT,config_json TEXT);
             CREATE TABLE diff_snapshots(id TEXT PRIMARY KEY,execution_id TEXT);
             CREATE TABLE operation_intents(id TEXT PRIMARY KEY,resource_id TEXT,resource_type TEXT,kind TEXT,state TEXT,input_json TEXT);
             CREATE TABLE node_edges(execution_id TEXT,parent_id TEXT,child_id TEXT);
             INSERT INTO executions VALUES ('e','succeeded',1),('other','succeeded',1);
             INSERT INTO nodes VALUES ('n','e','producer','{}'),
                ('child','e','consumer','{\"bindings\":{\"report\":{\"ref\":\"nodes.producer.outputs.keep\"}}}');
             INSERT INTO diff_snapshots VALUES ('s','e'),('other-s','other');
             INSERT INTO operation_intents VALUES ('op','n','node','workflow.check','done','{\"snapshot_id\":\"s\"}');
             INSERT INTO node_edges VALUES ('e','n','child');",
        )?;
        db.execute_batch(include_str!("0010.sql"))?;
        let insert = "INSERT INTO workflow_file_artifacts
            (id,execution_id,node_id,snapshot_id,operation_id,name,media_type,payload,bytes,sha256,created_ms)
            VALUES (?1,'e','n',?2,'op',?1,'text/plain',?3,length(?3),?4,1)";
        let hash = store::digest(b"evidence");
        db.execute(insert, params!["keep", "s", b"evidence", hash])?;
        db.execute(insert, params!["expire", "s", b"evidence", hash])?;
        assert!(
            db.execute(insert, params!["wrong", "other-s", b"evidence", hash])
                .is_err()
        );
        assert!(
            db.execute(insert, params!["big", "s", vec![0_u8; 262_145], hash])
                .is_err()
        );
        prune(&db, 31 * 86_400_000)?;
        assert_eq!(
            load(&db, "e", "n", "keep")?
                .context("referenced artifact")?
                .bytes,
            b"evidence"
        );
        assert!(load(&db, "e", "n", "expire").is_err());
        assert!(load(&db, "other", "n", "keep")?.is_none());
        // A failure below the immutable schema boundary still fails digest verification.
        db.execute_batch("DROP TRIGGER workflow_file_artifact_immutable")?;
        db.execute(
            "UPDATE workflow_file_artifacts SET payload=?1 WHERE id='keep'",
            [&b"xxxxxxxx"[..]],
        )?;
        assert!(load(&db, "e", "n", "keep").is_err());

        db.execute_batch(
            "WITH RECURSIVE entries(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM entries WHERE id<255)
             INSERT INTO workflow_file_artifacts
                 (id,execution_id,node_id,snapshot_id,operation_id,name,media_type,payload,bytes,sha256,created_ms)
             SELECT 'filled-'||id,'e','n','s','op','filled-'||id,'application/octet-stream',
                    zeroblob(262144),262144,printf('%064d',0),1 FROM entries;",
        )?;
        let failure = db
            .execute(insert, params!["volume", "s", vec![0_u8; 262_144], hash])
            .expect_err("global storage capacity");
        assert!(failure.to_string().contains("storage capacity exceeded"));
        Ok(())
    }
}
