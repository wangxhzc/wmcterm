use crate::store::{self, now};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use uuid::Uuid;
use wmcterm_git as git;

pub struct Service {
    pub db: Connection,
    pub epoch: String,
    pub root: PathBuf,
    pub stop: bool,
    pub fixture_provider: Option<&'static str>,
    pub production_dispatch: bool,
    pub production_dispatch_fault: bool,
}

pub(super) fn field<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
        .with_context(|| format!("invalid {key}"))
}

pub(super) fn uuid(p: &Value, key: &str) -> Result<String> {
    Ok(Uuid::parse_str(field(p, key)?)?.to_string())
}

pub(super) fn revision(p: &Value, current: i64) -> Result<()> {
    ensure!(
        p["expected_revision"].as_i64() == Some(current),
        "revision_conflict"
    );
    Ok(())
}

fn bytes(path: &Path) -> &[u8] {
    path.as_os_str().as_bytes()
}
fn path(raw: Vec<u8>) -> PathBuf {
    OsString::from_vec(raw).into()
}

const PROJECT: &str = "SELECT projects.id,name,checkout_path,base_ref,state,revision,identity_key,common_dir FROM projects JOIN repositories ON repositories.id=projects.repository_id";
const TREE: &str = "SELECT id,project_id,path,branch_ref,base_oid,state,revision FROM worktrees";

fn project(row: &Row<'_>) -> rusqlite::Result<Value> {
    let checkout = path(row.get(2)?);
    Ok(
        json!({"id":row.get::<_,String>(0)?,"name":row.get::<_,String>(1)?,
        "checkout_label":checkout.to_string_lossy(),"checkout_path":checkout.to_str(),"base_ref":row.get::<_,String>(3)?,
        "state":row.get::<_,String>(4)?,"revision":row.get::<_,i64>(5)?}),
    )
}

fn tree(row: &Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"id":row.get::<_,String>(0)?,"project_id":row.get::<_,String>(1)?,
        "path_label":path(row.get(2)?).to_string_lossy(),"branch_ref":row.get::<_,String>(3)?,
        "base_oid":row.get::<_,String>(4)?,"state":row.get::<_,String>(5)?,"revision":row.get::<_,i64>(6)?}),
    )
}

fn query_project(db: &Connection, id: &str) -> Result<Value> {
    db.query_row(&format!("{PROJECT} WHERE projects.id=?1"), [id], project)
        .context("project not found")
}

pub(super) fn repository(db: &Connection, id: &str) -> Result<git::Repository> {
    let (checkout, identity, common): (Vec<u8>, Vec<u8>, Vec<u8>) =
        db.query_row(&format!("{PROJECT} WHERE projects.id=?1"), [id], |row| {
            Ok((row.get(2)?, row.get(6)?, row.get(7)?))
        })?;
    let found = git::discover(&path(checkout))?;
    ensure!(
        found.identity.as_bytes() == identity && bytes(&found.common) == common,
        "repository identity changed; re-register or re-link the checkout"
    );
    Ok(found)
}

