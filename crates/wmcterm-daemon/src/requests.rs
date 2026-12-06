//! Durable connection-scoped operator requests.

use crate::{
    service::{revision, uuid},
    store::{self, now},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;
use wmcterm_orchestration::provider::{RequestDecision, WireId};

fn wire(id: &WireId) -> (&'static str, String) {
    match id {
        WireId::Number(number) => ("n", number.to_string()),
        WireId::Text(text) => ("s", text.clone()),
    }
}

pub(super) fn open(
    tx: &Transaction<'_>,
    scope: (&str, &str, &str),
    id: &WireId,
    method: &str,
    (p, allow_once): (&Value, bool),
    seconds: u32,
) -> Result<()> {
    let (session, turn, epoch) = scope;
    let (kind, wire_id) = wire(id);
    let summary = if method == "item/tool/requestUserInput" {
        json!({"questions":p["questions"]})
    } else if allow_once {
        json!({"choices":["allow_once","decline"],"scope":"workspace_read","duration":"turn"})
    } else {
        json!({"reason":"permission_expansion_unavailable","choices":["decline"]})
    };
    tx.execute(
        "INSERT INTO agent_requests (id,session_id,turn_id,connection_epoch,wire_id_type,
        wire_id,method,state,summary_json,deadline_ms,updated_ms)
        VALUES (?1,?2,?3,?4,?5,?6,?7,'pending',?8,?9,?10)",
        params![
            Uuid::new_v4().to_string(),
            session,
            turn,
            epoch,
            kind,
            wire_id,
            method,
            summary.to_string(),
            now() + i64::from(seconds) * 1000,
            now()
        ],
    )?;
    Ok(())
}

pub(super) fn resolved(
    tx: &Transaction<'_>,
    session: &str,
    epoch: &str,
    id: &WireId,
) -> Result<()> {
    let (kind, id) = wire(id);
    tx.execute("UPDATE agent_requests SET state='resolved',revision=revision+1,updated_ms=?1
        WHERE session_id=?2 AND connection_epoch=?3 AND wire_id_type=?4 AND wire_id=?5 AND state='sent'",
        params![now(), session, epoch, kind,id])?;
    Ok(())
}

pub(super) fn pending_send(
    tx: &Transaction<'_>,
    session: &str,
    turn: &str,
    epoch: &str,
) -> Result<Vec<(WireId, RequestDecision)>> {
    let timestamp = now();
    let mut stmt = tx.prepare(
        "SELECT id,wire_id_type,wire_id,decision_json,
        deadline_ms<=?4 FROM agent_requests
        WHERE session_id=?1 AND turn_id=?2 AND connection_epoch=?3
        AND (state='decided' OR (state='pending' AND deadline_ms<=?4))
        ORDER BY updated_ms,id LIMIT 32",
    )?;
    let mut rows = stmt.query(params![session, turn, epoch, timestamp])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let value: String = row.get(2)?;
        let decision: Option<String> = row.get(3)?;
        let expired: bool = row.get(4)?;
        let key = if kind == "n" {
            WireId::Number(value.parse()?)
        } else {
            WireId::Text(value)
        };
        let reply = decision
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()?;
        let (response, recorded) = if expired {
            (RequestDecision::Decline, "timed_out")
        } else if let Some(answers) = reply.as_ref().and_then(|p| p.get("answers")) {
            (
                RequestDecision::Answers(serde_json::from_value(answers.clone())?),
                "answers",
            )
        } else if reply.as_ref().is_some_and(|p| p["kind"] == "allow_once") {
            (RequestDecision::AllowOnce, "allow_once")
        } else {
            (RequestDecision::Decline, "decline")
        };
        // Commit send intent before touching the pipe. After a crash, an unconfirmed send is ambiguous.
        tx.execute("UPDATE agent_requests SET state='sent',decision_json=?1,revision=revision+1,updated_ms=?2
            WHERE id=?3", params![json!({"kind":recorded}).to_string(),timestamp,id])?;
        out.push((key, response));
    }
    Ok(out)
}

