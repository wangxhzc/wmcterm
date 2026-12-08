use crate::{
    scheduler::{Dispatch, Scheduler},
    service::Service,
    store,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::BufReader;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;
use wmcterm_orchestration::{Request, Response, RpcError, read_frame, write_frame};

pub fn run(dispatch: Dispatch) -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    let root = wmcterm_orchestration::data_dir()?;
    private_directory(&root, uid)?;
    let root = fs::canonicalize(root)?;
    let lock = lock_directory(&root, uid)?;
    ensure!(
        !dispatch.production() || !crate::maintenance::restore_requires_readmission(&root)?,
        "restore requires operator acknowledgement before production launch"
    );
    // Git inherits the lock. After a daemon crash the next instance waits for
    // the old Git command to exit before inspecting its operation.
    ensure!(
        unsafe { libc::fcntl(lock.as_raw_fd(), libc::F_SETFD, 0) } == 0,
        "cannot make daemon lock inheritable"
    );

    serve(root, uid, dispatch)
}

pub(super) fn lock_directory(root: &std::path::Path, uid: u32) -> Result<fs::File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(root.join("daemon.lock"))?;
    let meta = lock.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.nlink() == 1,
        "invalid daemon lock"
    );
    lock.try_lock()
        .context("wmctermd data directory is already in use")?;
    Ok(lock)
}

fn serve(root: std::path::PathBuf, uid: u32, dispatch: Dispatch) -> Result<()> {
    private_directory(&root.join("worktrees"), uid)?;
    let epoch = Uuid::new_v4().to_string();
    for file in ["state.db", "state.db-wal", "state.db-shm"] {
        let path = root.join(file);
        if let Ok(meta) = fs::symlink_metadata(path) {
            ensure!(
                meta.is_file() && meta.uid() == uid && meta.nlink() == 1,
                "unsafe database file"
            );
        }
    }
    let db = store::open(&root.join("state.db"), &epoch)?;
    if dispatch.single_run() {
        db.execute_batch(ONLINE_TRIAL_LIMITS)?;
    }
    let mut service = Service {
        db,
        epoch,
        root: root.clone(),
        stop: false,
        fixture_provider: dispatch.fixture_provider(),
        production_dispatch: dispatch.production(),
        production_dispatch_fault: false,
    };
    service.recover()?;
    crate::workflow_integration::recover(&mut service.db)?;
    crate::diff::recover(&mut service)?;
    dispatch.recover_scopes(&service.db, &service.epoch)?;
    crate::review::cleanup_closed_checkouts(&service)?;

    let endpoint = root.join("daemon.sock");
    if let Ok(meta) = fs::symlink_metadata(&endpoint) {
        ensure!(
            meta.file_type().is_socket() && meta.uid() == uid,
            "refusing to replace a foreign socket path"
        );
        fs::remove_file(&endpoint)?;
    }
    let listener = UnixListener::bind(&endpoint).context("bind daemon socket")?;
    fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    let service = Arc::new(Mutex::new(service));
    let (wakeup, events) = std::sync::mpsc::sync_channel(1);
    let integration = (dispatch.scheduler_provider().is_some() && !dispatch.single_run())
        .then(|| crate::workflow_integration::start(Arc::clone(&service)));
    let scheduler = Scheduler::start(Arc::clone(&service), dispatch, events);
    let diff = crate::diff::start(Arc::clone(&service));
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();
    let mut next_prune = Instant::now();
    loop {
        if service.lock().unwrap().stop {
            break;
        }
        if Instant::now() >= next_prune {
            next_prune = Instant::now() + Duration::from_secs(60);
            let mut state = service.lock().unwrap();
            if let Err(error) = crate::workflow_files::prune(&state.db, store::now()) {
                crate::runner::log_runtime_error("workflow_file_prune", None, &error);
            }
            if let Err(error) = crate::diff::prune(&mut state.db, store::now()) {
                crate::runner::log_runtime_error("prune_diff", None, &error);
            }
            if let Err(error) = store::prune_transcript(&mut state.db, store::now()) {
                crate::runner::log_runtime_error("prune_transcript", None, &error);
            }
        }
        workers.retain(|handle| !handle.is_finished());
        match listener.accept() {
            Ok((stream, _)) if workers.len() < 16 && peer_uid(&stream) == Some(uid) => {
                let service = Arc::clone(&service);
                let wakeup = wakeup.clone();
                workers.push(thread::spawn(move || {
                    let _ = handle(stream, service);
                    let _ = wakeup.try_send(());
                }));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(error) => return Err(error.into()),
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
    let _ = wakeup.try_send(());
    scheduler
        .join()
        .map_err(|_| anyhow::anyhow!("scheduler thread panicked"))?;
    diff.join()
        .map_err(|_| anyhow::anyhow!("Diff worker panicked"))?;
    if let Some(integration) = integration {
        integration
            .join()
            .map_err(|_| anyhow::anyhow!("Integration worker panicked"))?;
    }
    drop(listener);
    fs::remove_file(endpoint)?;
    Ok(())
}

pub(super) fn private_directory(path: &std::path::Path, uid: u32) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "daemon directories must be private and owned by the current user"
    );
    Ok(())
}

fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let code = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (code == 0 && len as usize == std::mem::size_of::<libc::ucred>()).then_some(credentials.uid)
}

