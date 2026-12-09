//! Operator-published test recipes run against a read-only snapshot.
use crate::{containment, service, store};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Component, Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};
use wmcterm_orchestration::{provider::ResourceLimits, workflow::valid_key};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recipe {
    key: String,
    name: String,
    version: u32,
    steps: Vec<Step>,
    #[serde(default)]
    pub(super) files: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    argv: Vec<String>,
    cwd: String,
    required: bool,
    timeout_seconds: u64,
    resources: ResourceLimits,
}

fn relative_path(value: &str) -> bool {
    value == "."
        || (!value.is_empty()
            && Path::new(value)
                .components()
                .all(|part| matches!(part, Component::Normal(_))))
}

impl Recipe {
    pub(super) fn fits(&self, budget: &ResourceLimits) -> bool {
        self.steps.iter().all(|step| {
            step.resources.cpu_millicores <= budget.cpu_millicores
                && step.resources.memory_mib <= budget.memory_mib
                && step.resources.pids <= budget.pids
        })
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            valid_key(&self.key)
                && self.version > 0
                && !self.name.trim().is_empty()
                && self.name.len() <= 200
                && (1..=8).contains(&self.steps.len())
                && self.steps.iter().any(|step| step.required),
            "invalid_params: invalid recipe identity or steps"
        );
        ensure!(
            self.files.len() <= 8
                && self.files.iter().all(|(key, mime)| valid_key(key)
                    && mime.len() <= 80
                    && mime
                        .split_once('/')
                        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
                    && mime
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"/+.-".contains(&c))),
            "invalid_params: invalid file outputs"
        );
        for step in &self.steps {
            ensure!(
                relative_path(&step.cwd)
                    && step.cwd.len() <= 512
                    && !step.cwd.contains('\0')
                    && (1..=24).contains(&step.argv.len())
                    && step
                        .argv
                        .iter()
                        .all(|arg| arg.len() <= 1024 && !arg.contains('\0'))
                    && step.argv.first().is_some_and(|program| {
                        ["/usr/bin/", "/src/"].iter().any(|prefix| {
                            program
                                .strip_prefix(prefix)
                                .is_some_and(|path| path != "." && relative_path(path))
                        })
                    })
                    && (1..=120).contains(&step.timeout_seconds)
                    && step.resources.valid(),
                "invalid_params: invalid recipe argv, cwd, timeout or limits"
            );
        }
        ensure!(
            self.steps
                .iter()
                .map(|step| step.timeout_seconds)
                .sum::<u64>()
                <= 600,
            "invalid_params: recipe exceeds 600 seconds"
        );
        Ok(())
    }
}

pub(super) fn validate(db: &Connection, p: &Value) -> Result<Value> {
    let project = service::uuid(p, "project_id")?;
    let available: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?1 AND state!='archived')",
        [&project],
        |row| row.get(0),
    )?;
    ensure!(available, "invalid_state: project is unavailable");
    let recipe: Recipe = serde_json::from_value(p["definition"].clone())?;
    recipe.validate()?;
    let data = serde_json::to_string(&recipe)?;
    Ok(
        json!({"reference":format!("{}@{}",recipe.key,recipe.version),
        "sha256":store::digest(data.as_bytes()),"definition":recipe,
        "environment":"runner_allowlist"}),
    )
}

pub(super) fn delete(tx: &Transaction<'_>, p: &Value) -> Result<Value> {
    let project = service::uuid(p, "project_id")?;
    let reference = service::field(p, "reference")?;
    let recipe = get(tx, &project, reference)?;
    let fingerprint = store::digest(serde_json::to_string(&recipe)?.as_bytes());
    ensure!(
        service::field(p, "expected_sha256")? == fingerprint,
        "revision_conflict"
    );
    let referenced: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM workflows w JOIN workflow_revisions r ON r.workflow_id=w.id
         JOIN json_each(r.ir_json,'$.nodes') node WHERE w.project_id=?1
           AND json_extract(node.value,'$.node.check')=?2)",
        params![project, reference],
        |row| row.get(0),
    )?;
    ensure!(
        !referenced,
        "invalid_state: Test Recipe is referenced by a Workflow revision"
    );
    tx.execute(
        "DELETE FROM project_test_recipes WHERE project_id=?1 AND recipe_key=?2 AND version=?3",
        params![project, recipe.key, recipe.version],
    )?;
    let seq = store::event(
        tx,
        "test_recipe.deleted",
        "project",
        &project,
        i64::from(recipe.version),
        &project,
        &json!({"reference":reference,"sha256":fingerprint}),
    )?;
    Ok(json!({"project_id":project,"reference":reference,"event_seq":seq}))
}

