use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::Read;
use wmcterm_orchestration::call;

fn rpc(method: &str, params: Value) -> Result<Value> {
    call(method, params).map_err(|error| anyhow!(error))
}

fn definition_source(path: &str) -> Result<String> {
    let file = std::fs::File::open(path)?;
    let max = wmcterm_orchestration::workflow::MAX_SOURCE;
    let meta = file.metadata()?;
    anyhow::ensure!(
        meta.is_file() && meta.len() <= max as u64,
        "TOML definition must be a regular file up to 256 KiB"
    );
    let mut text = String::new();
    file.take(max as u64 + 1).read_to_string(&mut text)?;
    anyhow::ensure!(text.len() <= max, "TOML definition exceeds 256 KiB");
    Ok(text)
}

pub fn run(scope: &str, args: Vec<String>) -> Result<()> {
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let key = uuid::Uuid::new_v4();
    let result = match (scope, args.as_slice()) {
        ("service", ["start"]) => {
            let current = std::env::current_exe()?;
            let sibling = current.with_file_name("wmctermd");
            let program = if sibling.is_file() {
                sibling.into_os_string()
            } else {
                "wmctermd".into()
            };
            let mut child = std::process::Command::new(program)
                .arg("run")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .spawn()?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Ok(status) = rpc("service.status", json!({})) {
                    break status;
                }
                if child.try_wait()?.is_some() {
                    bail!("wmctermd exited before becoming ready");
                }
                if std::time::Instant::now() >= deadline {
                    bail!("wmctermd did not become ready within five seconds")
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        ("service", ["status"]) => rpc("service.status", json!({}))?,
        ("service", ["diagnostics"]) => rpc("service.diagnostics", json!({}))?,
        ("service", ["capabilities"]) => rpc("service.hello", json!({}))?,
        ("service", [action @ ("stop" | "drain")]) => {
            let status = rpc("service.status", json!({}))?;
            let result = rpc(
                "service.stop",
                json!({"instance_id":status["instance_id"],"mode":"drain","request_nonce":key}),
            )?;
            if *action == "drain" {
                let endpoint = wmcterm_orchestration::data_dir()?.join("daemon.sock");
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(80);
                loop {
                    match std::fs::symlink_metadata(&endpoint) {
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                        Err(error) => return Err(error.into()),
                        Ok(_) => {}
                    }
                    anyhow::ensure!(
                        std::time::Instant::now() < deadline,
                        "daemon drain deadline exceeded"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            result
        }
        ("project", ["register", path]) | ("project", ["register", path, _]) => {
            let path = std::fs::canonicalize(path)?;
            let name = args
                .get(2)
                .copied()
                .or_else(|| path.file_name().and_then(|name| name.to_str()))
                .unwrap_or("Project");
            rpc(
                "project.register",
                json!({"path":path,"name":name,"idempotency_key":key}),
            )?
        }
        ("project", ["list"]) => rpc("project.list", json!({}))?,
        ("project", ["get", id]) => rpc("project.get", json!({"project_id":id}))?,
        ("project", [action @ ("pause" | "resume" | "archive"), id, revision]) => {
            let method = if *action == "archive" {
                "project.archive"
            } else {
                "project.update"
            };
            rpc(
                method,
                json!({"project_id":id,"expected_revision":revision.parse::<i64>()?,
                "state":if *action=="pause" {"paused"} else {"enabled"},"idempotency_key":key}),
            )?
        }
        ("worktree", ["list"]) => rpc("worktree.list", json!({}))?,
        ("worktree", ["list", project]) => rpc("worktree.list", json!({"project_id":project}))?,
        ("worktree", ["get", id]) => rpc("worktree.get", json!({"worktree_id":id}))?,
        ("worktree", ["create", id, revision, ..]) if args.len() <= 4 => {
            let mut params = json!({"project_id":id,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key});
            if let Some(base) = args.get(3) {
                params["base_ref"] = (*base).into();
            }
            let result = rpc("worktree.create", params)?;
            rpc(
                "operation.get",
                json!({"operation_id":result["operation_id"]}),
            )?
        }
        ("worktree", ["remove", id, revision]) => {
            let result = rpc(
                "worktree.remove",
                json!({"worktree_id":id,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
            )?;
            rpc(
                "operation.get",
                json!({"operation_id":result["operation_id"]}),
            )?
        }
        ("scheduler", ["status"]) => rpc("scheduler.status", json!({}))?,
        ("scheduler", [action @ ("pause" | "resume"), revision]) => rpc(
            &format!("scheduler.{action}"),
            json!({"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("agent-definition", ["publish", project, revision, file]) => {
            let metadata = std::fs::metadata(file)?;
            anyhow::ensure!(
                metadata.is_file() && metadata.len() <= 128 * 1024,
                "agent definition must be a regular JSON file up to 128 KiB"
            );
            let mut input: Value = serde_json::from_slice(&std::fs::read(file)?)?;
            let object = input
                .as_object_mut()
                .ok_or_else(|| anyhow!("agent definition payload must be an object"))?;
            object.insert("project_id".into(), json!(project));
            object.insert("expected_revision".into(), json!(revision.parse::<i64>()?));
            object.insert("idempotency_key".into(), json!(key));
            rpc("agent_definition.publish", input)?
        }
        ("agent-definition", ["publish-toml", project, revision, file]) => rpc(
            "agent_definition.publish",
            json!({"project_id":project,"expected_revision":revision.parse::<i64>()?,
                "toml":definition_source(file)?,"idempotency_key":key}),
        )?,
        ("test-recipe", ["publish", project, file]) => rpc(
            "test_recipe.publish",
            json!({"project_id":project,"definition":serde_json::from_str::<Value>(&definition_source(file)?)?,
                "idempotency_key":key}),
        )?,
        ("test-recipe", ["list", project, page @ ..]) if page.len() <= 1 => rpc(
            "test_recipe.list",
            json!({"project_id":project,"page_token":page.first()}),
        )?,
        ("test-recipe", ["get", project, reference]) => rpc(
            "test_recipe.get",
            json!({"project_id":project,"reference":reference}),
        )?,
        ("workflow", ["templates"]) => rpc("workflow.templates", json!({}))?,
        ("workflow", ["validate", project, file]) => rpc(
            "workflow.validate",
            json!({"project_id":project,"toml":definition_source(file)?}),
        )?,
        (
            "workflow",
            [
                method @ ("publish" | "publish-template"),
                project,
                revision,
                source,
            ],
        ) => {
            let mut params = json!({"project_id":project,"expected_revision":revision.parse::<i64>()?,
                "idempotency_key":key});
            if *method == "publish-template" {
                params["template"] = (*source).into();
            } else {
                params["toml"] = definition_source(source)?.into();
            }
            rpc("workflow.publish", params)?
        }
        ("workflow", ["get", id]) => rpc("workflow.get", json!({"revision_id":id}))?,
        ("workflow", ["list", project, ..]) if args.len() <= 3 => {
            let mut params = json!({"project_id":project});
            if let Some(after) = args.get(2) {
                params["page_token"] = (*after).into();
            }
            rpc("workflow.list", params)?
        }
        ("workflow", ["revoke", project, id, revision]) => rpc(
            "workflow.revoke",
            json!({"project_id":project,"revision_id":id,"expected_revision":revision.parse::<i64>()?,
                "idempotency_key":key}),
        )?,
        ("agent-definition", ["get", revision]) => {
            rpc("agent_definition.get", json!({"revision_id":revision}))?
        }
        ("agent-definition", ["list", project]) => {
            rpc("agent_definition.list", json!({"project_id":project}))?
        }
        ("workflow", ["enqueue", task, revision, workflow, file]) => rpc(
            "task.enqueue",
            json!({"task_id":task,"expected_revision":revision.parse::<i64>()?,
                "workflow_revision_id":workflow,"inputs":serde_json::from_str::<Value>(&definition_source(file)?)?,
                "idempotency_key":key}),
        )?,
        ("workflow", ["retry", task, parent, revision, workflow, file]) => rpc(
            "task.retry",
            json!({"task_id":task,"parent_execution_id":parent,"expected_revision":revision.parse::<i64>()?,
                "workflow_revision_id":workflow,"inputs":serde_json::from_str::<Value>(&definition_source(file)?)?,
                "idempotency_key":key}),
        )?,
        (
            "workflow",
            [
                action @ ("retry-select" | "retry-preview"),
                task,
                prior,
                revision,
                workflow,
                file,
                nodes @ ..,
            ],
        ) if !nodes.is_empty() => rpc(
            if *action == "retry-preview" {
                "task.retry.preview"
            } else {
                "task.retry"
            },
            json!({"task_id":task,"parent_execution_id":prior,"expected_revision":revision.parse::<i64>()?,
                "workflow_revision_id":workflow,"inputs":serde_json::from_str::<Value>(&definition_source(file)?)?,
                "selected_nodes":nodes,"idempotency_key":key}),
        )?,
        ("schedule", ["create", project, workflow, interval, first_due, file]) => rpc(
            "schedule.create",
            json!({"project_id":project,"workflow_revision_id":workflow,"interval_ms":interval.parse::<i64>()?,
                "first_due_ms":first_due.parse::<i64>()?,"inputs":serde_json::from_str::<Value>(&definition_source(file)?)?,
                "idempotency_key":key}),
        )?,
        ("schedule", ["update", id, revision, file]) => {
            let mut params: Value = serde_json::from_str(&definition_source(file)?)?;
            let object = params
                .as_object_mut()
                .ok_or_else(|| anyhow!("expected schedule patch object"))?;
            object.insert("schedule_id".into(), json!(id));
            object.insert("expected_revision".into(), json!(revision.parse::<i64>()?));
            object.insert("idempotency_key".into(), json!(key));
            rpc("schedule.update", params)?
        }
        ("schedule", ["get", id]) => rpc("schedule.get", json!({"schedule_id":id}))?,
        ("schedule", ["list", project, ..]) if args.len() <= 3 => {
            let mut params = json!({"project_id":project});
            if let Some(page) = args.get(2) {
                params["page_token"] = json!(page);
            }
            rpc("schedule.list", params)?
        }
        ("schedule", [action @ ("pause" | "resume" | "disable"), id, revision]) => rpc(
            &format!("schedule.{action}"),
            json!({"schedule_id":id,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("gate", ["get", node]) => rpc("gate.get", json!({"node_id":node}))?,
        ("gate", ["resolve", node, execution, revision, decision, review @ ..])
            if review.len() <= 1 =>
        {
            rpc(
                "gate.resolve",
                json!({"node_id":node,"execution_id":execution,"expected_revision":revision.parse::<i64>()?,
                "decision":decision,"expected_review_revision":review.first().map(|value|value.parse::<i64>()).transpose()?,"idempotency_key":key}),
            )?
        }
        ("task", ["create", project, title, spec]) => rpc(
            "task.create",
            json!({"project_id":project,"title":title,"spec":spec,"idempotency_key":key}),
        )?,
        ("task", ["retry", task, execution, revision, agent]) => rpc(
            "task.retry",
            json!({"task_id":task,"parent_execution_id":execution,"expected_revision":revision.parse::<i64>()?,
                "agent_revision_id":agent,"idempotency_key":key}),
        )?,
        ("task", ["create", project, worktree, title, spec]) => rpc(
            "task.create",
            json!({
            "project_id":project,"requested_worktree_id":worktree,"title":title,"spec":spec,"idempotency_key":key}),
        )?,
        ("task", ["enqueue", task, revision, agent]) => rpc(
            "task.enqueue",
            json!({
            "task_id":task,"expected_revision":revision.parse::<i64>()?,"agent_revision_id":agent,"idempotency_key":key}),
        )?,
        ("task", ["get", id]) => rpc("task.get", json!({"task_id":id}))?,
        ("task", ["list", project]) => rpc("task.list", json!({"project_id":project}))?,
        ("task", ["cancel", task, execution, revision]) => rpc(
            "task.cancel",
            json!({
            "task_id":task,"execution_id":execution,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("integration", ["edit", execution, node, revision]) => rpc(
            "integration.edit.begin",
            json!({"execution_id":execution,"node_id":node,
                "expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        (
            "integration",
            [
                action @ ("submit" | "cancel"),
                execution,
                node,
                revision,
                edit,
            ],
        ) => rpc(
            if *action == "submit" {
                "integration.edit.submit"
            } else {
                "integration.edit.cancel"
            },
            json!({"execution_id":execution,"node_id":node,"edit_id":edit,
                "expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("node", [action @ ("pause" | "resume"), execution, node, revision]) => rpc(
            if *action == "pause" {
                "node.pause"
            } else {
                "node.resume"
            },
            json!({"execution_id":execution,"node_id":node,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("execution", [action @ ("pause" | "resume"), id, revision]) => rpc(
            &format!("execution.{action}"),
            json!({"execution_id":id,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("artifact", ["list", execution, page @ ..]) if page.len() <= 1 => rpc(
            "artifact.list",
            json!({"execution_id":execution,"page_token":page.first()}),
        )?,
        ("artifact", ["get", execution, node, name]) => rpc(
            "artifact.get",
            json!({"execution_id":execution,"node_id":node,"name":name}),
        )?,
        ("artifact", ["get", execution, node, name, offset]) => rpc(
            "artifact.get",
            json!({"execution_id":execution,"node_id":node,"name":name,"offset":offset.parse::<u64>()?}),
        )?,
        ("execution", ["list", task, options @ ..]) => {
            let mut params = json!({"task_id":task});
            let mut options = options.iter();
            while let Some(flag) = options.next() {
                let option = options
                    .next()
                    .context("missing execution history option value")?;
                match *flag {
                    "--state" => params["state"] = json!(option),
                    "--before" => params["before"] = json!(option.parse::<i64>()?),
                    "--limit" => params["limit"] = json!(option.parse::<i64>()?),
                    _ => bail!("unknown execution list option {flag}"),
                }
            }
            rpc("execution.list", params)?
        }
        ("execution", ["get", id]) => rpc("execution.get", json!({"execution_id":id}))?,
        ("run", ["continue", id, session, revision, text]) => rpc(
            "run.continue",
            json!({"run_id":id,"session_id":session,"expected_revision":revision.parse::<i64>()?,
            "text":text,"idempotency_key":key}),
        )?,
        ("run", ["interrupt", id, session, revision, turn]) => rpc(
            "run.interrupt",
            json!({"run_id":id,"session_id":session,"expected_revision":revision.parse::<i64>()?,
            "active_turn_id":turn,"idempotency_key":key}),
        )?,
        ("run", ["finish", id, session, revision]) => rpc(
            "run.finish",
            json!({"run_id":id,"session_id":session,"expected_revision":revision.parse::<i64>()?,"idempotency_key":key}),
        )?,
        ("run", ["diagnose", id]) => rpc("run.diagnose", json!({"run_id":id}))?,
        ("run", ["reconcile", id, rev, note]) => rpc(
            "run.reconcile",
            json!({"run_id":id,"expected_revision":rev.parse::<i64>()?,"operator_note":note,
                "decision":"release_for_retry","idempotency_key":key}),
        )?,
        ("run", ["transcript", id]) => rpc("run.transcript", json!({"run_id":id}))?,
        ("run", ["get", id]) => rpc("run.get", json!({"run_id":id}))?,
        ("run", ["list", node]) => rpc("run.list", json!({"node_id":node}))?,
        ("session", ["get", id]) => rpc("session.get", json!({"session_id":id}))?,
        ("turn", ["get", id]) => rpc("turn.get", json!({"turn_id":id}))?,
        ("turn", ["list", session]) => rpc("turn.list", json!({"session_id":session}))?,
        ("request", ["list", run]) => rpc("request.list", json!({"run_id":run}))?,
        ("request", ["allow-once", id, revision]) => rpc(
            "request.reply",
            json!({"request_id":id,"expected_revision":revision.parse::<i64>()?,
                "decision":"allow_once","idempotency_key":key}),
        )?,
        ("request", ["reply", id, revision, file]) => {
            let meta = std::fs::metadata(file)?;
            anyhow::ensure!(
                meta.is_file() && meta.len() <= 24 * 1024,
                "answer file must be a regular JSON file up to 24 KiB"
            );
            let answers: Value = serde_json::from_slice(&std::fs::read(file)?)?;
            rpc(
                "request.reply",
                json!({"request_id":id,"expected_revision":revision.parse::<i64>()?,
                "decision":"answers","answers":answers,"idempotency_key":key}),
            )?
        }
        ("request", [action @ ("reply" | "cancel"), id, revision]) => rpc(
            &format!("request.{action}"),
            json!({"request_id":id,"expected_revision":revision.parse::<i64>()?,"decision":"decline","idempotency_key":key}),
        )?,
        ("operation", ["get", id]) => rpc("operation.get", json!({"operation_id":id}))?,
        (
            "diff",
            ["snapshot", execution, mode] | ["snapshot", execution, mode, "--include-untracked"],
        ) => rpc(
            "diff.snapshot",
            json!({
                "execution_id":execution,"comparison":mode,"include_untracked":args.len()==4,"idempotency_key":key
            }),
        )?,
        ("review", ["start", execution, snapshot, revision, agent]) => rpc(
            "review.start",
            json!({
                "execution_id":execution,"snapshot_id":snapshot,"expected_revision":revision.parse::<i64>()?,
                "agent_revision_id":agent,"idempotency_key":key
            }),
        )?,
        ("review", ["list", execution]) => rpc("review.list", json!({"execution_id":execution}))?,
        ("review", ["get", review]) => rpc("review.get", json!({"review_id":review}))?,
        ("review", ["decision", id]) => rpc("review.decision", json!({"decision_id":id}))?,
        (
            "review",
            [
                "decide",
                review,
                execution,
                snapshot,
                revision,
                execution_revision,
                decision,
                note,
            ],
        ) => rpc(
            "review.decide",
            json!({
                "review_id":review,"execution_id":execution,"snapshot_id":snapshot,"expected_revision":revision.parse::<i64>()?,
                "expected_execution_revision":execution_revision.parse::<i64>()?,"decision":decision,"note":note,"idempotency_key":key
            }),
        )?,
        ("diff", ["get", snapshot]) => rpc("diff.get", json!({"snapshot_id":snapshot}))?,
        ("diff", ["list", execution]) => rpc("diff.list", json!({"execution_id":execution}))?,
        ("diff", ["untracked", snapshot] | ["untracked", snapshot, _]) => rpc(
            "diff.untracked",
            json!({"snapshot_id":snapshot,
                "offset":args.get(2).map(|s|s.parse::<u64>()).transpose()?.unwrap_or(0)
            }),
        )?,
        ("diff", ["comments", snapshot, file]) => rpc(
            "diff.comment.list",
            json!({"snapshot_id":snapshot,"file_id":file.parse::<i64>()?}),
        )?,
        ("diff", ["comment", snapshot, file, body]) => rpc(
            "diff.comment.add",
            json!({"snapshot_id":snapshot,
                "file_id":file.parse::<i64>()?,"body":body,"idempotency_key":key
            }),
        )?,
        ("diff", ["comment", snapshot, file, side, line, body]) => rpc(
            "diff.comment.add",
            json!({"snapshot_id":snapshot,
                "file_id":file.parse::<i64>()?,"side":side,"line":line.parse::<i64>()?,"body":body,"idempotency_key":key
            }),
        )?,
        ("diff", ["comment-edit", snapshot, file, comment, revision, body]) => rpc(
            "diff.comment.update",
            json!({"snapshot_id":snapshot,
                "file_id":file.parse::<i64>()?,"comment_id":comment,"expected_revision":revision.parse::<i64>()?,"body":body,"idempotency_key":key
            }),
        )?,
        (
            "diff",
            [
                action @ ("comment-resolve" | "comment-reopen"),
                snapshot,
                file,
                comment,
                revision,
            ],
        ) => rpc(
            "diff.comment.update",
            json!({"snapshot_id":snapshot,
                "file_id":file.parse::<i64>()?,"comment_id":comment,"expected_revision":revision.parse::<i64>()?,
                "resolved":*action == "comment-resolve","idempotency_key":key
            }),
        )?,
        ("diff", ["page", snapshot] | ["page", snapshot, _]) => rpc(
            "diff.page",
            json!({"snapshot_id":snapshot,
                "after_file_id":args.get(2).map(|s|s.parse::<i64>()).transpose()?.unwrap_or(0)
            }),
        )?,
        ("diff", ["file", snapshot, file] | ["file", snapshot, file, _]) => rpc(
            "diff.file",
            json!({"snapshot_id":snapshot,
                "file_id":file.parse::<i64>()?,"offset":args.get(3).map(|s|s.parse::<u64>()).transpose()?.unwrap_or(0)
            }),
        )?,
        _ => bail!("invalid orchestration command; see wmcterm --help"),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    if scope == "worktree"
        && matches!(args.first(), Some(&"create" | &"remove"))
        && result["state"] != "done"
    {
        bail!("worktree operation did not complete");
    }
    Ok(())
}
