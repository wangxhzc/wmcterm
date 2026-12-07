use super::{claim, finish};
use crate::runner::Outcome;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde_json::json;
use std::{
    io::{empty, sink},
    time::Duration,
};
use wmcterm_orchestration::provider::{
    AgentProvider, Approval, Event, FakeProvider, LaunchPlan, Operation, ProviderIo, Sandbox,
    TurnStatus,
};

#[test]
fn paused_dependencies_priority_and_stale_callbacks_are_transactional() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute_batch(include_str!("0001.sql"))?;
    db.execute_batch(include_str!("0002.sql"))?;
    db.execute(
        "INSERT INTO service_meta VALUES (1,'fixture-db','epoch',0)",
        [],
    )?;
    db.execute_batch("
        INSERT INTO repositories VALUES ('repo',x'01',x'02','unix_bytes','sha1',0);
        INSERT INTO projects VALUES ('project','repo','Fixture',x'03','HEAD','enabled','{}',1,0,0);
        INSERT INTO agent_definitions VALUES ('agent','project','fixture','Fixture',NULL);
        INSERT INTO agent_revisions VALUES ('agent-v1','agent',1,1,'digest',NULL,'{\"definition\":{\"provider\":\"fake\"}}',0,0,NULL);
        INSERT INTO workflows VALUES ('flow','project','single','Single',NULL);
        INSERT INTO workflow_revisions VALUES ('flow-v1','flow',1,1,'digest',NULL,'','{}',0,0,NULL);
    ")?;
    db.execute("UPDATE agent_revisions SET definition_json=?1", [json!({"definition":{
        "provider":"fake","role":"worker","model":"default","instructions":"","sandbox":"read_only",
        "approval":"deny","max_turns":1,"wall_seconds":60,"approval_seconds":30
    }}).to_string()])?;
    for (id, priority) in [("first", 1), ("second", 3), ("third", 4), ("fourth", 5)] {
        db.execute("INSERT INTO worktrees VALUES (?1,'project',CAST(?1 AS BLOB),CAST(?1 AS BLOB),?1,'base','managed','ready',1,0,0)",[id])?;
        db.execute("INSERT INTO tasks (id,project_id,title,spec,priority,state,desired_state,created_ms,updated_ms)
            VALUES (?1,'project',?1,'fixture',?2,'queued','run',0,0)",params![id,priority])?;
        db.execute("INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,primary_worktree_id,base_oid,frozen_json,
            state,desired_state,not_before_ms,created_ms)
            VALUES (?1,?1,'flow-v1',1,?1,'base',json_object('spec','fixture'),'queued','run',0,0)",[id])?;
        db.execute("INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
            VALUES (?1,?1,'agent',?1,'agent-v1','agent','ready','{}',0)",[id])?;
    }
    db.execute(
        "INSERT INTO task_dependencies VALUES ('fourth','second')",
        [],
    )?;
    db.execute("UPDATE scheduler_control SET paused=1", [])?;
    assert!(claim(&mut db, "epoch", 10, "", "fake")?.is_none());
    db.execute("UPDATE scheduler_control SET paused=0", [])?;
    db.execute("UPDATE projects SET state='paused'", [])?;
    assert!(claim(&mut db, "epoch", 10, "", "fake")?.is_none());
    db.execute("UPDATE projects SET state='enabled'", [])?;
    let a = claim(&mut db, "epoch", 10, "", "fake")?.unwrap();
    assert_eq!(a.task, "third");
    let b = claim(&mut db, "epoch", 10, &a.project, "fake")?.unwrap();
    assert_eq!(b.task, "second");
    assert!(claim(&mut db, "epoch", 10, "", "fake")?.is_none());
    assert!(finish(&mut db, &b, b.generation + 1, Outcome::Completed, 12).is_err());

    let command = Operation::TurnStart {
        thread: "fixture".into(),
        text: "fixture".into(),
    };
    let provider = FakeProvider::scripted(vec![(
        command.clone(),
        vec![Event::TurnEnded {
            thread: "fixture".into(),
            turn: "fixture-turn".into(),
            status: TurnStatus::Completed,
        }],
    )]);
    let mut connection = provider.connect(
        ProviderIo {
            reader: Box::new(empty()),
            writer: Box::new(sink()),
        },
        LaunchPlan {
            expected_permission_profile: None,
            allow_worktree_read_approval: false,
            version: "fixture-v1".into(),
            cwd: "/fixture".into(),
            model: None,
            sandbox: Sandbox::ReadOnly,
            approval: Approval::Deny,
        },
    )?;
    connection.send(command)?;
    let Some(Event::TurnEnded { status, .. }) = connection.receive(Duration::ZERO)? else {
        anyhow::bail!("fixture did not finish");
    };
    assert_eq!(status, TurnStatus::Completed);
    finish(&mut db, &b, b.generation, Outcome::Completed, 13)?;
    assert!(finish(&mut db, &b, b.generation, Outcome::Completed, 14).is_err());
    let unlocked = claim(&mut db, "epoch", 14, &b.project, "fake")?.unwrap();
    assert_eq!(unlocked.task, "fourth");
    db.execute("INSERT INTO sessions (id,run_id,provider_key,provider_profile,state,capability_json,created_ms,updated_ms)
        VALUES ('fixture-session',?1,'fake','fixture','attached','{}',0,0)",[&a.run])?;
    db.execute(
        "INSERT INTO turns (id,session_id,state,created_ms)
        VALUES ('fixture-turn','fixture-session','running',0)",
        [],
    )?;
    db.execute("INSERT INTO agent_requests (id,session_id,turn_id,connection_epoch,wire_id_type,wire_id,method,state,summary_json,deadline_ms,updated_ms)
        VALUES ('pending','fixture-session','fixture-turn','epoch','n','8','fixture','pending','{}',10,0),
          ('sent','fixture-session','fixture-turn','epoch','s','8','fixture','sent','{}',10,0)",[])?;
    crate::recovery::quarantine_previous_epoch(&mut db, "next-epoch")?;
    let (state,lease):(String,bool)=db.query_row("SELECT state,EXISTS(SELECT 1 FROM worktree_claims WHERE run_id=runs.id) FROM runs WHERE id=?1",[&a.run],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!(state, "uncertain");
    assert!(lease);
    let request_state = |id| {
        db.query_row("SELECT state FROM agent_requests WHERE id=?1", [id], |r| {
            r.get::<_, String>(0)
        })
    };
    assert_eq!(request_state("pending")?, "expired");
    assert_eq!(request_state("sent")?, "uncertain");
    assert_eq!(
        db.query_row("SELECT state FROM turns WHERE id='fixture-turn'", [], |r| r
            .get::<_, String>(0))?,
        "uncertain"
    );
    assert!(finish(&mut db, &a, a.generation, Outcome::Completed, 15).is_err());
    Ok(())
}