pub(super) fn publish(tx: &Transaction<'_>, params: &Value) -> Result<Value> {
    let project = service::uuid(params, "project_id")?;
    let recipe: Recipe = serde_json::from_value(params["definition"].clone())?;
    recipe.validate()?;
    let data = serde_json::to_string(&recipe)?;
    let hash = store::digest(data.as_bytes());
    let time = store::now();
    let changed = tx.execute(
        "INSERT OR IGNORE INTO project_test_recipes SELECT id,?2,?3,?4,?5,?6 FROM projects WHERE id=?1 AND state!='archived'",
        params![project,recipe.key,recipe.version,data,hash,time],
    )?;
    ensure!(
        changed == 1,
        "invalid_state: recipe revision already exists or project is unavailable"
    );
    store::event(
        tx,
        "test_recipe.published",
        "project",
        &project,
        i64::from(recipe.version),
        &project,
        &json!({"key":recipe.key,"version":recipe.version,"sha256":hash}),
    )?;
    Ok(
        json!({"project_id":project,"reference":format!("{}@{}",recipe.key,recipe.version),"sha256":hash}),
    )
}

pub(super) fn query(db: &Connection, params: &Value) -> Result<Value> {
    let project = service::uuid(params, "project_id")?;
    let recipe = get(db, &project, service::field(params, "reference")?)?;
    if params["metadata"] != true {
        return Ok(serde_json::to_value(recipe)?);
    }
    let latest: u32 = db.query_row(
        "SELECT MAX(version) FROM project_test_recipes WHERE project_id=?1 AND recipe_key=?2",
        params![project, recipe.key],
        |row| row.get(0),
    )?;
    let data = serde_json::to_string(&recipe)?;
    Ok(
        json!({"project_id":project,"reference":format!("{}@{}",recipe.key,recipe.version),
        "definition":recipe,"latest_version":latest,"sha256":store::digest(data.as_bytes())}),
    )
}

pub(super) fn list(db: &Connection, params: &Value) -> Result<Value> {
    let project = service::uuid(params, "project_id")?;
    let after = params["page_token"].as_str().unwrap_or_default();
    ensure!(after.len() <= 64, "invalid recipe page token");
    let mut statement = db.prepare(
        "SELECT recipe_key||'@'||version AS ref,json_extract(definition_json,'$.name'),sha256
         FROM project_test_recipes WHERE project_id=?1 AND ref>?2 ORDER BY ref LIMIT 21",
    )?;
    let mut items = statement.query_map(params![project,after],|r| Ok(json!({
        "reference":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"sha256":r.get::<_,String>(2)?
    })))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if items.len() > 20 {
        items.pop();
        items.last().map(|item| item["reference"].clone())
    } else {
        None
    };
    Ok(json!({"items":items,"next_page_token":next}))
}

pub(super) fn get(db: &Connection, project: &str, reference: &str) -> Result<Recipe> {
    let (key, raw_version) = reference
        .split_once('@')
        .context("invalid_params: expected recipe key@version")?;
    let version: u32 = raw_version.parse()?;
    ensure!(
        valid_key(key) && version > 0 && raw_version == version.to_string(),
        "invalid_params: invalid recipe reference"
    );
    let (document, hash): (String,String) = db.query_row(
        "SELECT definition_json,sha256 FROM project_test_recipes WHERE project_id=?1 AND recipe_key=?2 AND version=?3",
        params![project,key,version], |r| Ok((r.get(0)?,r.get(1)?))
    ).context("invalid_state: project has not authorized this test recipe revision")?;
    ensure!(
        hash == store::digest(document.as_bytes()),
        "test recipe integrity mismatch"
    );
    let recipe: Recipe = serde_json::from_str(&document)?;
    recipe.validate()?;
    ensure!(
        recipe.key == key && recipe.version == version,
        "test recipe identity mismatch"
    );
    Ok(recipe)
}

pub(super) fn delegated_parent() -> Result<PathBuf> {
    let uid = unsafe { libc::geteuid() };
    ensure!(uid != 0, "ordinary user required for project tests");
    let scope = containment::current_scope()?.canonicalize()?;
    let manager = PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    ));
    let mut unit = manager.clone();
    for part in scope
        .strip_prefix(&manager)
        .context("expected a user service")?
    {
        unit.push(part);
        if part.to_string_lossy().ends_with(".service") {
            ensure!(
                unit != scope && fs::metadata(&unit)?.uid() == uid,
                "test recipe requires a delegated daemon leaf"
            );
            containment::validate_delegation(&unit)?;
            return Ok(unit);
        }
    }
    anyhow::bail!("delegated user service unavailable")
}

