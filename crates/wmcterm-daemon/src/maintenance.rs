//! Offline, same-host backup and restore. The daemon lock fences Git and SQLite
//! while the operator snapshots or installs a database.
use crate::{server, store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    schema: i64,
    version: String,
    created_ms: i64,
    database_bytes: u64,
    database_sha256: String,
    data_root_unix_bytes: Vec<u8>,
    excluded: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gui_config_sha256: Option<String>,
}

fn owned_file(path: &Path, forbidden_mode: u32) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file()
            && meta.uid() == unsafe { libc::geteuid() }
            && meta.nlink() == 1
            && meta.mode() & forbidden_mode == 0,
        "expected an owned regular file with safe permissions"
    );
    Ok(file)
}

fn private_file(path: &Path) -> Result<File> {
    owned_file(path, 0o077)
}

fn publish(from: &Path, to: &Path) -> Result<()> {
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    ensure!(
        result == 0,
        "publish maintenance data: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

fn new_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?)
}

fn checksum(file: &mut File) -> Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut bytes = 0_u64;
    let mut buffer = [0; 65536];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        hash.update(&buffer[..read]);
    }
    Ok((bytes, format!("{:x}", hash.finalize())))
}

struct Staging(PathBuf);

impl Staging {
    fn new(parent: &Path) -> Result<Self> {
        let path = parent.join(format!(".wmcterm-maintenance-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source_db(path: &Path) -> Result<Connection> {
    owned_file(path, 0).context("database source is unsafe")?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match owned_file(Path::new(&sidecar), 0) {
            Ok(_) => {}
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?)
}

fn integrity(db: &Connection) -> Result<i64> {
    db.execute_batch("PRAGMA trusted_schema=OFF")?;
    let result: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0))?;
    ensure!(result == "ok", "database integrity check failed");
    ensure!(
        !db.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "database reference check failed"
    );
    let schema = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    ensure!(
        (1..=store::SCHEMA_VERSION).contains(&schema),
        "unsupported backup schema {schema}"
    );
    Ok(schema)
}

fn content_integrity(db: &Connection) -> Result<()> {
    // Run after migrating the staging copy. Only one bounded payload is read at a time.
    for sql in [
        "SELECT p.payload,a.digest FROM workflow_artifact_payloads p JOIN artifact_links l ON l.node_id=p.node_id AND l.name=p.name JOIN artifacts a ON a.id=l.artifact_id",
        "SELECT payload,sha256 FROM workflow_candidate_artifacts",
        "SELECT payload,sha256 FROM workflow_file_artifacts WHERE payload IS NOT NULL",
        "SELECT patch,patch_digest FROM diff_files",
        "SELECT pack,pack_digest FROM diff_review_artifacts",
        "SELECT definition_json,sha256 FROM project_test_recipes",
    ] {
        let mut statement = db.prepare(sql)?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(0)?.as_bytes()?;
            ensure!(
                store::digest(bytes) == row.get::<_, String>(1)?,
                "artifact hash check failed"
            );
        }
    }
    Ok(())
}