pub(super) fn close(tx: &Transaction<'_>, run: &str) -> Result<()> {
    tx.execute("UPDATE agent_requests SET state=CASE WHEN state='pending' THEN 'expired' ELSE 'uncertain' END,
        decision_json=CASE WHEN state='decided' THEN NULL ELSE decision_json END,
        revision=revision+1,updated_ms=?1 WHERE state IN ('pending','decided','sent')
        AND session_id IN (SELECT id FROM sessions WHERE run_id=?2)", params![now(),run])?;
    Ok(())
}

pub(super) fn list(db: &Connection, p: &Value) -> Result<Value> {
    let run = uuid(p, "run_id")?;
    let after = p["page_token"].as_str().unwrap_or_default();
    let limit = p["limit"].as_i64().unwrap_or(25).clamp(1, 50);
    let mut stmt = db.prepare("SELECT json_object('id',q.id,'session_id',q.session_id,'turn_id',q.turn_id,
        'method',q.method,'state',q.state,'revision',q.revision,'summary',json(q.summary_json),'deadline_ms',q.deadline_ms)
        FROM agent_requests q JOIN sessions s ON s.id=q.session_id
        WHERE s.run_id=?1 AND q.id>?2 ORDER BY q.id LIMIT ?3")?;
    let mut items = stmt
        .query_map(params![run, after, limit + 1], |r| r.get::<_, String>(0))?
        .map(|r| Ok(serde_json::from_str::<Value>(&r?)?))
        .collect::<Result<Vec<_>>>()?;
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let next = if more {
        items.last().map(|last| last["id"].clone())
    } else {
        None
    };
    Ok(json!({"items":items,"next_page_token":next}))
}

pub(super) fn decide(
    db: &mut Connection,
    namespace: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    store::mutate(db, namespace, method, p, |tx| {
        let id = uuid(p, "request_id")?;
        let (rev,kind,state,deadline,summary,active):(i64,String,String,i64,String,bool)=tx.query_row(
            "SELECT q.revision,q.method,q.state,q.deadline_ms,q.summary_json,
              s.state='attached' AND s.connection_epoch=q.connection_epoch AND r.daemon_epoch=m.daemon_epoch AND
              r.state IN ('running','waiting_input') AND t.state='running'
              FROM agent_requests q JOIN sessions s ON s.id=q.session_id JOIN runs r ON r.id=s.run_id
              JOIN turns t ON t.id=q.turn_id JOIN service_meta m ON m.singleton=1 WHERE q.id=?1", [&id],
              |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
        revision(p, rev)?;
        ensure!(
            active && state == "pending" && deadline > now(),
            "invalid_state: request is no longer attached and pending"
        );
        let decision = if method == "request.cancel" || p["decision"] == "decline" {
            json!({"kind":"decline"})
        } else if p["decision"] == "allow_once" && kind == "item/permissions/requestApproval" {
            let summary: Value = serde_json::from_str(&summary)?;
            ensure!(
                summary["scope"] == "workspace_read",
                "invalid_state: permission expansion is unavailable"
            );
            json!({"kind":"allow_once"})
        } else {
            ensure!(
                p["decision"] == "answers" && kind == "item/tool/requestUserInput",
                "invalid_state: permission expansion is unavailable"
            );
            let answers: BTreeMap<String, String> = serde_json::from_value(p["answers"].clone())?;
            let summary: Value = serde_json::from_str(&summary)?;
            let questions = summary["questions"]
                .as_array()
                .context("missing input questions")?;
            ensure!(
                answers.len() <= 16
                    && answers.iter().all(|(id, value)| value.len() <= 1024
                        && questions.iter().any(|q| q["id"] == *id)),
                "invalid structured answers"
            );
            json!({"kind":"answers","answers":answers})
        };
        tx.execute("UPDATE agent_requests SET state='decided',decision_json=?1,revision=revision+1,updated_ms=?2 WHERE id=?3",
            params![decision.to_string(),now(),id])?;
        Ok(json!({"id":id,"state":"decided","revision":rev+1}))
    })
}
