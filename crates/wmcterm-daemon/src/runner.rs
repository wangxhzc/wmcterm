//! Supervisor for one single-node execution. External effects are bracketed by durable intents.

use crate::{
    scheduler::{Claim, Dispatch},
    service::{Service, uuid},
    store::{self, now},
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Transaction, params};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use wmcterm_orchestration::provider::{
    Event, Operation, ProviderConnection, ProviderError, TurnStatus, valid_model_id,
};

#[derive(Clone, Copy)]
pub(super) enum Outcome {
    Completed,
    CompletedAtTokenBudget,
    Failed(&'static str),
    Interrupted,
    TokenBudgetReached,
    Cancelled,
    Uncertain(&'static str),
}

impl Outcome {
    fn turn_end(
        status: TurnStatus,
        task_cancel: bool,
        budget_reached: bool,
    ) -> (&'static str, Self) {
        match status {
            TurnStatus::Completed if budget_reached => ("completed", Self::CompletedAtTokenBudget),
            TurnStatus::Completed => ("completed", Self::Completed),
            TurnStatus::Failed => ("failed", Self::Failed("provider_turn_failed")),
            TurnStatus::ModelUnavailable => ("failed", Self::Failed("provider_model_unavailable")),
            TurnStatus::Interrupted if task_cancel => ("interrupted", Self::Cancelled),
            TurnStatus::Interrupted if budget_reached => ("interrupted", Self::TokenBudgetReached),
            TurnStatus::Interrupted => ("interrupted", Self::Interrupted),
        }
    }

    pub fn states(self) -> (&'static str, &'static str) {
        match self {
            Self::Completed | Self::CompletedAtTokenBudget => ("completed", "succeeded"),
            Self::Failed(_) => ("failed", "failed"),
            Self::Interrupted | Self::TokenBudgetReached => ("interrupted", "failed"),
            Self::Cancelled => ("cancelled", "cancelled"),
            Self::Uncertain(_) => ("uncertain", "blocked"),
        }
    }

    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Failed(reason) | Self::Uncertain(reason) => Some(reason),
            Self::TokenBudgetReached => Some("soft_token_budget_reached"),
            _ => None,
        }
    }
}

pub(super) fn execute(
    service: &Arc<Mutex<Service>>,
    claim: &Claim,
    dispatch: &Dispatch,
) -> Outcome {
    let mut runner = Supervisor {
        service,
        claim,
        turn_dispatched: false,
    };
    let result = runner.run(dispatch);
    match result {
        Ok(outcome) => outcome,
        Err(error) => {
            if dispatch.production() && store::is_storage_error(&error) {
                service.lock().unwrap().production_dispatch_fault = true;
            }
            log_runtime_error("runner", Some(&claim.run), &error);
            if runner.turn_dispatched {
                Outcome::Uncertain("turn_outcome_unverified")
            } else {
                // Includes ambiguous startup and SQLite errors. Keep the lease until reconciled.
                Outcome::Uncertain("runner_start_unverified")
            }
        }
    }
}

pub(super) fn log_runtime_error(operation: &str, run: Option<&str>, error: &anyhow::Error) {
    let sqlite = error.downcast_ref::<rusqlite::Error>().and_then(|error| {
        if let rusqlite::Error::SqliteFailure(code, _) = error {
            Some(code.extended_code)
        } else {
            None
        }
    });
    let errno = error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error);
    eprintln!(
        "{}",
        json!({"operation":operation,"run_id":run,"sqlite_code":sqlite,"errno":errno})
    );
}

struct Supervisor<'a> {
    service: &'a Arc<Mutex<Service>>,
    claim: &'a Claim,
    turn_dispatched: bool,
}