fn verify_git(db: &Connection, root: &Path) -> Result<()> {
    let mut projects = db.prepare("SELECT id FROM projects WHERE state!='archived' ORDER BY id")?;
    for project in projects.query_map([], |r| r.get::<_, String>(0))? {
        let project = project?;
        let repo = crate::service::repository(db, &project)
            .context("restore repository identity verification failed")?;
        let entries = wmcterm_git::worktrees(&repo.root)?;
        let mut trees = db.prepare(
            "SELECT id,path,branch_ref,origin FROM worktrees WHERE project_id=?1 AND state='ready'",
        )?;
        for row in trees.query_map([&project], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })? {
            let (id, path, branch, origin) = row?;
            let path = PathBuf::from(OsString::from_vec(path));
            let linked =
                wmcterm_git::discover(&path).context("restore worktree verification failed")?;
            ensure!(
                linked.root == path
                    && linked.identity == repo.identity
                    && (origin != "managed" || path == root.join("worktrees").join(id))
                    && entries.iter().any(|e| e.path == path && e.branch == branch),
                "restore worktree identity mismatch"
            );
        }
        let mut refs = db.prepare(
            "SELECT json_extract(o.outcome_json,'$.ref'),json_extract(o.outcome_json,'$.oid')
             FROM operation_intents o JOIN runs r ON o.resource_id=r.id JOIN nodes n ON n.id=r.node_id
             JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
             WHERE t.project_id=?1 AND o.kind='workflow.commit' AND o.state='done'
             UNION
             SELECT json_extract(o.input_json,'$.candidate_ref'),s.head_oid FROM diff_snapshots s
             JOIN operation_intents o ON o.id=s.operation_id WHERE s.project_id=?1 AND s.status='ready'
             AND json_extract(o.input_json,'$.candidate_ref') IS NOT NULL",
        )?;
        for row in refs.query_map([project], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (reference, oid) = row?;
            ensure!(
                reference.starts_with("refs/wmcterm/")
                    && wmcterm_git::resolve_commit(&repo.root, &reference)? == oid,
                "restore Git ref identity mismatch"
            );
        }
    }
    Ok(())
}

fn backup(root: &Path, destination: &Path, include_gui_config: bool) -> Result<Value> {
    let parent = destination
        .parent()
        .filter(|p| p.is_dir())
        .context("backup parent must exist")?;
    let parent = parent.canonicalize()?;
    let name = destination
        .file_name()
        .context("invalid backup destination")?;
    let destination = parent.join(name);
    ensure!(
        fs::symlink_metadata(&destination).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "backup destination must be new"
    );
    let stage = Staging::new(&parent)?;
    let db = source_db(&root.join("state.db"))?;
    let schema = integrity(&db)?;
    let db_path = stage.0.join("state.db");
    new_file(&db_path)?;
    db.backup(rusqlite::MAIN_DB, &db_path, rusqlite::backup::NO_PROGRESS)?;
    let mut file = private_file(&db_path)?;
    let (bytes, sha256) = checksum(&mut file)?;
    file.sync_all()?;
    let gui_config_sha256 = if include_gui_config {
        let bytes =
            read_gui_config(&gui_config_path()?).context("GUI configuration backup failed")?;
        let mut file = new_file(&stage.0.join("gui-config.toml"))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Some(store::digest(&bytes))
    } else {
        None
    };
    let manifest = Manifest {
        format: 1,
        schema,
        version: env!("CARGO_PKG_VERSION").into(),
        created_ms: store::now(),
        database_bytes: bytes,
        database_sha256: sha256,
        data_root_unix_bytes: root.as_os_str().as_bytes().to_vec(),
        gui_config_sha256,
        excluded: [
            "git_repositories",
            "worktree_contents",
            "git_refs_and_objects",
            "codex_home_and_provider_credentials",
            "user_service_overrides_and_external_config",
            "external_side_effects",
            "runtime_sockets_and_scopes",
        ]
        .map(str::to_owned)
        .into(),
    };
    let mut output = new_file(&stage.0.join("manifest.json"))?;
    output.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    output.sync_all()?;
    File::open(&stage.0)?.sync_all()?;
    // Refuse to overwrite even an empty directory created after the preflight.
    publish(&stage.0, &destination)?;
    File::open(parent)?.sync_all()?;
    Ok(
        json!({"backup_format":manifest.format,"schema":schema,"bytes":bytes,"sha256":manifest.database_sha256}),
    )
}

fn read_manifest(bundle: &Path) -> Result<Manifest> {
    let meta = fs::symlink_metadata(bundle)?;
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "expected a private backup directory"
    );
    let manifest = private_file(&bundle.join("manifest.json"))?;
    ensure!(
        manifest.metadata()?.len() <= 16384,
        "backup manifest exceeds limit"
    );
    Ok(serde_json::from_reader(manifest.take(16385))?)
}

fn gui_config_path() -> Result<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .context("missing user configuration directory")?;
    ensure!(
        config.is_absolute(),
        "expected an absolute user configuration directory"
    );
    Ok(config.join("wmcterm").join("config.toml"))
}

