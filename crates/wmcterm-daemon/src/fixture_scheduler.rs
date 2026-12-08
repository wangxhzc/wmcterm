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
    let mut db = seed_scheduler_across_projects(1)?;
    for (id, priority) in [("first", 1), ("second", 3), ("third", 4), ("fourth", 5)] {
        enqueue_fixture(&db, id, "project", "agent-v1", priority)?;
    }
    check_dependencies_and_recovery(&mut db)
}

fn seed_scheduler_across_projects(projects: usize) -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    db.execute_batch(include_str!("0001.sql"))?;
    db.execute_batch(include_str!("0002.sql"))?;
    db.execute_batch(include_str!("0004.sql"))?;
    db.execute_batch(include_str!("0005.sql"))?;
    db.execute_batch(include_str!("0007.sql"))?;
    db.execute_batch(include_str!("0008.sql"))?;
    db.execute_batch(include_str!("0009.sql"))?;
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
    for number in 1..projects {
        let project = format!("project-{number}");
        let repo = format!("repo-{number}");
        let agent = format!("agent-{number}");
        let revision = format!("agent-v1-{number}");
        db.execute("INSERT INTO repositories VALUES (?1,CAST(?1 AS BLOB),CAST(?1 AS BLOB),'unix_bytes','sha1',0)",[&repo])?;
        db.execute("INSERT INTO projects SELECT ?1,?2,name,CAST(?1 AS BLOB),base_ref,state,policy_json,revision,created_ms,updated_ms FROM projects WHERE id='project'",params![project,repo])?;
        db.execute(
            "INSERT INTO agent_definitions VALUES (?1,?2,'fixture','Fixture',NULL)",
            params![agent, project],
        )?;
        db.execute("INSERT INTO agent_revisions SELECT ?1,?2,version,schema_version,digest,source_commit,definition_json,created_ms,published_ms,revoked_ms FROM agent_revisions WHERE id='agent-v1'",params![revision,agent])?;
    }
    Ok(db)
}

fn enqueue_fixture(
    db: &Connection,
    id: &str,
    project: &str,
    agent: &str,
    priority: i32,
) -> Result<()> {
    db.execute("INSERT INTO worktrees VALUES (?1,?2,CAST(?1 AS BLOB),CAST(?1 AS BLOB),?1,'base','managed','ready',1,0,0)",params![id,project])?;
    db.execute("INSERT INTO tasks (id,project_id,title,spec,priority,state,desired_state,created_ms,updated_ms)
            VALUES (?1,?3,?1,'fixture',?2,'queued','run',0,0)",params![id,priority,project])?;
    db.execute("INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,primary_worktree_id,base_oid,frozen_json,
            state,desired_state,not_before_ms,created_ms)
            VALUES (?1,?1,'flow-v1',1,?1,'base',json_object('spec','fixture'),'queued','run',0,0)",[id])?;
    db.execute("INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
            VALUES (?1,?1,'agent',?1,?2,'agent','ready','{}',0)",params![id,agent])?;
    Ok(())
}

#[test]
fn dag_claims_distinct_writers_and_keeps_settled_nodes_on_restart() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "dag", "project", "agent-v1", 3)?;
    db.execute_batch(
        r#"UPDATE executions SET frozen_json=json_set(frozen_json,'$.workflow_failure','block',
            '$.workflow_inputs',json('{}'),'$.max_parallel',2,'$.verified_outputs',json('true'));
         UPDATE nodes SET config_json=json_object('outputs',json('{"status":{"type":"string","source":"result.status"}}'));
         INSERT INTO worktrees SELECT 'branch',project_id,x'0405',x'0405','branch',base_oid,
            origin,state,revision,created_ms,updated_ms FROM worktrees WHERE id='dag';
         INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
            VALUES ('writer','dag','branch','branch','agent-v1','agent','ready','{"workspace":"branch_write","outputs":{}}',0);
         INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
            VALUES ('other','dag','other','branch','agent-v1','agent','ready','{"workspace":"branch_write","outputs":{}}',0);"#
    )?;
    let first = claim(&mut db, "epoch", 1, "", "fake")?.expect("first writer");
    let second = claim(&mut db, "epoch", 2, "", "fake")?.expect("second writer");
    assert_ne!(first.worktree, second.worktree);
    assert_eq!(first.execution, second.execution);
    assert!(claim(&mut db, "epoch", 3, "", "fake")?.is_none());
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM worktree_claims", [], |row| row
            .get::<_, u32>(0))?,
        2
    );

    let (finished, interrupted) = if first.node == "dag" {
        (first, second)
    } else {
        (second, first)
    };
    finish(
        &mut db,
        &finished,
        finished.generation,
        Outcome::Completed,
        4,
    )?;
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM workflow_artifact_payloads",
            [],
            |row| row.get::<_, u32>(0)
        )?,
        1
    );
    assert!(
        finish(
            &mut db,
            &finished,
            finished.generation,
            Outcome::Completed,
            5
        )
        .is_err()
    );
    finish(
        &mut db,
        &interrupted,
        interrupted.generation,
        Outcome::Uncertain("fixture"),
        6,
    )?;
    db.execute("UPDATE service_meta SET daemon_epoch='restart'", [])?;
    crate::workflow_runtime::sweep(&mut db, 7)?;
    assert!(claim(&mut db, "restart", 8, "", "fake")?.is_none());
    assert_eq!(
        db.query_row("SELECT state FROM nodes WHERE id='dag'", [], |row| row
            .get::<_, String>(
            0
        ))?,
        "succeeded"
    );
    assert_eq!(
        db.query_row(
            "SELECT run_id FROM worktree_claims WHERE worktree_id='branch'",
            [],
            |row| row.get::<_, String>(0)
        )?,
        interrupted.run
    );
    Ok(())
}