impl Supervisor<'_> {
    fn transaction<T>(&self, op: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut service = self.service.lock().unwrap();
        ensure!(service.epoch == self.claim.epoch, "stale daemon epoch");
        let tx = service.db.transaction()?;
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id=?1 AND generation=?2
            AND daemon_epoch=?3 AND state IN ('claimed','starting','running','waiting_input','stopping'))",
            params![self.claim.run, self.claim.generation, self.claim.epoch],
            |r| r.get(0),
        )?;
        ensure!(active, "stale runner generation");
        let value = op(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    fn cancelled(&self) -> Result<bool> {
        let service = self.service.lock().unwrap();
        Ok(service.stop
            || service.db.query_row(
                "SELECT t.desired_state='cancel' OR n.state='cancelling'
                 FROM nodes n JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
                 WHERE n.id=?1 AND t.id=?2",
                params![self.claim.node,self.claim.task],
                |r| r.get::<_, bool>(0),
            )?)
    }

    fn intent(&self, tx: &Transaction<'_>, kind: &str, input: &Value) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,created_ms,updated_ms)
            VALUES (?1,?2,'run',?3,?4,?5,'dispatching',?6,?7,?7)",
            params![id,kind,self.claim.run,self.claim.epoch,self.claim.generation,input.to_string(),now()])?;
        Ok(id)
    }

    fn run(&mut self, dispatch: &Dispatch) -> Result<Outcome> {
        if self.cancelled()? {
            return Ok(Outcome::Cancelled);
        }
        if Instant::now() >= self.claim.deadline {
            return Ok(Outcome::Failed("run_deadline_elapsed"));
        }
        if self.claim.prompt.len() > 64 * 1024 {
            return Ok(Outcome::Failed("prompt_too_large"));
        }
        let root = self.service.lock().unwrap().root.clone();
        // A submitted repository cannot choose the launcher or its host mounts.
        ensure!(
            self.claim.path == root.join("worktrees").join(&self.claim.worktree)
                && self.claim.path.canonicalize()? == self.claim.path,
            "managed worktree path changed"
        );
        let (expected_repo, branch, base, new_branch, planner_base) = {
            let service = self.service.lock().unwrap();
            let repo = crate::service::repository(&service.db, &self.claim.project)?;
            let (branch, base, new_branch, planner_base): (String, String, bool, bool) = service.db.query_row(
                "SELECT w.branch_ref,e.base_oid,COALESCE(json_extract(n.config_json,'$.workspace')='branch_write',0),
                    COALESCE(json_extract(n.config_json,'$.workspace')='snapshot_read' AND n.kind='agent',0)
                    FROM worktrees w
                 JOIN nodes n ON n.worktree_id=w.id JOIN executions e ON e.id=n.execution_id
                 JOIN tasks t ON t.id=e.task_id AND t.project_id=w.project_id
                 WHERE w.id=?1 AND e.id=?2 AND n.id=?3 AND w.state='ready'",
                params![self.claim.worktree, self.claim.execution, self.claim.node],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?,row.get(3)?)),
            )?;
            (repo, branch, base, new_branch, planner_base)
        };
        let linked = wmcterm_git::discover(&self.claim.path)?;
        if linked.identity != expected_repo.identity
            || linked.root != self.claim.path
            || (self.claim.review.is_none()
                && wmcterm_git::resolve_commit(&self.claim.path, "HEAD")? != base)
            || !wmcterm_git::worktrees(&expected_repo.root)?
                .iter()
                .any(|tree| tree.path == self.claim.path && tree.branch.as_deref() == Some(&branch))
        {
            return Ok(Outcome::Failed("frozen_worktree_changed"));
        }
        if (new_branch || planner_base) && !wmcterm_git::worktree_clean(&self.claim.path)? {
            return Ok(Outcome::Failed("branch_worktree_modified_before_dispatch"));
        }
        let launch_evidence = dispatch.launch_evidence(&self.claim.run)?;
        let (launch, session) = self.transaction(|tx| {
            let launch = self.intent(tx, "runner.launch", &launch_evidence)?;
            let session = Uuid::new_v4().to_string();
            tx.execute("UPDATE runs SET state='starting',revision=revision+1 WHERE id=?1", [&self.claim.run])?;
            tx.execute("INSERT INTO sessions (id,run_id,provider_key,provider_profile,state,connection_epoch,capability_json,created_ms,updated_ms)
                VALUES (?1,?2,?3,'pinned','created',?4,'{}',?5,?5)",
                params![session,self.claim.run,self.claim.definition.provider,self.claim.epoch,now()])?;
            Ok((launch,session))
        })?;
        if Instant::now() >= self.claim.deadline {
            return Ok(Outcome::Failed("run_deadline_elapsed"));
        }
        let review_dir = if let Some(target) = &self.claim.review {
            let area = root.join("review-scratch");
            crate::server::private_directory(&area, unsafe { libc::geteuid() })?;
            let pack = crate::review::pack(&self.service.lock().unwrap().db, target)?;
            let directory = ReviewCheckout(area.join(&self.claim.run));
            crate::review::materialize(&directory.0, target, pack)?;
            Some(directory)
        } else {
            None
        };
        let checkout = review_dir
            .as_ref()
            .map(|dir| dir.0.as_path())
            .unwrap_or(&self.claim.path);
        let mut endpoint = Endpoint::launch(dispatch, self.claim, checkout)?;
        let evidence = endpoint.evidence()?;
        self.transaction(|tx| {
            tx.execute("UPDATE runs SET process_json=?1,revision=revision+1 WHERE id=?2",
                params![evidence.to_string(),self.claim.run])?;
            tx.execute("UPDATE operation_intents SET state='done',outcome_json=?1,updated_ms=?2 WHERE id=?3",
                params![evidence.to_string(),now(),launch])?;
            Ok(())
        })?;
        let outcome = self.drive(
            &session,
            &mut *endpoint.connection,
            dispatch.requires_chatgpt(),
        );
        let exit = endpoint.stop();
        if let Ok(exit) = &exit {
            self.transaction(|tx| {
                tx.execute("UPDATE runs SET process_json=json_set(process_json,'$.exit',json(?1)) WHERE id=?2",
                    params![exit.to_string(),self.claim.run])?;
                let stats = &exit["resources"];
                tx.execute("INSERT INTO run_usage(run_id,cpu_usec,peak_rss_bytes,peak_processes,wall_ms,quality,updated_ms)
                    SELECT id,?2,NULL,?3,MAX(0,?4-created_ms),?5,?4 FROM runs WHERE id=?1",
                    params![self.claim.run,stats["cpu_usec"].as_i64(),
                        stats["pids_peak"].as_i64(),now(),if stats.is_null() {"unknown"} else {"reported"}])?;
                Ok(())
            })?;
        }
        exit.context("verify runner exit and empty scope")?;
        if matches!(
            outcome,
            Ok(Outcome::Completed | Outcome::CompletedAtTokenBudget)
        ) && self.claim.definition.role == "planner"
        {
            let valid = self
                .transaction(|tx| persist_plan(tx, &self.claim.node, &self.claim.run, &session))?;
            if !valid {
                return Ok(Outcome::Failed("invalid_planner_output"));
            }
        }
        if matches!(
            outcome,
            Ok(Outcome::Completed | Outcome::CompletedAtTokenBudget)
        ) && new_branch
        {
            let reference = format!("refs/wmcterm/commits/{}", self.claim.run);
            let operation = self.transaction(|tx| {
                let publish: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM nodes JOIN json_each(config_json,'$.outputs') output
                    WHERE nodes.id=?1 AND json_extract(output.value,'$.source')='managed.commit')",
                    [&self.claim.node], |row| row.get(0),
                )?;
                publish.then(|| self.intent(tx,"workflow.commit",
                    &json!({"base_oid":base,"source_ref":branch,"publication_ref":reference,
                        "worktree_id":self.claim.worktree}))).transpose()
            })?;
            if let Some(operation) = operation {
                let area = root.join("workflow-scratch");
                crate::server::private_directory(&area, unsafe { libc::geteuid() })?;
                let directory = ReviewCheckout(area.join(&operation));
                crate::server::private_directory(&directory.0, unsafe { libc::geteuid() })?;
                let commit = wmcterm_git::publish_workflow_commit(
                    &linked,
                    &base,
                    &branch,
                    &reference,
                    &directory.0,
                )?;
                self.transaction(|tx| {
                    let evidence = json!({"kind":"git_commit","oid":commit.oid,"tree_oid":commit.tree,
                        "base_oid":base,"ref":reference,"source_ref":branch,"worktree_id":self.claim.worktree});
                    tx.execute("UPDATE operation_intents SET state='done',outcome_json=?1,updated_ms=?2
                        WHERE id=?3 AND state='dispatching'",params![evidence.to_string(),now(),operation])?;
                    Ok(())
                })?;
            }
        }
        match outcome {
            Err(error)
                if error.downcast_ref::<ProviderError>()
                    == Some(&ProviderError::ModelUnavailable) =>
            {
                Ok(Outcome::Failed("provider_model_unavailable"))
            }
            outcome => outcome,
        }
    }

    fn reply(
        &self,
        connection: &mut dyn ProviderConnection,
        operation: Operation,
        deadline: Instant,
    ) -> Result<Option<Value>> {
        ensure!(Instant::now() < deadline, "provider startup timed out");
        let id = connection.send(operation)?;
        while Instant::now() < deadline {
            if self.cancelled()? {
                return Ok(None);
            }
            match connection.receive(Duration::from_millis(100))? {
                Some(Event::Reply {
                    id: received,
                    result,
                }) if received == id => {
                    return result.map(Some).map_err(|error| {
                        anyhow::anyhow!(
                            "provider rejected startup request (code {:?})",
                            error["code"].as_i64()
                        )
                    });
                }
                Some(_) => bail!("unexpected startup provider event"),
                None => {}
            }
        }
        bail!("provider startup timed out")
    }

    fn drive(
        &mut self,
        session: &str,
        connection: &mut dyn ProviderConnection,
        require_chatgpt: bool,
    ) -> Result<Outcome> {
        let deadline = self.claim.deadline;
        let startup = deadline.min(Instant::now() + Duration::from_secs(15));
        if self
            .reply(connection, Operation::Initialize, startup)?
            .is_none()
        {
            return Ok(Outcome::Cancelled);
        }
        if require_chatgpt {
            let Some(status) = self.reply(connection, Operation::AccountRead, startup)? else {
                return Ok(Outcome::Cancelled);
            };
            ensure!(
                status["chatgpt_authenticated"] == true,
                "dedicated ChatGPT login not verified"
            );
        }
        let Some(thread) = self.reply(connection, Operation::ThreadStart, startup)? else {
            return Ok(Outcome::Cancelled);
        };
        let effective_model = thread["model"]
            .as_str()
            .filter(|model| valid_model_id(model));
        let thread = thread
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .context("missing thread identity")?;
        self.transaction(|tx| {
            tx.execute(
                "UPDATE sessions SET state='attached',provider_thread_id=?1,updated_ms=?2,
                capability_json=json_set(capability_json,'$.effective_model',?4) WHERE id=?3",
                params![thread, now(), session, effective_model],
            )?;
            Ok(())
        })?;
        let mut prompt = self.claim.prompt.clone();
        let mut followup = None;
        for number in 1..=self.claim.definition.max_turns {
            if self.cancelled()? {
                return Ok(Outcome::Cancelled);
            }
            let outcome = self.run_turn(
                (session, thread),
                connection,
                deadline,
                (&prompt, followup.take()),
            )?;
            if !matches!(outcome, Outcome::Completed) || number == self.claim.definition.max_turns {
                return Ok(outcome);
            }
            match self.wait_for_instruction(connection, deadline)? {
                Followup::Continue { id, text } => {
                    followup = Some(id);
                    prompt = text;
                }
                Followup::Finish => return Ok(Outcome::Completed),
                Followup::Cancel => return Ok(Outcome::Cancelled),
                Followup::Timeout => return Ok(Outcome::Failed("followup_timed_out")),
            }
        }
        bail!("invalid turn limit")
    }

    fn wait_for_instruction(
        &self,
        connection: &mut dyn ProviderConnection,
        deadline: Instant,
    ) -> Result<Followup> {
        self.transaction(|tx| {
            tx.execute(
                "UPDATE runs SET state='waiting_input',revision=revision+1 WHERE id=?1",
                [&self.claim.run],
            )?;
            Ok(())
        })?;
        while Instant::now() < deadline {
            if self.cancelled()? {
                return Ok(Followup::Cancel);
            }
            let instruction = self.transaction(|tx| {
                use rusqlite::OptionalExtension;
                let item: Option<(String,String,String)> = tx.query_row("SELECT id,kind,input_json FROM operation_intents
                    WHERE resource_type='run' AND resource_id=?1 AND state='planned' AND generation=?2 AND daemon_epoch=?3
                    AND kind IN ('run.continue','run.finish')", params![self.claim.run,self.claim.generation,self.claim.epoch],
                    |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
                let Some((id,kind,payload))=item else { return Ok(None) };
                let json:Value=serde_json::from_str(&payload)?;
                let instruction=if kind=="run.finish" { Followup::Finish } else {
                    Followup::Continue { id: id.clone(),text: json["text"].as_str().context("missing followup input")?.to_owned() }
                };
                tx.execute("UPDATE operation_intents SET state=?1,input_json='{}',updated_ms=?2 WHERE id=?3", params![if kind == "run.finish" {"done"} else {"dispatching"},now(),id])?;
                Ok(Some(instruction))
            })?;
            if let Some(instruction) = instruction {
                return Ok(instruction);
            }
            connection.receive(Duration::from_millis(150))?;
        }
        Ok(Followup::Timeout)
    }

    fn run_turn(
        &mut self,
        (session, thread): (&str, &str),
        connection: &mut dyn ProviderConnection,
        deadline: Instant,
        (prompt, followup): (&str, Option<String>),
    ) -> Result<Outcome> {
        if Instant::now() >= deadline {
            return Ok(Outcome::Failed("run_deadline_elapsed"));
        }
        let turn = Uuid::new_v4().to_string();
        let intent = self.transaction(|tx| {
            let digest = store::digest(prompt.as_bytes());
            let intent = self.intent(
                tx,
                "turn.start",
                &json!({"session_id":session,"turn_id":turn,"input_digest":digest}),
            )?;
            tx.execute(
                "INSERT INTO turns(id,session_id,intent_id,input_digest,state,created_ms)
                VALUES (?1,?2,?3,?4,'dispatching',?5)",
                params![turn, session, intent, digest, now()],
            )?;
            tx.execute(
                "UPDATE runs SET state='running',revision=revision+1 WHERE id=?1",
                [&self.claim.run],
            )?;
            Ok(intent)
        })?;
        if Instant::now() >= deadline {
            return Ok(Outcome::Failed("run_deadline_elapsed"));
        }
        self.turn_dispatched = true;
        let operation = if let Some(review) = &self.claim.review {
            Operation::ReviewStart {
                thread: thread.into(),
                commit: review.commit.clone(),
            }
        } else {
            Operation::TurnStart {
                thread: thread.into(),
                text: prompt.to_owned(),
            }
        };
        let id = connection.send(operation)?;
        let mut upstream = None;
        let mut cancel_deadline = None;
        let mut interrupt_intent = None;
        let mut task_cancel = false;
        let mut budget_reached = false;
        let mut remaining_output = 64 * 1024;
        let mut tool_items = std::collections::HashSet::new();
        loop {
            let time = Instant::now();
            if time >= deadline {
                return Ok(Outcome::Uncertain("run_deadline_elapsed"));
            }
            if cancel_deadline.is_some_and(|end| time >= end) {
                return Ok(Outcome::Uncertain(if budget_reached {
                    "soft_token_budget_stop_unconfirmed"
                } else {
                    "turn_stop_unconfirmed"
                }));
            }
            if cancel_deadline.is_none() {
                task_cancel = self.cancelled()?;
                if task_cancel || upstream.is_some() {
                    interrupt_intent =
                        self.transaction(|tx| take_interrupt(tx, self.claim, &turn))?;
                    if task_cancel || interrupt_intent.is_some() {
                        let Some(provider_turn) = upstream.as_deref() else {
                            return Ok(Outcome::Uncertain("cancel_before_turn_ack"));
                        };
                        connection.send(Operation::TurnInterrupt {
                            thread: thread.into(),
                            turn: String::from(provider_turn),
                        })?;
                        cancel_deadline = Some(time + Duration::from_secs(3));
                    }
                }
            }
            if cancel_deadline.is_none() {
                let sends = self.transaction(|tx| {
                    crate::requests::pending_send(tx, session, &turn, &self.claim.epoch)
                })?;
                for (wire, decision) in sends {
                    connection.reply(&wire, decision)?;
                }
            }
            match connection.receive(Duration::from_millis(100))? {
                Some(Event::Reply {
                    id: received,
                    result,
                }) if received == id => {
                    let response = result.map_err(|_| anyhow::anyhow!("turn request rejected"))?;
                    let provider_turn = response
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .context("missing provider turn ID")?;
                    self.bind_turn(&turn, &intent, provider_turn, followup.as_deref())?;
                    upstream = Some(provider_turn.to_owned());
                }
                Some(Event::TurnStarted {
                    thread: from,
                    turn: provider_turn,
                }) if from == thread => {
                    self.bind_turn(&turn, &intent, &provider_turn, followup.as_deref())?;
                    upstream = Some(provider_turn);
                }
                Some(Event::TurnEnded {
                    thread: from,
                    turn: provider_turn,
                    status,
                }) if from == thread && upstream.as_deref() == Some(provider_turn.as_str()) => {
                    let (state, outcome) = Outcome::turn_end(status, task_cancel, budget_reached);
                    self.transaction(|tx| {
                        tx.execute(
                            "UPDATE turns SET state=?1,finished_ms=?2 WHERE id=?3",
                            params![state, now(), turn],
                        )?;
                        if let Some(id) = &interrupt_intent {
                            tx.execute("UPDATE operation_intents SET state='done',outcome_json=?1,updated_ms=?2 WHERE id=?3",
                                params![json!({"turn_state":state}).to_string(),now(),id])?;
                        }
                        Ok(())
                    })?;
                    return Ok(outcome);
                }
                Some(Event::ReviewOutput {
                    thread: from,
                    turn: provider_turn,
                    text,
                }) if from == thread && upstream.as_deref() == Some(provider_turn.as_str()) => {
                    let target = self
                        .claim
                        .review
                        .as_ref()
                        .context("unexpected review output")?;
                    self.transaction(|tx| {
                        crate::review::record(tx, target, &self.claim.run, &turn, &text)
                    })?;
                }
                Some(Event::Output {
                    thread: from,
                    turn: provider_turn,
                    item,
                    delta,
                }) if from == thread
                    && upstream.as_deref() == Some(provider_turn.as_str())
                    && remaining_output > 0 =>
                {
                    let length = prefix_boundary(&delta, remaining_output);
                    remaining_output -= length;
                    self.transaction(|tx| {
                        let mut text = &delta[..length];
                        while !text.is_empty() {
                            let size = prefix_boundary(text, 1024);
                            store::event(tx,"run.output","run",&self.claim.run,0,&self.claim.project,
                                &json!({"session_id":session,"turn_id":turn,"item_id":item,"delta":&text[..size]}))?;
                            text = &text[size..];
                        }
                        Ok(())
                    })?;
                }
                Some(Event::Request {
                    id,
                    method,
                    params,
                    allow_once,
                }) if params["threadId"] == thread
                    && params["turnId"].as_str() == upstream.as_deref() =>
                {
                    self.transaction(|tx| {
                        crate::requests::open(
                            tx,
                            (session, &turn, &self.claim.epoch),
                            &id,
                            &method,
                            (&params, allow_once),
                            self.claim.definition.approval_seconds,
                        )
                    })?;
                }
                Some(Event::RequestResolved { id, thread: from }) if from == thread => {
                    self.transaction(|tx| {
                        crate::requests::resolved(tx, session, &self.claim.epoch, &id)
                    })?;
                }
                Some(Event::ToolSummary {
                    thread: from,
                    turn: provider_turn,
                    item,
                    kind,
                    status,
                    exit_code,
                }) if from == thread
                    && upstream.as_deref() == Some(provider_turn.as_str())
                    && tool_items.len() < 128
                    && tool_items.insert(item.clone()) =>
                {
                    self.transaction(|tx| {
                        store::event(
                            tx,
                            "run.tool",
                            "run",
                            &self.claim.run,
                            0,
                            &self.claim.project,
                            &json!({"session_id":session,"turn_id":turn,"item_id":item,"tool":kind,
                                "status":status,"exit_code":exit_code}),
                        )?;
                        Ok(())
                    })?;
                }
                Some(Event::Usage {
                    thread: from,
                    turn: provider_turn,
                    usage,
                }) if from == thread && upstream.as_deref() == Some(provider_turn.as_str()) => {
                    let reached = if let Some(budget) = self.claim.definition.soft_token_budget
                        && let Some(reported) = usage["total"]["totalTokens"].as_u64()
                        && reported >= budget
                        && !budget_reached
                    {
                        Some((budget, reported))
                    } else {
                        None
                    };
                    self.transaction(|tx| {
                        usage_update(tx, &turn, &usage)?;
                        if let Some((budget, reported)) = reached {
                            store::event(
                                tx,
                                "run.token_budget_reached",
                                "run",
                                &self.claim.run,
                                0,
                                &self.claim.project,
                                &json!({"soft_token_budget":budget,"reported_tokens":reported,
                                    "overshoot_tokens":reported-budget}),
                            )?;
                        }
                        Ok(())
                    })?;
                    if reached.is_some() {
                        budget_reached = true;
                    }
                    if reached.is_some() && cancel_deadline.is_none() {
                        connection.send(Operation::TurnInterrupt {
                            thread: thread.into(),
                            turn: provider_turn,
                        })?;
                        cancel_deadline = Some(time + Duration::from_secs(3));
                    }
                }
                _ => {}
            }
        }
    }

    fn bind_turn(
        &self,
        turn: &str,
        intent: &str,
        provider_turn: &str,
        followup: Option<&str>,
    ) -> Result<()> {
        self.transaction(|tx| {
            let changed = tx.execute("UPDATE turns SET state='running',provider_turn_id=?1
                WHERE id=?2 AND (provider_turn_id IS NULL OR provider_turn_id=?1)", params![provider_turn,turn])?;
            ensure!(changed == 1, "provider turn changed identity");
            tx.execute("UPDATE operation_intents SET state='done',outcome_json=?1,updated_ms=?2 WHERE id=?3",
                params![json!({"provider_turn_id":provider_turn}).to_string(),now(),intent])?;
            if let Some(followup) = followup {
                tx.execute("UPDATE operation_intents SET state='done',outcome_json=?1,updated_ms=?2
                    WHERE id=?3 AND state='dispatching'", params![json!({"turn_id":turn}).to_string(),now(),followup])?;
            }
            Ok(())
        })
    }
}

fn prefix_boundary(text: &str, limit: usize) -> usize {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn usage_update(tx: &Transaction<'_>, turn: &str, usage: &Value) -> Result<()> {
    // Codex reports thread cumulative counters here. Store that high-water
    // mark verbatim. The read projection derives a per-turn delta.
    let total = &usage["total"];
    let get = |key: &str| total[key].as_i64().filter(|value| *value >= 0);
    let Some(sum) = get("totalTokens") else {
        return Ok(());
    };
    tx.execute("INSERT INTO turn_usage (turn_id,input_tokens,cached_input_tokens,output_tokens,reasoning_tokens,total_tokens,quality,updated_ms)
        VALUES (?1,?2,?3,?4,?5,?6,'reported',?7) ON CONFLICT(turn_id) DO UPDATE SET
        input_tokens=excluded.input_tokens,cached_input_tokens=excluded.cached_input_tokens,output_tokens=excluded.output_tokens,
        reasoning_tokens=excluded.reasoning_tokens,total_tokens=excluded.total_tokens,updated_ms=excluded.updated_ms
        WHERE excluded.total_tokens>turn_usage.total_tokens",
        params![turn,get("inputTokens"),get("cachedInputTokens"),get("outputTokens"),get("reasoningOutputTokens"),sum,now()])?;
    Ok(())
}

enum Followup {
    Continue { id: String, text: String },
    Finish,
    Cancel,
    Timeout,
}

fn take_interrupt(tx: &Transaction<'_>, claim: &Claim, turn: &str) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    let operation = tx
        .query_row(
            "SELECT id FROM operation_intents
        WHERE resource_type='run' AND resource_id=?1 AND daemon_epoch=?2 AND generation=?3
        AND kind='run.interrupt' AND state='planned' AND json_extract(input_json,'$.turn_id')=?4",
            params![claim.run, claim.epoch, claim.generation, turn],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    if let Some(id) = &operation {
        tx.execute(
            "UPDATE operation_intents SET state='dispatching',updated_ms=?1 WHERE id=?2",
            params![now(), id],
        )?;
    }
    Ok(operation)
}

pub(super) fn control(
    db: &mut Connection,
    namespace: &str,
    method: &str,
    p: &Value,
) -> Result<Value> {
    store::mutate(db, namespace, method, p, |tx| {
        let run = uuid(p, "run_id")?;
        let session = uuid(p, "session_id")?;
        let (revision,generation,epoch,state):(i64,i64,String,String)=tx.query_row(
            "SELECT r.revision,r.generation,r.daemon_epoch,r.state FROM runs r JOIN sessions s ON s.run_id=r.id
            JOIN service_meta m ON m.singleton=1 WHERE r.id=?1 AND s.id=?2 AND s.state='attached' AND r.daemon_epoch=m.daemon_epoch",
            params![run,session],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        crate::service::revision(p, revision)?;
        let interrupt = method == "run.interrupt";
        ensure!(
            if interrupt {
                state == "running"
            } else {
                state == "waiting_input"
            },
            "invalid_state: run is outside the required control state"
        );
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM operation_intents WHERE resource_type='run'
            AND resource_id=?1 AND state='planned')",
            [&run],
            |r| r.get(0),
        )?;
        ensure!(!exists, "invalid_state: another control command is pending");
        let payload = if method == "run.continue" {
            let text = p["text"]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 32 * 1024)
                .context("invalid followup text")?;
            json!({"text":text})
        } else if interrupt {
            let turn_id = uuid(p, "active_turn_id")?;
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM turns WHERE id=?1 AND session_id=?2 AND state='running')",
                params![turn_id, session],
                |r| r.get(0),
            )?;
            ensure!(active, "invalid_state: active Turn changed");
            json!({"turn_id":turn_id})
        } else {
            json!({})
        };
        let intent = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO operation_intents (id,kind,resource_type,resource_id,daemon_epoch,generation,state,input_json,created_ms,updated_ms)
            VALUES (?1,?2,'run',?3,?4,?5,'planned',?6,?7,?7)",
            params![intent,method,run,epoch,generation,payload.to_string(),now()])?;
        tx.execute("UPDATE runs SET revision=revision+1 WHERE id=?1", [&run])?;
        Ok(json!({"id":run,"revision":revision+1,"operation_id":intent,"state":state}))
    })
}