fn read_gui_config(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    owned_file(path, 0o022)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() <= 1024 * 1024, "GUI configuration exceeds 1 MiB");
    Ok(data)
}

fn restore_gui_config(bundle: &Path) -> Result<Value> {
    let manifest = read_manifest(bundle)?;
    ensure!(manifest.format == 1, "unsupported backup format");
    let expected = manifest
        .gui_config_sha256
        .context("backup does not contain GUI configuration")?;
    let bytes = read_gui_config(&bundle.join("gui-config.toml"))?;
    ensure!(
        store::digest(&bytes) == expected,
        "GUI configuration checksum mismatch"
    );
    let path = gui_config_path()?;
    let parent = path.parent().context("missing GUI config parent")?;
    server::private_directory(parent, unsafe { libc::geteuid() })?;
    let stage = Staging::new(parent)?;
    let temporary = stage.0.join("config.toml");
    let mut file = new_file(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    publish(&temporary, &path)?;
    File::open(parent)?.sync_all()?;
    Ok(json!({"gui_configuration_restored":true,"sha256":expected}))
}

fn verify_production_stopped(path: &Path, depth: usize) -> Result<()> {
    ensure!(depth <= 16, "unable to verify user-service descendants");
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if depth == 0 && error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name == "wmctermd.service" {
            let events = fs::read_to_string(entry.path().join("cgroup.events"))?;
            ensure!(
                events.lines().any(|line| line == "populated 0"),
                "old production service or Runner processes are still present"
            );
        } else if name.to_string_lossy().ends_with(".slice") {
            verify_production_stopped(&entry.path(), depth + 1)?;
        }
    }
    Ok(())
}

pub(super) fn restore_requires_readmission(root: &Path) -> Result<bool> {
    match fs::symlink_metadata(root.join("restore-hold")) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn verify_prior_production_stopped() -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    let manager = format!("/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service");
    verify_production_stopped(Path::new(&manager), 0)
}

fn restore(root: &Path, bundle: &Path) -> Result<Value> {
    verify_prior_production_stopped()?;
    for name in [
        "state.db",
        "state.db-wal",
        "state.db-shm",
        "state.db-journal",
    ] {
        ensure!(
            fs::symlink_metadata(root.join(name))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            "restore requires an empty database slot; retain the original database for reconciliation"
        );
    }
    let manifest = read_manifest(bundle)?;
    ensure!(
        manifest.format == 1
            && manifest.data_root_unix_bytes == root.as_os_str().as_bytes()
            && (1..=store::SCHEMA_VERSION).contains(&manifest.schema),
        "incompatible backup format, schema or data root"
    );
    if let Some(expected) = &manifest.gui_config_sha256 {
        ensure!(
            store::digest(&read_gui_config(&bundle.join("gui-config.toml"))?) == *expected,
            "GUI configuration checksum mismatch"
        );
    }
    let stage = Staging::new(root)?;
    let db_path = stage.0.join("state.db");
    let mut source = private_file(&bundle.join("state.db"))?;
    let mut output = new_file(&db_path)?;
    let copied = std::io::copy(
        &mut (&mut source).take(manifest.database_bytes.saturating_add(1)),
        &mut output,
    )?;
    ensure!(copied == manifest.database_bytes, "backup size mismatch");
    output.sync_all()?;
    drop(output);
    let (_, hash) = checksum(&mut private_file(&db_path)?)?;
    ensure!(hash == manifest.database_sha256, "backup checksum mismatch");
    ensure!(
        integrity(&source_db(&db_path)?)? == manifest.schema,
        "backup schema mismatch"
    );
    let db = store::open(&db_path, &Uuid::new_v4().to_string())?;
    content_integrity(&db)?;
    verify_recovery_boundary(&db, root)?;
    db.execute(
        "UPDATE scheduler_control SET paused=1,revision=revision+1,updated_ms=?1 WHERE singleton=1",
        [store::now()],
    )?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")?;
    drop(db);
    private_file(&db_path)?.sync_all()?;
    let hold = root.join("restore-hold");
    if !restore_requires_readmission(root)? {
        new_file(&hold)?.sync_all()?;
        File::open(root)?.sync_all()?;
    } else {
        private_file(&hold)?;
    }
    publish(&db_path, &root.join("state.db"))?;
    File::open(root)?.sync_all()?;
    Ok(
        json!({"restored":true,"schema":store::SCHEMA_VERSION,"scheduler_paused":true,
        "requires_explicit_production_start":true}),
    )
}