#[test]
fn account_slot_is_claimed_atomically_and_retained_until_scope_is_proven() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "first", "project", "agent-v1", 5)?;
    enqueue_fixture(&db, "other", "project", "agent-v1", 1)?;
    let first =
        super::claim_for_provider(&mut db, "epoch", 1, "", "fake", true)?.expect("account slot");
    assert_eq!(
        crate::recovery::production_account_wait(&db)?,
        Some("provider_account_busy")
    );
    assert!(super::claim_for_provider(&mut db, "epoch", 2, "", "fake", true)?.is_none());
    db.execute(r#"INSERT INTO operation_intents(id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,created_ms,updated_ms)
        VALUES ('start','runner.launch','run',?1,'epoch',?2,'dispatching','{"effect_boundary":"production_online"}',0,0)"#,
        params![first.run,first.generation])?;
    crate::recovery::quarantine_previous_epoch(&mut db, "new")?;
    assert_eq!(
        crate::recovery::production_account_wait(&db)?,
        Some("provider_account_scope_unverified")
    );
    assert!(super::claim_for_provider(&mut db, "new", 3, "", "fake", true)?.is_none());
    db.execute(
        "UPDATE runs SET process_json=json_object('restart_scope_empty',1) WHERE id=?1",
        [first.run],
    )?;
    let other = super::claim_for_provider(&mut db, "new", 4, "", "fake", true)?
        .expect("proved empty scope");
    assert_eq!(other.node, "other");
    Ok(())
}

#[test]
fn workflow_resource_budget_serializes_each_limited_dimension() -> Result<()> {
    for (cpu, memory, pids) in [(500, 1024, 256), (1000, 512, 256), (1000, 1024, 128)] {
        let mut db = seed_scheduler_across_projects(1)?;
        enqueue_fixture(&db, "graph", "project", "agent-v1", 3)?;
        db.execute(
            "UPDATE executions SET frozen_json=json_set(frozen_json,'$.workflow_failure','stop_dependents',
             '$.workflow_inputs',json('{}'),'$.max_parallel',2,'$.resources',json_object(
             'cpu_millicores',?1,'memory_mib',?2,'pids',?3))",params![cpu,memory,pids],
        )?;
        db.execute_batch(r#"
            UPDATE nodes SET config_json='{"outputs":{}}';
            INSERT INTO worktrees SELECT 'branch',project_id,x'0405',x'0405','branch',base_oid,
              origin,state,revision,created_ms,updated_ms FROM worktrees WHERE id='graph';
            INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
              VALUES ('sibling','graph','branch','branch','agent-v1','agent','ready','{"workspace":"branch_write","outputs":{}}',0);
        "#)?;
        let first = claim(&mut db, "epoch", 1, "", "fake")?.expect("first reservation");
        assert!(claim(&mut db, "epoch", 2, "", "fake")?.is_none());
        finish(&mut db, &first, first.generation, Outcome::Completed, 3)?;
        let second = claim(&mut db, "epoch", 4, "", "fake")?.expect("completion freed capacity");
        assert_ne!(first.worktree, second.worktree);
        finish(
            &mut db,
            &second,
            second.generation,
            Outcome::Uncertain("fixture"),
            5,
        )?;
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM worktree_claims", [], |r| r
                .get::<_, u32>(0))?,
            1
        );
    }
    Ok(())
}