fn persist_plan(tx: &Transaction<'_>, node: &str, run: &str, session: &str) -> Result<bool> {
    let configured: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM nodes JOIN json_each(config_json,'$.outputs') output
        WHERE nodes.id=?1 AND json_extract(output.value,'$.source')='result.plan')",
        [node],
        |r| r.get(0),
    )?;
    if !configured {
        return Ok(true);
    }
    let mut statement=tx.prepare("SELECT json_extract(event_json,'$.item_id'),json_extract(event_json,'$.delta')
        FROM events WHERE kind='run.output' AND object_id=?1 AND json_extract(event_json,'$.session_id')=?2
        ORDER BY seq LIMIT 128")?;
    let mut rows = statement.query(params![run, session])?;
    let mut current = String::new();
    let mut plan = String::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        let item: String = row.get(0)?;
        if item != current {
            current = item;
            plan.clear();
        }
        let delta: String = row.get(1)?;
        plan.push_str(&delta);
        if plan.len() > 8192 || count == 128 {
            return Ok(false);
        }
    }
    let Ok(document) = serde_json::from_str::<Value>(&plan) else {
        return Ok(false);
    };
    let Some(steps) = document["steps"].as_array() else {
        return Ok(false);
    };
    if document.as_object().is_none_or(|object| object.len() != 1)
        || !(1..=8).contains(&steps.len())
        || !steps.iter().all(|item| {
            item.as_str()
                .is_some_and(|text| !text.trim().is_empty() && text.len() <= 512)
        })
    {
        return Ok(false);
    }
    tx.execute(
        "UPDATE runs SET effective_json=json_set(effective_json,'$.verified_plan',?2) WHERE id=?1",
        params![run, serde_json::to_string(&document)?],
    )?;
    Ok(true)
}