fn verify_recovery_boundary(db: &Connection, root: &Path) -> Result<()> {
    let unresolved: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM worktree_claims) OR EXISTS(SELECT 1 FROM runs WHERE state IN
          ('claimed','starting','running','waiting_input','stopping','uncertain'))
         OR EXISTS(SELECT 1 FROM operation_intents WHERE state IN ('dispatching','uncertain'))",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        !unresolved,
        "backup contains unresolved execution or Git effects; restore refused"
    );
    verify_git(db, root)?;
    Ok(())
}

pub fn acknowledge_restore() -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0, "run maintenance as the owning desktop user");
    let root = wmcterm_orchestration::data_dir()?.canonicalize()?;
    server::private_directory(&root, uid)?;
    let _lock = server::lock_directory(&root, uid)?;
    let hold = root.join("restore-hold");
    private_file(&hold)?;
    verify_prior_production_stopped()?;
    let db = source_db(&root.join("state.db"))?;
    ensure!(
        integrity(&db)? == store::SCHEMA_VERSION,
        "start the current base daemon before acknowledging restore"
    );
    content_integrity(&db)?;
    verify_recovery_boundary(&db, &root)?;
    let paused: bool = db.query_row(
        "SELECT paused FROM scheduler_control WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    ensure!(paused, "pause the scheduler before acknowledging restore");
    fs::remove_file(hold)?;
    File::open(&root)?.sync_all()?;
    println!(
        "{}",
        json!({"restore_acknowledged":true,"scheduler_paused":true})
    );
    Ok(())
}

pub fn command(action: &str, path: &Path, include_gui_config: bool) -> Result<()> {
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0, "run maintenance as the owning desktop user");
    let root = wmcterm_orchestration::data_dir()?;
    server::private_directory(&root, uid)?;
    let root = root.canonicalize()?;
    let _lock =
        server::lock_directory(&root, uid).context("stop the owning daemon before maintenance")?;
    let result = match action {
        "backup" => backup(&root, path, include_gui_config)?,
        "restore" => restore(&root, path)?,
        "restore-gui-config" => restore_gui_config(path)?,
        _ => unreachable!(),
    };
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

pub fn doctor() -> Result<()> {
    use std::process::{Command, Stdio};
    let version = |program: &str| -> Option<String> {
        let result = Command::new(program)
            .arg("--version")
            .env_clear()
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !result.status.success() || result.stdout.len() > 8192 {
            return None;
        }
        std::str::from_utf8(&result.stdout)
            .ok()?
            .lines()
            .next()
            .map(|line| line.chars().filter(|c| !c.is_control()).take(160).collect())
    };
    let systemd = Command::new("/usr/bin/systemctl")
        .args(["--user", "show", "-p", "Version", "--value"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let running = wmcterm_orchestration::call("service.diagnostics", json!({})).ok();
    let sandbox = match crate::sandbox_runtime::SandboxRuntime::probe() {
        Ok(()) => json!({"status":"verified","version":"0.13.1"}),
        Err(error) => json!({"status":"blocked","reason":error.to_string()}),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "platform":"linux","daemon_version":env!("CARGO_PKG_VERSION"),"schema_supported":store::SCHEMA_VERSION,
            "ordinary_user":unsafe { libc::geteuid() } != 0,
            "git":version("/usr/bin/git"),"bubblewrap":sandbox,
            "systemd":version("/usr/bin/systemctl"),"user_service_manager":systemd,
            "host_resources":crate::containment::current_capabilities(),
            "daemon_diagnostics":running,
            "codex_account_command":"wmctermd codex-account status CODEX_EXECUTABLE",
            "gpu_diagnostics":"WMCTERM_FRAME_METRICS=1 wmcterm gui"
        }))?
    );
    Ok(())
}