fn handle(mut stream: UnixStream, service: Arc<Mutex<Service>>) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let hello: Request = serde_json::from_slice(&read_frame(&mut reader)?)?;
    let namespace = hello.params["client"]["namespace"].as_str().unwrap_or("");
    let accepted = hello.method == "service.hello"
        && hello.jsonrpc == "2.0"
        && !hello.id.is_empty()
        && hello.id.len() <= 64
        && hello.params["protocol"]["major"] == 1
        && !namespace.is_empty()
        && namespace.len() <= 128;
    let result = if accepted {
        service
            .lock()
            .unwrap()
            .dispatch(namespace, "service.hello", &hello.params)
    } else {
        Err(anyhow::anyhow!("incompatible_protocol"))
    };
    respond(&mut stream, hello.id, result)?;
    if !accepted {
        return Ok(());
    }
    let request: Request = serde_json::from_slice(&read_frame(&mut reader)?)?;
    let result = if request.jsonrpc == "2.0"
        && !request.id.is_empty()
        && request.id.len() <= 64
        && (request.params.is_object() || request.params == Value::Null)
    {
        let mut service = service.lock().unwrap();
        if service.stop {
            Err(anyhow::anyhow!("invalid_state: daemon is stopping"))
        } else {
            let result = service.dispatch(namespace, &request.method, &request.params);
            if service.production_dispatch && result.as_ref().is_err_and(store::is_storage_error) {
                service.production_dispatch_fault = true;
            }
            result
        }
    } else {
        Err(anyhow::anyhow!("invalid_request"))
    };
    respond(&mut stream, request.id, result)
}

fn respond(stream: &mut UnixStream, id: String, result: Result<Value>) -> Result<()> {
    let (result, error) = match result {
        Ok(result) => (Some(result), None),
        Err(error) => {
            let message = error.to_string();
            let (code, name) = match message.as_str() {
                "invalid_request" => (-32600, "invalid_request"),
                "method_not_found" => (-32601, "method_not_found"),
                "incompatible_protocol" => (-32010, "incompatible_protocol"),
                "revision_conflict" => (-32013, "revision_conflict"),
                "idempotency_conflict" => (-32014, "idempotency_conflict"),
                "cursor_expired" => (-32018, "cursor_expired"),
                "ambiguous_external_effect" => (-32019, "ambiguous_external_effect"),
                message if message.starts_with("invalid_state") => (-32015, "invalid_state"),
                _ if error
                    .downcast_ref::<rusqlite::Error>()
                    .is_some_and(|e| matches!(e, rusqlite::Error::QueryReturnedNoRows)) =>
                {
                    (-32012, "not_found")
                }
                _ if error.downcast_ref::<rusqlite::Error>().is_some() => {
                    (-32021, "storage_unavailable")
                }
                _ => (-32602, "invalid_params"),
            };
            (
                None,
                Some(RpcError {
                    code,
                    message,
                    data: json!({"name":name,"retryable":false}),
                }),
            )
        }
    };
    write_frame(
        stream,
        &Response {
            jsonrpc: "2.0".into(),
            id,
            result,
            error,
        },
    )?;
    Ok(())
}

const ONLINE_TRIAL_LIMITS: &str = "CREATE TEMP TRIGGER one_trial_task BEFORE INSERT ON tasks
            WHEN EXISTS(SELECT 1 FROM tasks) BEGIN SELECT RAISE(ABORT,'one online trial Task'); END;
            CREATE TEMP TRIGGER one_trial_execution BEFORE INSERT ON executions
            WHEN EXISTS(SELECT 1 FROM executions) BEGIN SELECT RAISE(ABORT,'one online trial Execution'); END;
            CREATE TEMP TRIGGER one_trial_run BEFORE INSERT ON runs
            WHEN EXISTS(SELECT 1 FROM runs) BEGIN SELECT RAISE(ABORT,'one online trial Run'); END;
            CREATE TEMP TRIGGER one_trial_turn BEFORE INSERT ON turns
            WHEN EXISTS(SELECT 1 FROM turns) BEGIN SELECT RAISE(ABORT,'one online trial Turn'); END;";

#[cfg(test)]
mod online_trial_tests {
    use super::ONLINE_TRIAL_LIMITS;
    use rusqlite::{Connection, ErrorCode};

    #[test]
    fn single_trial_cannot_insert_a_second_task_execution_run_or_turn() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        let tables = ["tasks", "executions", "runs", "turns"];
        for table in tables {
            db.execute(&format!("CREATE TABLE {table}(id TEXT PRIMARY KEY)"), [])?;
        }
        db.execute_batch(ONLINE_TRIAL_LIMITS)?;
        for table in tables {
            let insert = format!("INSERT INTO {table} VALUES(?1)");
            assert_eq!(db.execute(&insert, ["first"])?, 1);
            assert_eq!(
                db.execute(&insert, ["second"])
                    .unwrap_err()
                    .sqlite_error_code(),
                Some(ErrorCode::ConstraintViolation)
            );
        }
        Ok(())
    }
}