struct ReviewCheckout(std::path::PathBuf);
impl Drop for ReviewCheckout {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Endpoint {
    connection: Box<dyn ProviderConnection>,
    process: Option<crate::containment::ContainedProcess>,
    stderr: Option<std::thread::JoinHandle<(usize, bool)>>,
}

impl Endpoint {
    fn launch(dispatch: &Dispatch, _claim: &Claim, _checkout: &std::path::Path) -> Result<Self> {
        match dispatch {
            Dispatch::Disabled => bail!("production isolation unverified"),
            Dispatch::LocalAcceptance(host) => host.launch(_claim, _checkout),
            Dispatch::Production(host) => host.launch(_claim, _checkout),
            #[cfg(feature = "runtime-fixture")]
            Dispatch::Fixture(host) => host.launch(_claim, _checkout),
        }
    }

    fn evidence(&mut self) -> Result<Value> {
        if let Some(process) = &mut self.process {
            let pid = process.child_mut().id();
            let scope = process.scope_path();
            let (cpu, memory, pids) = crate::containment::read_limits(scope)?;
            return Ok(
                json!({"pid":pid,"scope":scope,"limits":{"cpu_max":cpu,"memory_max":memory,"pids_max":pids}}),
            );
        }
        Ok(json!({"provider":"fake"}))
    }

