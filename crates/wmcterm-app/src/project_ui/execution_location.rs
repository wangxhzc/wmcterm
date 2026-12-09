//! Local navigation checkpoint. Data and approvals are always read from wmctermd.

use super::orchestration_browser::{HISTORY_STATES, View};
use super::*;
use std::io::Read;
use std::path::Path;

fn path() -> Option<PathBuf> {
    Some(state_path()?.with_file_name("project-execution-location.json"))
}

pub(super) fn uuid(value: &Value, field: &str) -> Option<String> {
    let id = value[field].as_str()?;
    Some(uuid::Uuid::parse_str(id).ok()?.to_string())
}

pub(super) fn read_data() -> Option<Value> {
    let input = std::fs::File::open(path()?).ok()?;
    let mut bytes = Vec::new();
    input.take(4097).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    (data["version"] == 1).then_some(data)
}

pub(super) fn load() -> Option<(String, View)> {
    let data = read_data()?;
    let project = uuid(&data, "project")?;
    let task = uuid(&data, "task")?;
    let execution = || uuid(&data, "execution");
    let view = match data["view"].as_str()? {
        "history" => View::History {
            project: project.clone(),
            task,
            state: HISTORY_STATES
                .into_iter()
                .find(|state| data["state"] == *state),
            before: data["before"].as_i64().filter(|number| *number > 0),
            previous: data["previous"]
                .as_array()
                .into_iter()
                .flatten()
                .take(32)
                .filter_map(|entry| {
                    if entry.is_null() {
                        Some(None)
                    } else {
                        entry.as_i64().filter(|number| *number > 0).map(Some)
                    }
                })
                .collect(),
        },
        "execution" => View::WorkflowDag {
            execution: execution()?,
            task,
        },
        "node" => View::WorkflowNode {
            execution: execution()?,
            task,
            id: uuid(&data, "node")?,
        },
        "run" => View::Run {
            id: uuid(&data, "run")?,
            task,
            after_seq: data["after_seq"].as_i64().unwrap_or(0).max(0),
            follow: data["follow"] == true,
        },
        "review" => View::Review {
            execution: execution()?,
            task,
            id: uuid(&data, "review")?,
        },
        "diff" => View::Diff {
            snapshot: uuid(&data, "snapshot")?,
            execution: execution()?,
            task,
            after: data["after"].as_i64().unwrap_or(0).max(0),
            directory: directory(&data),
        },
        "patch" => View::Patch {
            snapshot: uuid(&data, "snapshot")?,
            execution: execution()?,
            task,
            file: data["file"].as_i64()?,
            offset: data["offset"].as_i64().unwrap_or(0).max(0),
            split: data["split"] == true,
            directory: directory(&data),
        },
        _ => return None,
    };
    Some((project, view))
}

fn directory(value: &Value) -> String {
    value["directory"]
        .as_str()
        .filter(|path| {
            path.len() <= 512 && path.len() % 2 == 0 && path.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or("")
        .to_owned()
}

pub(super) fn save(project: &str, view: &View) {
    let mut data = match view {
        View::History {
            task,
            state,
            before,
            previous,
            ..
        } => {
            json!({"view":"history","task":task,"state":state,"before":before,"previous":previous})
        }
        View::WorkflowDag { execution, task } => {
            json!({"view":"execution","task":task,"execution":execution})
        }
        View::WorkflowNode {
            execution,
            task,
            id,
        } => json!({"view":"node","task":task,"execution":execution,"node":id}),
        View::Run {
            id,
            task,
            after_seq,
            follow,
        } => json!({"view":"run","task":task,"run":id,"after_seq":after_seq,"follow":follow}),
        View::Review {
            id,
            execution,
            task,
        } => json!({"view":"review","task":task,"execution":execution,"review":id}),
        View::Diff {
            snapshot,
            execution,
            task,
            after,
            directory,
        } => json!({"view":"diff","task":task,"execution":execution,"snapshot":snapshot,
            "after":after,"directory":directory}),
        View::Patch {
            snapshot,
            execution,
            task,
            file,
            offset,
            split,
            directory,
        } => {
            json!({"view":"patch","task":task,"execution":execution,"snapshot":snapshot,"file":file,
                "offset":offset,"split":split,"directory":directory})
        }
        _ => return,
    };
    data["project"] = json!(project);
    write_data(data);
}

pub(super) fn write_data(mut data: Value) {
    data["version"] = json!(1);
    let Some(path) = path() else { return };
    if let Err(error) = write_private_json(&path, &data) {
        tracing::debug!(%error,"saving project execution location failed");
    }
}

pub(super) fn write_private_json(path: &Path, data: &Value) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let temporary = path.with_extension(uuid::Uuid::new_v4().to_string());
    let saved = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(parent)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&temporary)?;
        serde_json::to_writer(file, data)?;
        std::fs::rename(&temporary, path)
    })();
    if saved.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    saved
}