fn drain(mut reader: impl Read) -> std::io::Result<(Vec<u8>, u64)> {
    let mut sample = Vec::new();
    let mut total = 0_u64;
    let mut buffer = [0; 8192];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok((sample, total));
        }
        total = total.saturating_add(read as u64);
        sample.extend_from_slice(&buffer[..read.min(2048 - sample.len())]);
    }
}

const MAX_FILE: usize = 256 * 1024;
const STARTED: &[u8] = b"wmcterm-test-started\n";

fn run_step(
    step: &Step,
    checkout: &Path,
    parent: &Path,
    files: &BTreeMap<String, String>,
    operation: uuid::Uuid,
) -> Result<Value> {
    let source = checkout.join("source");
    let cwd = source.join(&step.cwd).canonicalize()?;
    ensure!(
        cwd.starts_with(&source) && cwd.is_dir(),
        "recipe cwd is outside the frozen source"
    );
    let runtime = crate::sandbox_runtime::SandboxRuntime::open()?;
    let mut command = runtime.command();
    command
        .env_clear()
        .current_dir("/")
        .args([
            "--unshare-all",
            "--unshare-user",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--ro-bind",
        ])
        .arg(&source)
        .arg("/src")
        .args(["--tmpfs", "/scratch", "--ro-bind"])
        .arg(checkout.join("inputs"))
        .arg("/artifacts");
    for name in files.keys() {
        command
            .arg("--bind")
            .arg(checkout.join("outputs").join(name))
            .arg(format!("/outputs/{name}"));
    }
    command
        .args([
            "--setenv",
            "PATH",
            "/usr/bin:/bin",
            "--setenv",
            "HOME",
            "/scratch",
            "--setenv",
            "TMPDIR",
            "/tmp",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--chdir",
        ])
        .arg(Path::new("/src").join(cwd.strip_prefix(&source)?))
        .args([
            "--",
            "/usr/bin/sh",
            "-c",
            "printf 'wmcterm-test-started\n' >&2; exec \"$@\"",
            "wmcterm-test",
        ])
        .args(&step.argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !files.is_empty() {
        // SAFETY: setrlimit is called before exec, while no other thread exists in the child.
        unsafe {
            command.pre_exec(|| {
                let limit = libc::rlimit {
                    rlim_cur: MAX_FILE as _,
                    rlim_max: MAX_FILE as _,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let start = Instant::now();
    let mut process = containment::ContainedProcess::spawn_for(
        parent,
        command,
        &containment::Limits {
            cpu_millicores: Some(step.resources.cpu_millicores),
            max_processes: step.resources.pids,
            memory_bytes: u64::from(step.resources.memory_mib) * 1024 * 1024,
        },
        operation,
    )?;
    let stdout = process
        .child_mut()
        .stdout
        .take()
        .context("missing test output pipe")?;
    let stderr = process
        .child_mut()
        .stderr
        .take()
        .context("missing test error pipe")?;
    let output = thread::spawn(move || drain(stdout));
    let errors = thread::spawn(move || drain(stderr));
    let timed_out = loop {
        if process.child_mut().try_wait()?.is_some() {
            break false;
        }
        if start.elapsed() >= Duration::from_secs(step.timeout_seconds) {
            break true;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let status = process.stop(Duration::from_secs(2))?;
    let (stdout, stdout_bytes) = output
        .join()
        .map_err(|_| anyhow::anyhow!("test output reader failed"))??;
    let (stderr, stderr_bytes) = errors
        .join()
        .map_err(|_| anyhow::anyhow!("test error reader failed"))??;
    let stderr = stderr
        .strip_prefix(STARTED)
        .context("recipe sandbox did not start")?;
    let stderr_bytes = stderr_bytes.saturating_sub(STARTED.len() as u64);
    Ok(
        json!({"argv":step.argv,"cwd":step.cwd,"required":step.required,"resources":step.resources,
        "timeout_seconds":step.timeout_seconds,"duration_ms":start.elapsed().as_millis(),
        "exit_code":status.code(),"timed_out":timed_out,"scope_empty":true,
        "stdout_bytes":stdout_bytes,"stderr_bytes":stderr_bytes,
        "stdout_prefix_sha256":store::digest(&stdout),"stderr_prefix_sha256":store::digest(stderr),
        "scope_id":operation,"passed":!timed_out && status.success()}),
    )
}

struct Checkout(PathBuf);

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) struct TestResult {
    pub report: Value,
    pub files: BTreeMap<String, Vec<u8>>,
}

pub(super) fn execute(
    recipe: &Recipe,
    root: &Path,
    operation: &str,
    commit: &str,
    pack: Vec<u8>,
    inputs: BTreeMap<String, Vec<u8>>,
) -> Result<TestResult> {
    recipe.validate()?;
    let parent = delegated_parent()?;
    let area = root.join("test-scratch");
    crate::server::private_directory(&area, unsafe { libc::geteuid() })?;
    let private = area.join(operation);
    fs::DirBuilder::new().mode(0o700).create(&private)?;
    let checkout = Checkout(private);
    let source = checkout.0.join("source");
    wmcterm_git::materialize_review(&source, commit, pack)?;
    fs::remove_dir_all(source.join(".git"))?;
    let output_dir = checkout.0.join("outputs");
    fs::create_dir(&output_dir)?;
    let mut identities = BTreeMap::new();
    for name in recipe.files.keys() {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(output_dir.join(name))?;
        identities.insert(name, file.metadata()?);
    }
    let input_dir = checkout.0.join("inputs");
    fs::create_dir(&input_dir)?;
    for (name, bytes) in inputs {
        ensure!(valid_key(&name), "invalid file input name");
        fs::write(input_dir.join(name), bytes)?;
    }
    let mut reports = Vec::new();
    let mut passed = true;
    let scope_id = uuid::Uuid::parse_str(operation)?;
    for step in &recipe.steps {
        let report = run_step(step, &checkout.0, &parent, &recipe.files, scope_id)?;
        passed &= !step.required || report["passed"] == true;
        reports.push(report);
    }
    let mut files = BTreeMap::new();
    if passed {
        for name in recipe.files.keys() {
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(output_dir.join(name))?;
            let before = file.metadata()?;
            let reserved = &identities[name];
            ensure!(
                before.dev() == reserved.dev() && before.ino() == reserved.ino(),
                "file artifact target was replaced"
            );
            ensure!(
                before.len() > 0
                    || before.mtime() != reserved.mtime()
                    || before.mtime_nsec() != reserved.mtime_nsec()
                    || before.ctime() != reserved.ctime()
                    || before.ctime_nsec() != reserved.ctime_nsec(),
                "required recipe file was never written"
            );
            ensure!(
                before.is_file()
                    && before.nlink() == 1
                    && before.uid() == unsafe { libc::geteuid() },
                "invalid artifact output identity"
            );
            let mut bytes = Vec::new();
            (&file)
                .take((MAX_FILE + 1) as u64)
                .read_to_end(&mut bytes)?;
            let after = file.metadata()?;
            ensure!(
                bytes.len() <= MAX_FILE
                    && bytes.len() as u64 == before.len()
                    && before.len() == after.len()
                    && before.mtime() == after.mtime()
                    && before.mtime_nsec() == after.mtime_nsec()
                    && before.ctime() == after.ctime()
                    && before.ctime_nsec() == after.ctime_nsec(),
                "file artifact changed or exceeded capacity"
            );
            files.insert(name.clone(), bytes);
        }
    }
    Ok(TestResult {
        report: json!({"recipe":format!("{}@{}",recipe.key,recipe.version),"steps":reports,
        "recipe_sha256":store::digest(&serde_json::to_vec(recipe)?),"exit_code":if passed { 0 } else { 1 }}),
        files,
    })
}

pub(super) fn verify_report(definition: &Value, report: &Value) -> Result<()> {
    let recipe: Recipe = serde_json::from_value(definition.clone())?;
    let steps = report["steps"]
        .as_array()
        .context("missing recipe step evidence")?;
    ensure!(
        report["recipe_sha256"] == store::digest(&serde_json::to_vec(&recipe)?)
            && report["exit_code"] == 0
            && steps.len() == recipe.steps.len(),
        "test recipe evidence mismatch"
    );
    for (step, result) in recipe.steps.iter().zip(steps) {
        ensure!(
            result["argv"] == json!(step.argv)
                && result["cwd"] == step.cwd
                && result["required"] == step.required
                && result["timeout_seconds"] == step.timeout_seconds
                && result["resources"] == json!(step.resources)
                && result["scope_empty"] == true
                && (!step.required
                    || (result["exit_code"] == 0
                        && result["timed_out"] == false
                        && result["passed"] == true)),
            "test recipe step evidence mismatch"
        );
    }
    Ok(())
}