    fn stop(self) -> Result<Value> {
        drop(self.connection);
        if let Some(mut process) = self.process {
            use std::os::unix::process::ExitStatusExt;
            let status = process.stop(Duration::from_secs(3))?;
            let scope = process.scope_path();
            let cpu = std::fs::read_to_string(scope.join("cpu.stat"))
                .ok()
                .and_then(|table| {
                    table
                        .lines()
                        .find_map(|line| line.strip_prefix("usage_usec ")?.parse::<i64>().ok())
                });
            let peak = |name| {
                std::fs::read_to_string(scope.join(name))
                    .ok()?
                    .trim()
                    .parse::<i64>()
                    .ok()
            };
            let resources = json!({"cpu_usec":cpu,"cgroup_memory_peak":peak("memory.peak"),"pids_peak":peak("pids.peak")});
            let (stderr_bytes, stderr_truncated) = self
                .stderr
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default();
            return Ok(
                json!({"status":status.code(),"signal":status.signal(),"scope_empty":true,
                "stderr_bytes":stderr_bytes,"stderr_truncated":stderr_truncated,"resources":resources}),
            );
        }
        Ok(json!({"scope_empty":true}))
    }
}

pub(super) fn transcript(db: &Connection, p: &Value) -> Result<Value> {
    let run = uuid(p, "run_id")?;
    let cursor = p["after_seq"].as_i64().unwrap_or(0).max(0);
    let limit = p["limit"].as_i64().unwrap_or(25).clamp(1, 25);
    let pruned_through = db.query_row(
        "SELECT COALESCE(json_extract(effective_json,'$.transcript_pruned_through'),0)
        FROM runs WHERE id=?1",
        [&run],
        |r| r.get::<_, i64>(0),
    )?;
    let query = if p["tail"] == true {
        "SELECT seq,time_ms,event_json FROM (
         SELECT seq,time_ms,event_json FROM events
         WHERE object_type='run' AND object_id=?1 AND kind IN ('run.output','run.tool') AND seq>?2
         ORDER BY seq DESC LIMIT ?3) ORDER BY seq"
    } else {
        "SELECT seq,time_ms,event_json FROM events
         WHERE object_type='run' AND object_id=?1 AND kind IN ('run.output','run.tool') AND seq>?2
         ORDER BY seq LIMIT ?3"
    };
    let mut stmt = db.prepare(query)?;
    let items = stmt
        .query_map(params![run, cursor, limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .map(|row| {
            let (seq, time, body) = row?;
            Ok(json!({"seq":seq,"time_ms":time,"item":serde_json::from_str::<Value>(&body)?}))
        })
        .collect::<Result<Vec<_>>>()?;
    let cursor = items
        .last()
        .and_then(|last| last["seq"].as_i64())
        .unwrap_or(cursor);
    Ok(json!({"items":items,"after_seq":cursor,"output_pruned_through_seq":pruned_through}))
}

pub(super) fn query(db: &Connection, method: &str, p: &Value) -> Result<Value> {
    let (sql, id, many) = match method {
        "run.get" => (
            RUN_QUERY.to_owned() + " WHERE runs.id=?1",
            uuid(p, "run_id")?,
            false,
        ),
        "run.list" => (
            RUN_QUERY.to_owned() + " WHERE runs.node_id=?1 ORDER BY runs.attempt_no DESC LIMIT 50",
            uuid(p, "node_id")?,
            true,
        ),
        "session.get" => (SESSION_QUERY.to_owned(), uuid(p, "session_id")?, false),
        "turn.get" => (
            TURN_QUERY.to_owned() + " WHERE turns.id=?1",
            uuid(p, "turn_id")?,
            false,
        ),
        "turn.list" => (
            TURN_QUERY.to_owned() + " WHERE turns.session_id=?1 ORDER BY turns.rowid DESC LIMIT 50",
            uuid(p, "session_id")?,
            true,
        ),
        _ => bail!("method_not_found"),
    };
    if many {
        let mut statement = db.prepare(&sql)?;
        let rows = statement
            .query_map([id], |row| row.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str::<Value>(&row?)?))
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"items":rows}))
    } else {
        let text: String = db.query_row(&sql, [id], |row| row.get(0))?;
        Ok(serde_json::from_str(&text)?)
    }
}