#[test]
fn cancel_remaining_preserves_active_sibling_lease_until_shutdown() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "graph", "project", "agent-v1", 3)?;
    db.execute_batch(r#"
        UPDATE executions SET frozen_json=json_set(frozen_json,'$.workflow_failure','cancel_remaining',
            '$.workflow_inputs',json('{}'),'$.max_parallel',2);
        UPDATE nodes SET config_json='{"outputs":{}}';
        INSERT INTO worktrees SELECT 'branch',project_id,x'1011',x'1011','branch',base_oid,
            origin,state,revision,created_ms,updated_ms FROM worktrees WHERE id='graph';
        INSERT INTO nodes(id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
            VALUES ('writer','graph','branch','branch','agent-v1','agent','ready','{"workspace":"branch_write","outputs":{}}',0);
    "#)?;
    let first = claim(&mut db, "epoch", 1, "", "fake")?.expect("first run");
    let sibling = claim(&mut db, "epoch", 2, "", "fake")?.expect("parallel sibling");
    finish(
        &mut db,
        &first,
        first.generation,
        Outcome::Failed("fixture"),
        3,
    )?;
    assert_eq!(
        db.query_row(
            "SELECT state FROM nodes WHERE id=?1",
            [&sibling.node],
            |row| row.get::<_, String>(0)
        )?,
        "cancelling"
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM worktree_claims WHERE run_id=?1",
            [&sibling.run],
            |row| row.get::<_, i64>(0)
        )?,
        1
    );
    finish(&mut db, &sibling, sibling.generation, Outcome::Cancelled, 4)?;
    assert_eq!(
        db.query_row("SELECT state FROM executions WHERE id='graph'", [], |row| {
            row.get::<_, String>(0)
        })?,
        "failed"
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM worktree_claims", [], |row| row
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn workflow_budget_stops_future_claims_without_counting_cumulative_turns_twice() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "graph", "project", "agent-v1", 3)?;
    db.execute_batch(r#"
        UPDATE executions SET frozen_json=json_set(frozen_json,'$.workflow_failure','stop_dependents',
            '$.workflow_inputs',json('{}'),'$.max_parallel',1,'$.soft_token_budget',100);
        UPDATE nodes SET config_json='{"outputs":{}}';
        INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
          VALUES ('next','graph','next','graph','agent-v1','agent','ready','{"outputs":{}}',0);
    "#)?;
    let first = claim(&mut db, "epoch", 1, "", "fake")?.expect("first run");
    db.execute("INSERT INTO sessions(id,run_id,provider_key,provider_profile,state,capability_json,created_ms,updated_ms)
        VALUES ('session',?1,'fake','fixture','attached','{}',0,0)", [&first.run])?;
    db.execute_batch("
        INSERT INTO turns(id,session_id,state,created_ms) VALUES ('first','session','completed',0),('second','session','completed',1);
        INSERT INTO turn_usage(turn_id,total_tokens,quality,updated_ms) VALUES ('first',70,'reported',1),('second',85,'reported',2);
    ")?;
    finish(&mut db, &first, first.generation, Outcome::Completed, 4)?;
    let state = db.query_row("SELECT state FROM nodes WHERE id='next'", [], |row| {
        row.get::<_, String>(0)
    })?;
    assert_eq!(state, "ready");
    db.execute(
        "UPDATE turn_usage SET total_tokens=100 WHERE turn_id='second'",
        [],
    )?;
    assert!(claim(&mut db, "epoch", 5, "", "fake")?.is_none());
    crate::workflow_runtime::sweep(&mut db, 6)?;
    let (state, reason): (String, String) = db.query_row(
        "SELECT state,json_extract(result_json,'$.reason_code')
         FROM nodes WHERE id='next'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    assert_eq!(state, "failed");
    assert_eq!(reason, "execution_soft_token_budget_exhausted");
    assert_eq!(
        db.query_row("SELECT state FROM runs WHERE id=?1", [first.run], |row| row
            .get::<_, String>(0))?,
        "completed"
    );
    Ok(())
}

#[test]
fn tampered_projection_blocks_claim_after_successor_was_ready() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "graph", "project", "agent-v1", 3)?;
    db.execute_batch(r#"
        UPDATE executions SET frozen_json=json_set(frozen_json,'$.workflow_failure','stop_dependents',
            '$.workflow_inputs',json('{}'),'$.verified_outputs',json('true'));
        UPDATE nodes SET config_json='{"outputs":{"status":{"type":"string","source":"result.status"}}}';
        INSERT INTO nodes (id,execution_id,node_key,worktree_id,agent_revision_id,kind,state,config_json,ready_at_ms)
          VALUES ('next','graph','next','graph','agent-v1','agent','pending',
          '{"workflow_v1":true,"outputs":{},"allow_skipped":[],"bindings":{"status":{"ref":"nodes.agent.outputs.status"}},"prompt_template":"From {{ node_inputs.status }}"}',0);
        INSERT INTO node_edges VALUES ('graph','graph','next');
    "#)?;
    let first = claim(&mut db, "epoch", 1, "", "fake")?.expect("first run");
    finish(&mut db, &first, first.generation, Outcome::Completed, 2)?;
    assert_eq!(
        db.query_row("SELECT state FROM nodes WHERE id='next'", [], |row| row
            .get::<_, String>(
            0
        ))?,
        "ready"
    );
    // Corrupt the isolated in-memory fixture behind the normal mutation boundary.
    db.execute("UPDATE workflow_artifact_payloads SET payload=x'2274616d706572656422' WHERE node_id='graph'", [])?;
    assert!(claim(&mut db, "epoch", 3, "", "fake")?.is_none());
    assert_eq!(
        db.query_row(
            "SELECT json_extract(result_json,'$.reason_code') FROM nodes WHERE id='next'",
            [],
            |row| row.get::<_, String>(0)
        )?,
        "workflow_input_integrity_failed"
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM runs WHERE node_id='next'",
            [],
            |row| row.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn recovery_quarantines_one_hundred_open_run_intents() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    for number in 0..101 {
        let id = format!("old-{number:03}");
        enqueue_fixture(&db, &id, "project", "agent-v1", 3)?;
        if number == 100 {
            db.execute("INSERT INTO runs(id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms)
                VALUES (?1,?1,?1,1,1,'epoch','completed','{}',0,1000)", [&id])?;
            db.execute("UPDATE nodes SET state='succeeded' WHERE id=?1", [&id])?;
            db.execute("UPDATE executions SET state='succeeded' WHERE id=?1", [&id])?;
            db.execute("UPDATE tasks SET state='succeeded' WHERE id=?1", [&id])?;
        } else {
            db.execute("UPDATE tasks SET state='running' WHERE id=?1", [&id])?;
            db.execute("UPDATE executions SET state='running' WHERE id=?1", [&id])?;
            db.execute("UPDATE nodes SET state='running' WHERE id=?1", [&id])?;
            db.execute("INSERT INTO runs(id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms)
                VALUES (?1,?1,?1,1,1,'epoch','running','{}',0,1000)", [&id])?;
            db.execute(
                "INSERT INTO worktree_claims (worktree_id,claim_id,run_id,owner_kind,epoch,acquired_ms) VALUES (?1,?1,?1,'run','epoch',0)",
                [&id],
            )?;
            db.execute("INSERT INTO operation_intents VALUES (?1,'run.launch','run',?1,'epoch',1,'dispatching','{}',NULL,0,0)", [&id])?;
        }
    }
    db.execute("UPDATE service_meta SET daemon_epoch='restart'", [])?;
    crate::recovery::quarantine_previous_epoch(&mut db, "restart")?;
    crate::recovery::quarantine_previous_epoch(&mut db, "restart")?;
    for (sql, expected) in [
        ("SELECT COUNT(*) FROM runs WHERE state='uncertain'", 100),
        (
            "SELECT COUNT(*) FROM operation_intents WHERE state='uncertain'",
            100,
        ),
        ("SELECT COUNT(*) FROM worktree_claims", 100),
        (
            "SELECT COUNT(*) FROM events WHERE kind='run.quarantined'",
            100,
        ),
        ("SELECT COUNT(*) FROM nodes WHERE state='succeeded'", 1),
        (
            "SELECT COUNT(*) FROM runs WHERE state IN ('claimed','running')",
            0,
        ),
    ] {
        assert_eq!(
            db.query_row(sql, [], |row| row.get::<_, i64>(0))?,
            expected,
            "{sql}"
        );
    }
    assert!(claim(&mut db, "restart", 1, "", "fake")?.is_none());
    Ok(())
}

fn check_dependencies_and_recovery(db: &mut Connection) -> Result<()> {
    db.execute(
        "INSERT INTO task_dependencies VALUES ('fourth','second')",
        [],
    )?;
    db.execute("UPDATE scheduler_control SET paused=1", [])?;
    assert!(claim(db, "epoch", 10, "", "fake")?.is_none());
    db.execute("UPDATE scheduler_control SET paused=0", [])?;
    db.execute("UPDATE projects SET state='paused'", [])?;
    assert!(claim(db, "epoch", 10, "", "fake")?.is_none());
    db.execute("UPDATE projects SET state='enabled'", [])?;
    let a = claim(db, "epoch", 10, "", "fake")?.unwrap();
    assert_eq!(a.task, "third");
    let b = claim(db, "epoch", 10, &a.project, "fake")?.unwrap();
    assert_eq!(b.task, "second");
    assert!(claim(db, "epoch", 10, "", "fake")?.is_none());
    assert!(finish(db, &b, b.generation + 1, Outcome::Completed, 12).is_err());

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
    finish(db, &b, b.generation, Outcome::Completed, 13)?;
    assert!(finish(db, &b, b.generation, Outcome::Completed, 14).is_err());
    let unlocked = claim(db, "epoch", 14, &b.project, "fake")?.unwrap();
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
    crate::recovery::quarantine_previous_epoch(db, "next-epoch")?;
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
    assert!(finish(db, &a, a.generation, Outcome::Completed, 15).is_err());
    Ok(())
}

#[test]
fn scheduler_drains_burst_without_overlapping_worktree_leases() -> Result<()> {
    let mut db = seed_scheduler_across_projects(3)?;
    for (project, agent) in [
        ("project", "agent-v1"),
        ("project-1", "agent-v1-1"),
        ("project-2", "agent-v1-2"),
    ] {
        for number in 0..32 {
            enqueue_fixture(
                &db,
                &format!("{project}-task-{number}"),
                project,
                agent,
                number % 5 + 1,
            )?;
        }
    }
    let mut last_project = String::new();
    let mut selected = std::collections::HashSet::new();
    for _ in 0..24 {
        let mut active = Vec::new();
        let mut by_project = std::collections::HashMap::new();
        while let Some(claim) = claim(&mut db, "epoch", 10, &last_project, "fake")? {
            assert!(selected.insert(claim.worktree.clone()));
            last_project.clone_from(&claim.project);
            let count = by_project.entry(claim.project.clone()).or_insert(0);
            *count += 1;
            assert!(*count <= 2);
            active.push(claim);
            assert!(active.len() <= 4);
        }
        assert_eq!(active.len(), 4);
        assert_eq!(
            db.query_row("SELECT count(*) FROM worktree_claims", [], |r| r
                .get::<_, i64>(0))?,
            4
        );
        for claim in active {
            finish(&mut db, &claim, claim.generation, Outcome::Completed, 11)?;
        }
    }
    assert_eq!(selected.len(), 96);
    assert!(claim(&mut db, "epoch", 12, &last_project, "fake")?.is_none());
    Ok(())
}

#[test]
fn sqlite_full_during_completion_preserves_the_claim() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "disk-full", "project", "agent-v1", 1)?;
    let active = claim(&mut db, "epoch", 10, "", "fake")?.unwrap();
    db.execute_batch(
        "CREATE TABLE fill_pages (payload BLOB); CREATE TRIGGER fill_on_completion
        BEFORE INSERT ON events WHEN NEW.kind='run.ended' BEGIN
            INSERT INTO fill_pages VALUES(zeroblob(1048576)); END;",
    )?;
    let pages: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
    db.pragma_update(None, "max_page_count", pages)?;
    let error = finish(&mut db, &active, active.generation, Outcome::Completed, 11).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<rusqlite::Error>()
            .and_then(rusqlite::Error::sqlite_error_code),
        Some(rusqlite::ErrorCode::DiskFull)
    );
    let (state, leases): (String, i64) = db.query_row(
        "SELECT state,(SELECT count(*) FROM worktree_claims WHERE run_id=?1) FROM runs WHERE id=?1",
        [&active.run],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!((state.as_str(), leases), ("claimed", 1));
    crate::recovery::quarantine_previous_epoch(&mut db, "new-epoch")?;
    assert_eq!(
        db.query_row("SELECT state FROM runs WHERE id=?1", [&active.run], |r| {
            r.get::<_, String>(0)
        })?,
        "uncertain"
    );
    Ok(())
}

#[test]
fn transcript_retention_preserves_uncertain_output_and_audit_events() -> Result<()> {
    let mut db = seed_scheduler_across_projects(1)?;
    for id in ["done", "unknown"] {
        enqueue_fixture(&db, id, "project", "agent-v1", 3)?;
    }
    let complete = claim(&mut db, "epoch", 10, "", "fake")?.unwrap();
    let uncertain = claim(&mut db, "epoch", 10, "", "fake")?.unwrap();
    for run in [&complete, &uncertain] {
        for kind in ["run.output", "run.tool", "run.claimed"] {
            db.execute("INSERT INTO events(time_ms,kind,object_type,object_id,object_revision,project_id,event_json)
                VALUES (0,?1,'run',?2,0,?3,'{}')", params![kind,run.run,run.project])?;
        }
    }
    finish(
        &mut db,
        &complete,
        complete.generation,
        Outcome::Completed,
        12,
    )?;
    finish(
        &mut db,
        &uncertain,
        uncertain.generation,
        Outcome::Uncertain("fixture"),
        12,
    )?;
    let watermark = crate::store::watermark(&db)?;
    let clock = 31 * 86_400_000;
    assert_eq!(crate::store::prune_transcript(&mut db, clock)?, 1);
    assert_eq!(crate::store::prune_transcript(&mut db, clock)?, 0);
    assert_eq!(crate::store::watermark(&db)?, watermark);
    let page = crate::runner::transcript(&db, &json!({"run_id":complete.run,"limit":1}))?;
    assert!(page["output_pruned_through_seq"].as_i64().unwrap() > 0);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let tail = crate::runner::transcript(
        &db,
        &json!({"run_id":complete.run,"after_seq":page["after_seq"]}),
    )?;
    assert!(tail["items"].as_array().unwrap().is_empty());
    let page = crate::runner::transcript(&db, &json!({"run_id":uncertain.run}))?;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM worktree_claims WHERE run_id=?1",
            [&uncertain.run],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    db.execute(
        "WITH RECURSIVE burst(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM burst WHERE n<32770)
        INSERT INTO events(time_ms,kind,object_type,object_id,object_revision,project_id,event_json)
        SELECT ?1,'run.output','run',?2,0,?3,'{}' FROM burst",
        params![clock, complete.run, complete.project],
    )?;
    assert_eq!(crate::store::prune_transcript(&mut db, clock)?, 2);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM events WHERE object_id=?1 AND kind='run.output'",
            [&complete.run],
            |r| r.get::<_, i64>(0)
        )?,
        32768
    );
    Ok(())
}

#[test]
fn production_recovery_holds_the_account_until_scope_exit_and_distinguishes_pre_turn() -> Result<()>
{
    let mut db = seed_scheduler_across_projects(1)?;
    enqueue_fixture(&db, "production", "project", "agent-v1", 3)?;
    let active = claim(&mut db, "epoch", 10, "", "fake")?.unwrap();
    let run = &active.run;
    db.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,created_ms,updated_ms)
        VALUES('launch','runner.launch','run',?1,'epoch',?2,'done','{\"effect_boundary\":\"production_online\"}',0,0)",
        params![run,active.generation])?;
    crate::recovery::quarantine_previous_epoch(&mut db, "next-epoch")?;
    assert!(!crate::recovery::production_account_available(&db)?);
    let view = || crate::recovery::inspect(&db, &json!({"run_id":run}));
    assert_eq!(view()?["evidence"]["production_before_turn"], true);
    assert_eq!(view()?["can_release_for_retry"], false);
    db.execute(
        "UPDATE runs SET process_json='{\"restart_scope_empty\":true}' WHERE id=?1",
        [run],
    )?;
    assert!(crate::recovery::production_account_available(&db)?);
    db.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,created_ms,updated_ms)
        VALUES('turn','turn.start','run',?1,'epoch',?2,'uncertain','{}',0,0)", params![run,active.generation])?;
    let post_turn = view()?;
    assert_eq!(post_turn["evidence"]["production_before_turn"], false);
    assert_eq!(post_turn["can_release_for_retry"], false);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM worktree_claims WHERE run_id=?1",
            [run],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let mut service = crate::service::Service {
        db,
        epoch: "next-epoch".into(),
        root: std::path::PathBuf::new(),
        stop: false,
        fixture_provider: None,
        production_dispatch: true,
        production_dispatch_fault: false,
    };
    assert!(service.production_block_reason()?.is_none());
    service.production_dispatch_fault = true;
    let status = service.dispatch("fixture", "scheduler.status", &json!({}))?;
    assert_eq!(status["dispatch_enabled"], false);
    assert_eq!(status["reason_code"], "production_storage_unavailable");
    Ok(())
}
