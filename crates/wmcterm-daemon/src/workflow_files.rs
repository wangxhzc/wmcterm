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