const RUN_QUERY: &str = "SELECT json_object('id',runs.id,'node_id',runs.node_id,'worktree_id',runs.worktree_id,'state',runs.state,
    'reason_code',runs.reason_code,'generation',runs.generation,'revision',runs.revision,'created_ms',runs.created_ms,'finished_ms',runs.finished_ms,'deadline_ms',runs.deadline_ms,'soft_token_budget',json_extract(runs.effective_json,'$.soft_token_budget'),
    'session_id',root.id,'execution_id',nodes.execution_id,'task_id',executions.task_id,
    'token_budget',json_object('limit_tokens',json_extract(effective_json,'$.soft_token_budget'),
        'reported_tokens',usage.total_tokens,'cached_input_tokens',usage.cached_input_tokens,
        'overshoot_tokens',MAX(usage.total_tokens-json_extract(effective_json,'$.soft_token_budget'),0),
        'status',CASE WHEN json_extract(effective_json,'$.soft_token_budget') IS NULL THEN 'not_configured'
            WHEN usage.total_tokens IS NULL THEN 'unknown'
            WHEN usage.total_tokens > json_extract(effective_json,'$.soft_token_budget') THEN 'exceeded'
            WHEN usage.total_tokens = json_extract(effective_json,'$.soft_token_budget') THEN 'reached'
            ELSE 'within_budget' END),
    'resources',json((SELECT json_object('cpu_usec',cpu_usec,'cgroup_memory_peak',json_extract(runs.process_json,'$.exit.resources.cgroup_memory_peak'),
        'pids_peak',peak_processes,'wall_ms',wall_ms,'quality',quality) FROM run_usage WHERE run_id=runs.id))) FROM runs
    JOIN nodes ON nodes.id=runs.node_id
    JOIN executions ON executions.id=nodes.execution_id
    LEFT JOIN sessions root ON root.run_id=runs.id AND root.parent_id IS NULL
    LEFT JOIN turn_usage usage ON usage.turn_id=(SELECT stats.turn_id FROM turn_usage stats JOIN turns t ON t.id=stats.turn_id
        WHERE t.session_id=root.id ORDER BY stats.total_tokens DESC,t.rowid DESC LIMIT 1)";