fn paged(
    db: &Connection,
    sql: &str,
    filter: Option<String>,
    p: &Value,
    map: fn(&Row<'_>) -> rusqlite::Result<Value>,
) -> Result<Value> {
    let mut statement = db.prepare(sql)?;
    let after = p["page_token"].as_str().unwrap_or("");
    let limit = p["limit"].as_i64().unwrap_or(50).clamp(1, 200);
    let mut items = statement
        .query_map(params![after, limit + 1, filter], map)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let next = if items.len() > limit as usize {
        items.pop();
        items
            .last()
            .and_then(|item| item["id"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    Ok(json!({"items":items,"next_page_token":next}))
}

impl Service {
    pub fn production_block_reason(&self) -> Result<Option<&'static str>> {
        if crate::maintenance::restore_requires_readmission(&self.root)? {
            Ok(Some("restore_requires_readmission"))
        } else if !self.production_dispatch {
            Ok(Some("production_dispatch_disabled"))
        } else if self.production_dispatch_fault {
            Ok(Some("production_storage_unavailable"))
        } else if !crate::recovery::production_account_available(&self.db)? {
            Ok(Some("production_scope_unverified"))
        } else {
            Ok(None)
        }
    }

    pub fn dispatch(&mut self, namespace: &str, method: &str, p: &Value) -> Result<Value> {
        match method {
            "test_recipe.publish" => store::mutate(&mut self.db, namespace, method, p, |tx| {
                crate::test_recipe::publish(tx, p)
            }),
            "test_recipe.validate" => crate::test_recipe::validate(&self.db, p),
            "test_recipe.delete" => store::mutate(&mut self.db, namespace, method, p, |tx| {
                crate::test_recipe::delete(tx, p)
            }),
            "test_recipe.list" => crate::test_recipe::list(&self.db, p),
            "test_recipe.get" => crate::test_recipe::query(&self.db, p),
            "artifact.list" | "artifact.get" => {
                crate::workflow_runtime::artifact_query(&self.db, method, p)
            }
            "integration.edit.begin" | "integration.edit.submit" | "integration.edit.cancel" => {
                crate::workflow_integration::conflict_control(self, namespace, method, p)
            }
            "node.pause" | "node.resume" => {
                crate::workflow_runtime::node_control(self, namespace, method, p)
            }
            "execution.pause" | "execution.resume" => {
                crate::workflow_runtime::control(self, namespace, method, p)
            }
            "gate.get" | "gate.resolve" => {
                crate::workflow_runtime::dispatch(self, namespace, method, p)
            }
            method if method.starts_with("schedule.") => {
                crate::schedules::dispatch(self, namespace, method, p)
            }
            method if method.starts_with("workflow.") => {
                crate::workflows::dispatch(self, namespace, method, p)
            }

            "service.hello" => Ok(
                json!({"protocol":{"major":1,"minor":0}, "instance_id":self.epoch,
                "stream_id":store::stream(&self.db)?,"phase":"ready","capabilities":["projects","worktrees","events","task_catalog","execution_history","definition_management","agent_definitions","scheduler_control","runtime_queries","runtime_control","runtime_requests","diff_snapshots","workflow_catalog","workflow_schedules","workflow_artifacts","workflow_node_control","workflow_resource_budget","project_test_recipes","workflow_file_artifacts","workflow_retry_preview","service_diagnostics"],
                "limits":{"frame_bytes":wmcterm_orchestration::MAX_FRAME}}),
            ),
            "service.diagnostics" => {
                let page_size: i64 = self
                    .db
                    .pragma_query_value(None, "page_size", |r| r.get(0))?;
                let pages: i64 = self
                    .db
                    .pragma_query_value(None, "page_count", |r| r.get(0))?;
                let counts = self.db.query_row(
                    "SELECT (SELECT COUNT(*) FROM runs WHERE state IN ('claimed','starting','running','waiting_input','stopping')),
                     (SELECT COUNT(*) FROM runs WHERE state='uncertain'),(SELECT COUNT(*) FROM worktree_claims),
                     (SELECT COUNT(*) FROM operation_intents WHERE state='uncertain'),
                     (SELECT COUNT(*) FROM worktrees WHERE state='needs_attention'),
                     COALESCE((SELECT SUM(length(payload)) FROM workflow_file_artifacts),0),
                     (SELECT COUNT(*) FROM events WHERE kind IN ('run.output','run.tool')),
                     (SELECT paused FROM scheduler_control WHERE singleton=1)",
                     [],|r|Ok(json!({"active_runs":r.get::<_,i64>(0)?,"uncertain_runs":r.get::<_,i64>(1)?,
                        "worktree_claims":r.get::<_,i64>(2)?,"uncertain_operations":r.get::<_,i64>(3)?,
                        "worktrees_needing_attention":r.get::<_,i64>(4)?,"file_artifact_bytes":r.get::<_,i64>(5)?,
                        "transcript_events":r.get::<_,i64>(6)?,"scheduler_paused":r.get::<_,bool>(7)?})),
                )?;
                Ok(
                    json!({"version":env!("CARGO_PKG_VERSION"),"schema":store::SCHEMA_VERSION,
                    "database_page_bytes":page_size.saturating_mul(pages),"counts":counts,
                    "production_block_reason":self.production_block_reason()?,
                    "provider_account_wait":if self.production_dispatch { crate::recovery::production_account_wait(&self.db)? } else { None },
                    "host_resources":crate::containment::current_capabilities()}),
                )
            }
            "service.status" => {
                let reason = self.production_block_reason()?;
                let account_wait = if self.production_dispatch {
                    crate::recovery::production_account_wait(&self.db)?
                } else {
                    None
                };
                Ok(
                    json!({"instance_id":self.epoch,"phase":"ready","agent_execution_enabled":reason.is_none(),
                    "execution_block_reason":reason,"fixture_provider":self.fixture_provider,
                    "codex_production_parallelism":{"max_app_servers_per_account":1,
                      "reason_code":"dedicated_codex_home_single_owner","wait_reason":account_wait},
                    "host_resources":crate::containment::current_capabilities()}),
                )
            }
            "execution.get" => {
                let mut execution =
                    crate::tasks::read_execution(&self.db, &uuid(p, "execution_id")?)?;
                if self.production_dispatch
                    && let Some(reason) = crate::recovery::production_account_wait(&self.db)?
                    && let Some(nodes) = execution["nodes"].as_array_mut()
                {
                    for node in nodes.iter_mut().filter(|node| {
                        node["state"] == "ready"
                            && node["paused"] == false
                            && matches!(node["kind"].as_str(), Some("agent" | "review"))
                    }) {
                        node["dispatch_wait_reason"] = json!(reason);
                    }
                }
                Ok(execution)
            }
            "service.stop" => {
                ensure!(
                    p["instance_id"] == self.epoch,
                    "invalid_state: stale instance"
                );
                self.stop = true;
                Ok(json!({"accepted":true}))
            }
            "project.list" => paged(
                &self.db,
                &format!(
                    "{PROJECT} WHERE projects.id>?1 AND (?3 IS NULL) ORDER BY projects.id LIMIT ?2"
                ),
                None,
                p,
                project,
            ),
            "project.get" => query_project(&self.db, &uuid(p, "project_id")?),
            "worktree.list" => paged(
                &self.db,
                &format!(
                    "{TREE} WHERE id>?1 AND (?3 IS NULL OR project_id=?3) ORDER BY id LIMIT ?2"
                ),
                p.get("project_id")
                    .map(|_| uuid(p, "project_id"))
                    .transpose()?,
                p,
                tree,
            ),
            "worktree.get" => Ok(self.db.query_row(
                &format!("{TREE} WHERE id=?1"),
                [uuid(p, "worktree_id")?],
                tree,
            )?),
            "operation.get" => self.operation(&uuid(p, "operation_id")?),
            "state.snapshot" => {
                let tx = self.db.transaction()?;
                let high = store::watermark(&tx)?;
                let projects = paged(
                    &tx,
                    &format!(
                        "{PROJECT} WHERE projects.id>?1 AND (?3 IS NULL) ORDER BY projects.id LIMIT ?2"
                    ),
                    None,
                    p,
                    project,
                )?;
                let worktrees = paged(
                    &tx,
                    &format!("{TREE} WHERE id>?1 AND (?3 IS NULL) ORDER BY id LIMIT ?2"),
                    None,
                    p,
                    tree,
                )?;
                Ok(
                    json!({"stream_id":store::stream(&tx)?,"high_watermark":high,"event_floor_seq":0,
                    "objects":{"projects":projects,"worktrees":worktrees}}),
                )
            }
            "events.list" => {
                ensure!(p["stream_id"] == store::stream(&self.db)?, "cursor_expired");
                let after = p["after_seq"].as_i64().unwrap_or(0);
                ensure!(
                    (0..=store::watermark(&self.db)?).contains(&after),
                    "cursor_expired"
                );
                store::events(
                    &self.db,
                    after,
                    p["limit"].as_i64().unwrap_or(50).clamp(1, 200),
                )
            }
            "project.preview" => {
                let repo = git::discover(Path::new(field(p, "path")?))?;
                let oid = git::resolve_commit(&repo.root, "HEAD")?;
                let existing: Option<String> = self.db.query_row(
                    "SELECT projects.id FROM projects JOIN repositories ON repository_id=repositories.id WHERE identity_key=?1",
                    [repo.identity.as_bytes()], |row| row.get(0),
                ).optional()?;
                Ok(json!({"checkout_path":repo.root.to_str(), "base_oid":oid,
                    "branch":git::head_label(&repo.root)?, "repository_identity":repo.identity,"existing_project_id":existing}))
            }
            "project.register" => store::mutate(&mut self.db, namespace, method, p, |tx| {
                let checkout = Path::new(field(p, "path")?);
                let repo = git::discover(checkout)?;
                let name = field(p, "name")?;
                let base = p["base_ref"].as_str().unwrap_or("HEAD");
                let oid = git::resolve_commit(&repo.root, base)?;
                ensure!(
                    p["expected_base_oid"].is_null() || p["expected_base_oid"] == oid,
                    "checkout HEAD changed; preview the project again"
                );
                ensure!(
                    p["expected_repository_identity"].is_null()
                        || p["expected_repository_identity"] == repo.identity,
                    "repository changed; preview the project again"
                );
                let existing: Option<String> = tx.query_row("SELECT projects.id FROM projects JOIN repositories ON repository_id=repositories.id WHERE identity_key=?1",
                    [repo.identity.as_bytes()], |row|row.get(0)).optional()?;
                if let Some(id) = existing {
                    return query_project(tx, &id);
                }
                let repository_id = Uuid::new_v4().to_string();
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO repositories VALUES (?1,?2,?3,'unix_bytes',?4,?5)",
                    params![
                        repository_id,
                        repo.identity.as_bytes(),
                        bytes(&repo.common),
                        repo.object_format,
                        now()
                    ],
                )?;
                tx.execute(
                    "INSERT INTO projects VALUES (?1,?2,?3,?4,?5,'enabled','{}',1,?6,?6)",
                    params![id, repository_id, name, bytes(&repo.root), base, now()],
                )?;
                let mut result = query_project(tx, &id)?;
                result["event_seq"] =
                    store::event(tx, "project.registered", "project", &id, 1, &id, &result)?.into();
                Ok(result)
            }),
            "project.update" | "project.archive" => {
                store::mutate(&mut self.db, namespace, method, p, |tx| {
                    let id = uuid(p, "project_id")?;
                    let current = query_project(tx, &id)?;
                    let rev = current["revision"].as_i64().unwrap();
                    revision(p, rev)?;
                    let name = p["name"]
                        .as_str()
                        .unwrap_or(current["name"].as_str().unwrap());
                    ensure!(
                        !name.trim().is_empty() && name.len() <= 4096,
                        "invalid name"
                    );
                    let state = if method == "project.archive" {
                        "archived"
                    } else {
                        p["state"]
                            .as_str()
                            .unwrap_or(current["state"].as_str().unwrap())
                    };
                    ensure!(
                        matches!(state, "enabled" | "paused" | "archived"),
                        "invalid project state"
                    );
                    let base = p["base_ref"]
                        .as_str()
                        .unwrap_or(current["base_ref"].as_str().unwrap());
                    if let Some(dir) = p["path"].as_str() {
                        let linked = git::discover(Path::new(dir))?;
                        let old: Vec<u8> =
                            tx.query_row(&format!("{PROJECT} WHERE projects.id=?1"), [&id], |r| {
                                r.get(6)
                            })?;
                        ensure!(
                            linked.identity.as_bytes() == old,
                            "repository identity mismatch"
                        );
                        git::resolve_commit(&linked.root, base)?;
                        tx.execute("UPDATE repositories SET common_dir=?1 WHERE id=(SELECT repository_id FROM projects WHERE id=?2)",params![bytes(&linked.common),id])?;
                        tx.execute(
                            "UPDATE projects SET checkout_path=?1 WHERE id=?2",
                            params![bytes(&linked.root), id],
                        )?;
                    } else if p.get("base_ref").is_some() {
                        git::resolve_commit(&repository(tx, &id)?.root, base)?;
                    }
                    tx.execute("UPDATE projects SET name=?1,base_ref=?2,state=?3,revision=revision+1,updated_ms=?4 WHERE id=?5",
                    params![name,base,state,now(),id])?;
                    let mut result = query_project(tx, &id)?;
                    result["event_seq"] =
                        store::event(tx, "project.updated", "project", &id, rev + 1, &id, &result)?
                            .into();
                    Ok(result)
                })
            }
            "worktree.create" | "worktree.remove" => self.worktree_command(namespace, method, p),
            "request.list" => crate::requests::list(&self.db, p),
            "request.reply" | "request.cancel" => {
                crate::requests::decide(&mut self.db, namespace, method, p)
            }
            "run.continue" | "run.finish" | "run.interrupt" => {
                crate::runner::control(&mut self.db, namespace, method, p)
            }
            "review.decide" => crate::review::decide(&mut self.db, &self.epoch, namespace, p),
            "review.decision" => crate::review::decision(&self.db, p),
            "review.start" | "review.get" | "review.list" => {
                crate::review::dispatch(&mut self.db, namespace, method, p)
            }
            "run.diagnose" => crate::recovery::inspect(&self.db, p),
            "run.reconcile" => crate::recovery::reconcile(&mut self.db, namespace, p),
            "run.transcript" => crate::runner::transcript(&self.db, p),
            "diff.snapshot"
            | "diff.get"
            | "diff.list"
            | "diff.page"
            | "diff.file"
            | "diff.untracked"
            | "diff.comment.add"
            | "diff.comment.update"
            | "diff.comment.list" => crate::diff::dispatch(self, namespace, method, p),
            "run.get" | "run.list" | "session.get" | "turn.get" | "turn.list" => {
                crate::runner::query(&self.db, method, p)
            }
            _ => crate::tasks::dispatch(self, namespace, method, p),
        }
    }

    pub(super) fn provision_workflow_branches(&mut self, provider: &str, time: i64) -> Result<()> {
        let ids = {
            let mut query = self.db.prepare(
                "SELECT o.id FROM operation_intents o JOIN nodes n ON n.worktree_id=o.resource_id
                 JOIN executions e ON e.id=n.execution_id JOIN tasks t ON t.id=e.task_id
                 JOIN projects p ON p.id=t.project_id JOIN workflow_revisions wr ON wr.id=e.workflow_revision_id
                 JOIN agent_revisions ar ON ar.id=n.agent_revision_id
                 WHERE o.kind='worktree.create' AND o.state='planned' AND n.state='ready'
                  AND json_extract(n.config_json,'$.workspace')='branch_write'
                  AND e.state IN ('queued','running') AND e.desired_state='run' AND t.desired_state='run'
                  AND e.not_before_ms<=?2 AND n.ready_at_ms<=?2
                  AND ar.revoked_ms IS NULL AND wr.revoked_ms IS NULL AND p.state='enabled'
                  AND json_extract(ar.definition_json,'$.definition.provider')=?1
                  AND NOT EXISTS(SELECT 1 FROM nodes b WHERE b.execution_id=e.id AND b.state='blocked')
                  AND NOT EXISTS(SELECT 1 FROM workflow_execution_control WHERE execution_id=e.id)
                  AND NOT EXISTS(SELECT 1 FROM workflow_node_control c WHERE c.node_id=n.id)
                  AND (SELECT paused FROM scheduler_control WHERE singleton=1)=0
                  AND NOT EXISTS(SELECT 1 FROM task_dependencies d JOIN tasks a ON a.id=d.requires_task_id
                    WHERE d.task_id=t.id AND a.state!='succeeded')
                 ORDER BY e.created_ms,n.node_key LIMIT 2",
            )?;
            query
                .query_map(params![provider, time], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in ids {
            self.process(&id)?;
        }
        Ok(())
    }

    fn worktree_command(&mut self, namespace: &str, method: &str, p: &Value) -> Result<Value> {
        let managed = self.root.join("worktrees");
        let epoch = self.epoch.clone();
        let result = store::mutate(&mut self.db, namespace, method, p, |tx| {
            let op = Uuid::new_v4().to_string();
            let create = method == "worktree.create";
            let (id, project_id, rev) = if create {
                let project_id = uuid(p, "project_id")?;
                let project = query_project(tx, &project_id)?;
                revision(p, project["revision"].as_i64().unwrap())?;
                ensure!(
                    project["state"] == "enabled",
                    "invalid_state: project is paused or archived"
                );
                let repo = repository(tx, &project_id)?;
                let base = p["base_oid"]
                    .as_str()
                    .or_else(|| p["base_ref"].as_str())
                    .unwrap_or(project["base_ref"].as_str().unwrap());
                let oid = git::resolve_commit(&repo.root, base)?;
                ensure!(
                    p["base_oid"].is_null() || p["base_oid"] == oid,
                    "base_oid must be a full commit ID"
                );
                let id = Uuid::new_v4().to_string();
                let dir = managed.join(&id);
                let branch = format!("refs/heads/wmcterm/{id}");
                tx.execute(
                    "INSERT INTO worktrees VALUES (?1,?2,?3,?3,?4,?5,'managed','creating',1,?6,?6)",
                    params![id, project_id, bytes(&dir), branch, oid, now()],
                )?;
                (id, project_id, 1)
            } else {
                let id = uuid(p, "worktree_id")?;
                let value = tx.query_row(
                    &format!("{TREE} WHERE id=?1 AND origin='managed'"),
                    [&id],
                    tree,
                )?;
                let rev = value["revision"].as_i64().unwrap();
                revision(p, rev)?;
                let bound: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM executions WHERE primary_worktree_id=?1 AND state IN ('queued','running','blocked','awaiting_review','cancelling'))
                      OR EXISTS(SELECT 1 FROM nodes n JOIN executions e ON e.id=n.execution_id
                        WHERE n.worktree_id=?1 AND e.state IN ('queued','running','blocked','awaiting_review','cancelling'))
                      OR EXISTS(SELECT 1 FROM worktree_claims WHERE worktree_id=?1)
                      OR EXISTS(SELECT 1 FROM diff_snapshots WHERE worktree_id=?1 AND status IN ('pending','capturing'))",[&id],|r|r.get(0))?;
                ensure!(
                    !bound,
                    "invalid_state: worktree is bound to an active execution"
                );
                ensure!(
                    value["state"] == "ready",
                    "invalid_state: worktree is not ready"
                );
                tx.execute("UPDATE worktrees SET state='removing',revision=revision+1,updated_ms=?1 WHERE id=?2",params![now(),id])?;
                (
                    id,
                    value["project_id"].as_str().unwrap().to_owned(),
                    rev + 1,
                )
            };
            tx.execute("INSERT INTO operation_intents VALUES (?1,?2,'worktree',?3,?4,NULL,'planned','{}',NULL,?5,?5)",
                params![op,method,id,epoch,now()])?;
            let seq = store::event(
                tx,
                method,
                "worktree",
                &id,
                rev,
                &project_id,
                &json!({"operation_id":op}),
            )?;
            Ok(json!({"operation_id":op,"worktree_id":id,"state":"planned","event_seq":seq}))
        })?;
        let id = result["operation_id"].as_str().unwrap();
        self.process(id)?;
        Ok(result)
    }

    pub fn recover(&mut self) -> Result<()> {
        crate::recovery::quarantine_previous_epoch(&mut self.db, &self.epoch)?;
        let ids: Vec<String> = {
            let mut query = self.db.prepare("SELECT id FROM operation_intents WHERE kind IN ('worktree.create','worktree.remove') AND state IN ('planned','dispatching')
                AND (state='dispatching' OR NOT EXISTS(SELECT 1 FROM nodes n WHERE n.worktree_id=operation_intents.resource_id
                      AND json_extract(n.config_json,'$.workspace')='branch_write'))
                ORDER BY created_ms,id")?;
            query
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            self.process(&id)?;
        }
        self.check_registered_worktrees()
    }

    fn check_registered_worktrees(&mut self) -> Result<()> {
        let rows = {
            let mut statement = self.db.prepare(
                "SELECT project_id,id,path,branch_ref,revision FROM worktrees WHERE state='ready' AND origin='managed' ORDER BY project_id,id",
            )?;
            statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut repositories = std::collections::HashMap::new();
        for (project, id, raw_path, branch, revision) in rows {
            let checked = repositories.entry(project.clone()).or_insert_with(|| {
                let repo = repository(&self.db, &project)?;
                let entries = git::worktrees(&repo.root)?;
                Ok::<_, anyhow::Error>((repo, entries))
            });
            let dir = path(raw_path);
            let verified = checked.as_ref().is_ok_and(|(repo, entries)| {
                dir == self.root.join("worktrees").join(&id)
                    && entries
                        .iter()
                        .any(|entry| entry.path == dir && entry.branch.as_deref() == Some(&branch))
                    && git::discover(&dir)
                        .is_ok_and(|linked| linked.root == dir && linked.identity == repo.identity)
            });
            if !verified {
                let tx = self.db.transaction()?;
                tx.execute("UPDATE worktrees SET state='needs_attention',revision=revision+1,updated_ms=?1 WHERE id=?2",
                    params![now(),id])?;
                store::event(
                    &tx,
                    "worktree.inconsistent",
                    "worktree",
                    &id,
                    revision + 1,
                    &project,
                    &json!({"diagnostic":"registered worktree no longer matches Git and filesystem state"}),
                )?;
                tx.commit()?;
            }
        }
        Ok(())
    }

    fn operation(&self, id: &str) -> Result<Value> {
        Ok(self.db.query_row("SELECT kind,resource_id,state,outcome_json FROM operation_intents WHERE id=?1",[id],|r| {
            let outcome:Option<String>=r.get(3)?;
            Ok(json!({"id":id,"kind":r.get::<_,String>(0)?,"worktree_id":r.get::<_,String>(1)?,
                "state":r.get::<_,String>(2)?,"outcome":outcome.and_then(|x|serde_json::from_str::<Value>(&x).ok())}))
        })?)
    }

    fn process(&mut self, op: &str) -> Result<()> {
        let (method, id, state): (String, String, String) = self.db.query_row(
            "SELECT kind,resource_id,state FROM operation_intents WHERE id=?1",
            [op],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if !matches!(state.as_str(), "planned" | "dispatching") {
            return Ok(());
        }
        let (project, raw, branch, oid, rev): (String, Vec<u8>, String, String, i64) =
            self.db.query_row(
                "SELECT project_id,path,branch_ref,base_oid,revision FROM worktrees WHERE id=?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        let dir = path(raw);
        ensure!(
            dir == self
                .root
                .join("worktrees")
                .join(Uuid::parse_str(&id)?.to_string()),
            "unexpected managed path"
        );
        let managed = dir.parent().unwrap();
        ensure!(
            fs::canonicalize(managed)? == managed,
            "managed worktree root changed"
        );
        let create = method == "worktree.create";
        ensure!(
            create || method == "worktree.remove",
            "unsupported operation"
        );
        let attempt = (|| -> Result<()> {
            let repo = repository(&self.db, &project)?;
            let entries = git::worktrees(&repo.root)?;
            let before = entries.iter().find(|entry| entry.path == dir);
            if state == "planned" {
                if create {
                    ensure!(
                        query_project(&self.db, &project)?["state"] == "enabled",
                        "project is paused or archived"
                    );
                    ensure!(before.is_none(), "worktree path is already registered");
                } else {
                    ensure!(
                        before.is_some_and(|entry| entry.branch.as_deref() == Some(&branch)),
                        "worktree branch or path changed"
                    );
                    let linked = git::discover(&dir)?;
                    ensure!(
                        linked.identity == repo.identity && linked.root == dir,
                        "worktree identity changed"
                    );
                }
                self.db.execute(
                    "UPDATE operation_intents SET state='dispatching',updated_ms=?1 WHERE id=?2",
                    params![now(), op],
                )?;
                if create {
                    git::add(&repo.root, &dir, &branch, &oid)?;
                } else {
                    git::remove(&repo.root, &dir)?;
                }
            }
            let entries = git::worktrees(&repo.root)?;
            let entry = entries.iter().find(|entry| entry.path == dir);
            if create {
                ensure!(
                    entry.is_some_and(|e| e.branch.as_deref() == Some(&branch) && e.head == oid),
                    "creation result has not been verified"
                );
                let linked = git::discover(&dir)?;
                ensure!(
                    linked.identity == repo.identity && linked.root == dir,
                    "created worktree identity mismatch"
                );
            } else {
                ensure!(
                    entry.is_none()
                        && fs::symlink_metadata(&dir)
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
                    "removal result has not been verified"
                );
            }
            Ok(())
        })();
        let (op_state, tree_state, diagnostic) = match attempt {
            Ok(()) => ("done", if create { "ready" } else { "removed" }, None),
            Err(error) => {
                let reason = error.to_string();
                let safe_remove_error = !create
                    && state == "planned"
                    && (reason == "worktree is locked"
                        || reason == "worktree contains changes or untracked/ignored files"
                        || reason == "worktree contains submodules");
                if safe_remove_error {
                    ("failed", "ready", Some(reason))
                } else {
                    ("uncertain", "needs_attention", Some(reason))
                }
            }
        };
        let tx = self.db.transaction()?;
        let outcome = json!({"diagnostic":diagnostic,"worktree_state":tree_state});
        tx.execute(
            "UPDATE operation_intents SET state=?1,outcome_json=?2,updated_ms=?3 WHERE id=?4",
            params![op_state, outcome.to_string(), now(), op],
        )?;
        tx.execute(
            "UPDATE worktrees SET state=?1,revision=revision+1,updated_ms=?2 WHERE id=?3",
            params![tree_state, now(), id],
        )?;
        store::event(
            &tx,
            "worktree.reconciled",
            "worktree",
            &id,
            rev + 1,
            &project,
            &outcome,
        )?;
        tx.commit()?;
        Ok(())
    }
}
