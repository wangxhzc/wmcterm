use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};
use wmcterm_orchestration::call;

fn rpc(method: &str, params: Value) -> Result<Value> {
    call(method, params).map_err(|error| anyhow!(error))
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
        ("service", ["stop"]) => {
            let status = rpc("service.status", json!({}))?;
            rpc(
                "service.stop",
                json!({"instance_id":status["instance_id"],"mode":"drain","request_nonce":key}),
            )?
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
        ("operation", ["get", id]) => rpc("operation.get", json!({"operation_id":id}))?,
        _ => bail!("invalid orchestration command; see wmcterm --help"),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    if matches!(args.first(), Some(&"create" | &"remove")) && result["state"] != "done" {
        bail!("worktree operation did not complete");
    }
    Ok(())
}