const SESSION_QUERY: &str = "SELECT json_object('id',id,'run_id',run_id,'provider',provider_key,
    'provider_thread_id',provider_thread_id,'state',state,'effective_model',json_extract(capability_json,'$.effective_model'),'thread_total_tokens',
    (SELECT MAX(u.total_tokens) FROM turn_usage u JOIN turns t ON t.id=u.turn_id WHERE t.session_id=sessions.id))
    FROM sessions WHERE id=?1";

const TURN_QUERY: &str = "
    SELECT json_object('id',turns.id,'session_id',turns.session_id,'provider_turn_id',turns.provider_turn_id,
      'state',turns.state,'created_ms',turns.created_ms,'finished_ms',turns.finished_ms,
      'thread_total_tokens',u.total_tokens,
      'usage',json(CASE WHEN u.turn_id IS NULL OR (prior.id IS NOT NULL AND previous.turn_id IS NULL) OR
                                 u.total_tokens < previous.total_tokens THEN NULL
         ELSE json_object(
         'input_tokens',CASE WHEN prior.id IS NULL THEN u.input_tokens WHEN u.input_tokens>=previous.input_tokens THEN u.input_tokens-previous.input_tokens END,
         'output_tokens',CASE WHEN prior.id IS NULL THEN u.output_tokens WHEN u.output_tokens>=previous.output_tokens THEN u.output_tokens-previous.output_tokens END,
         'cached_input_tokens',CASE WHEN prior.id IS NULL THEN u.cached_input_tokens WHEN u.cached_input_tokens>=previous.cached_input_tokens THEN u.cached_input_tokens-previous.cached_input_tokens END,
         'reasoning_tokens',CASE WHEN prior.id IS NULL THEN u.reasoning_tokens WHEN u.reasoning_tokens>=previous.reasoning_tokens THEN u.reasoning_tokens-previous.reasoning_tokens END,
         'total_tokens',u.total_tokens-COALESCE(previous.total_tokens,0),
         'quality',CASE WHEN previous.quality IS NULL OR previous.quality=u.quality THEN u.quality ELSE 'estimated' END) END))
    FROM turns
    LEFT JOIN turn_usage u ON u.turn_id=turns.id
    LEFT JOIN turns prior ON prior.id=(SELECT earlier.id FROM turns earlier
      WHERE earlier.session_id=turns.session_id AND earlier.rowid<turns.rowid ORDER BY earlier.rowid DESC LIMIT 1)
    LEFT JOIN turn_usage previous ON previous.turn_id=prior.id";

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn budget_preserves_natural_completion_and_provider_failure() {
        let (turn, completed) = Outcome::turn_end(TurnStatus::Completed, false, true);
        assert_eq!(turn, "completed");
        assert!(matches!(completed, Outcome::CompletedAtTokenBudget));
        assert_eq!(completed.states(), ("completed", "succeeded"));
        let (turn, interrupted) = Outcome::turn_end(TurnStatus::Interrupted, false, true);
        assert_eq!(turn, "interrupted");
        assert_eq!(interrupted.reason(), Some("soft_token_budget_reached"));
        let (_, cancelled) = Outcome::turn_end(TurnStatus::Interrupted, true, true);
        assert_eq!(cancelled.states(), ("cancelled", "cancelled"));
        let (_, failed) = Outcome::turn_end(TurnStatus::Failed, false, true);
        assert_eq!(failed.reason(), Some("provider_turn_failed"));
    }

    #[test]
    fn cumulative_usage_projects_each_turn_without_double_counting_or_guessing() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE turns(id TEXT PRIMARY KEY,session_id TEXT,provider_turn_id TEXT,state TEXT,created_ms INT,finished_ms INT);
            CREATE TABLE turn_usage(turn_id TEXT PRIMARY KEY,input_tokens INT,cached_input_tokens INT,output_tokens INT,reasoning_tokens INT,
                total_tokens INT,quality TEXT,updated_ms INT);
            INSERT INTO turns VALUES ('a','thread',NULL,'completed',10,10),('b','thread',NULL,'completed',9,10),
                ('c','thread',NULL,'completed',10,10),('d','thread',NULL,'completed',10,10);
        ")?;
        let tx = db.transaction()?;
        for (turn, input, output) in [
            ("a", 12, 8),
            ("b", 28, 12),
            ("b", 14, 10),
            ("b", 28, 12),
            ("d", 50, 20),
        ] {
            usage_update(
                &tx,
                turn,
                &json!({"total":{"inputTokens":input,"outputTokens":output,"totalTokens":input+output}}),
            )?;
        }
        tx.commit()?;
        let read = |id: &str| -> Result<Value> {
            let raw: String =
                db.query_row(&format!("{TURN_QUERY} WHERE turns.id=?1"), [id], |r| {
                    r.get(0)
                })?;
            Ok(serde_json::from_str(&raw)?)
        };
        assert_eq!(read("a")?["usage"]["total_tokens"], 20);
        let b = read("b")?;
        assert_eq!(b["thread_total_tokens"], 40);
        assert_eq!(b["usage"]["total_tokens"], 20);
        assert_eq!(b["usage"]["input_tokens"], 16);
        assert_eq!(b["usage"]["output_tokens"], 4);
        let d = read("d")?;
        assert_eq!(d["thread_total_tokens"], 70);
        assert!(d["usage"].is_null());
        Ok(())
    }
}

#[cfg(feature = "runtime-fixture")]
pub use fixture::FixtureHost;
#[cfg(feature = "runtime-fixture")]
#[path = "runner_fixture.rs"]
mod fixture;

#[path = "codex_launcher.rs"]
pub(super) mod codex_launcher;
