//! Native Task and Run workspace projections for the independent orchestration service.

use crate::i18n::Language;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub(crate) enum View {
    Projects,
    Tasks(String),
    Task(String),
    Agents {
        task: String,
        project: String,
        revision: i64,
        parent: Option<String>,
    },
    Run {
        id: String,
        task: String,
        after_seq: i64,
    },
}

impl View {
    pub(crate) fn title(&self, language: Language) -> &'static str {
        let title = match self {
            Self::Projects => ("Project tasks", "项目任务"),
            Self::Tasks(_) => ("Tasks", "任务"),
            Self::Task(_) => ("Task and execution", "任务与执行批次"),
            Self::Agents { .. } => ("Select an Agent revision", "选择 Agent 修订版"),
            Self::Run { .. } => ("Run and transcript", "运行与记录"),
        };
        label(language, title.0, title.1)
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Show(View),
    Command {
        method: &'static str,
        params: Value,
        view: View,
    },
    Prompt(Prompt),
    None,
}

#[derive(Clone, Debug)]
pub(crate) enum Prompt {
    TaskTitle(String),
    TaskSpec(String, String),
    Reconcile {
        run: String,
        revision: i64,
        view: View,
    },
    Answers {
        request: String,
        revision: i64,
        view: View,
    },
    Continue {
        run: String,
        session: String,
        revision: i64,
        view: View,
    },
}

impl Prompt {
    pub(crate) fn label(&self, lang: Language) -> &'static str {
        match self {
            Self::TaskTitle(_) => label(lang, "Task title", "任务标题"),
            Self::TaskSpec(..) => label(lang, "Task instructions", "任务说明"),
            Self::Reconcile { .. } => label(
                lang,
                "Record the checked effects and authorize release",
                "记录已核查的副作用并授权解除写租约",
            ),
            Self::Answers { .. } => label(
                lang,
                "Enter answers as a JSON object",
                "以 JSON 对象输入答案",
            ),
            Self::Continue { .. } => label(lang, "Continue with a message", "输入继续执行的消息"),
        }
    }

    pub(crate) fn submit(self, input: String) -> Action {
        match self {
            Self::TaskTitle(project) => Action::Prompt(Self::TaskSpec(project, input)),
            Self::TaskSpec(project, title) => command(
                "task.create",
                json!({"project_id":project,
                 "title":title,"spec":input}),
                View::Tasks(project),
            ),
            Self::Reconcile {
                run,
                revision,
                view,
            } => command(
                "run.reconcile",
                json!({"run_id":run,"expected_revision":revision,"operator_note":input,"decision":"release_for_retry"}),
                view,
            ),
            Self::Answers {
                request,
                revision,
                view,
            } => match serde_json::from_str::<Value>(&input) {
                Ok(answers) => command(
                    "request.reply",
                    json!({"request_id":request,"expected_revision":revision,
                        "decision":"answers","answers":answers}),
                    view,
                ),
                Err(_) => Action::Prompt(Self::Answers {
                    request,
                    revision,
                    view,
                }),
            },
            Self::Continue {
                run,
                session,
                revision,
                view,
            } => command(
                "run.continue",
                json!({"run_id":run,"session_id":session,"expected_revision":revision,"text":input}),
                view,
            ),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Row {
    pub title: String,
    pub action: Action,
}

pub(crate) fn label(lang: Language, en: &'static str, zh: &'static str) -> &'static str {
    if lang == Language::SimplifiedChinese {
        zh
    } else {
        en
    }
}

fn item(title: impl Into<String>, action: Action) -> Row {
    Row {
        title: title.into(),
        action,
    }
}
fn show(title: impl Into<String>, view: View) -> Row {
    item(title, Action::Show(view))
}
fn command(method: &'static str, mut params: Value, view: View) -> Action {
    params["idempotency_key"] = json!(uuid::Uuid::new_v4());
    Action::Command {
        method,
        params,
        view,
    }
}
fn rpc(method: &str, params: Value) -> Result<Value, String> {
    wmcterm_orchestration::call(method, params)
}
fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}
fn number(value: &Value, key: &str) -> i64 {
    value[key].as_i64().unwrap_or_default()
}
fn items(page: &Value) -> impl Iterator<Item = &Value> {
    page["items"].as_array().into_iter().flatten()
}

pub(crate) fn load(view: &View, lang: Language) -> Result<Vec<Row>, String> {
    let t = |en, zh| label(lang, en, zh);
    let mut rows = vec![show(t("Refresh", "刷新"), view.clone())];
    match view {
        View::Projects => {
            let status = rpc("scheduler.status", json!({}))?;
            let label = if status["paused"] == true {
                t("Resume scheduler", "恢复调度")
            } else {
                t("Pause scheduler", "暂停调度")
            };
            let method = if status["paused"] == true {
                "scheduler.resume"
            } else {
                "scheduler.pause"
            };
            rows.push(item(
                label,
                command(
                    method,
                    json!({"expected_revision":status["revision"]}),
                    view.clone(),
                ),
            ));
            if status["dispatch_enabled"] == false {
                rows.push(item(
                    t(
                        "Production execution is locked pending isolation verification",
                        "生产执行已锁定，等待隔离验证",
                    ),
                    Action::None,
                ));
            }
            for project in items(&rpc("project.list", json!({"limit":100}))?) {
                rows.push(show(
                    text(project, "name"),
                    View::Tasks(text(project, "id")),
                ));
            }
        }
        View::Tasks(project) => {
            rows.push(show(t("Projects", "项目"), View::Projects));
            rows.push(item(
                t("Create draft task", "创建任务草稿"),
                Action::Prompt(Prompt::TaskTitle(project.clone())),
            ));
            for task in items(&rpc(
                "task.list",
                json!({"project_id":project,"limit":100}),
            )?) {
                rows.push(show(
                    format!("{} · {}", text(task, "title"), text(task, "state")),
                    View::Task(text(task, "id")),
                ));
            }
        }
        View::Task(id) => {
            let task = rpc("task.get", json!({"task_id":id}))?;
            let project = text(&task, "project_id");
            let state = text(&task, "state");
            let execution = text(&task, "execution_id");
            rows.insert(
                0,
                item(
                    format!("{} · {}", text(&task, "title"), state),
                    Action::None,
                ),
            );
            rows.push(show(
                t("All project tasks", "项目任务列表"),
                View::Tasks(project.clone()),
            ));
            if matches!(state.as_str(), "draft" | "failed" | "cancelled") {
                rows.push(show(
                    if state == "draft" {
                        t("Select Agent and enqueue", "选择 Agent 并入队")
                    } else {
                        t("Select Agent and retry", "选择 Agent 并重试")
                    },
                    View::Agents {
                        task: id.clone(),
                        project,
                        revision: number(&task, "revision"),
                        parent: (!execution.is_empty()).then_some(execution.clone()),
                    },
                ));
            }
            if matches!(state.as_str(), "queued" | "running") {
                rows.push(item(
                    t("Cancel task", "取消任务"),
                    command(
                        "task.cancel",
                        json!({"task_id":id,"execution_id":execution,
                    "expected_revision":task["revision"]}),
                        view.clone(),
                    ),
                ));
            }
            if !execution.is_empty() {
                let execution = rpc("execution.get", json!({"execution_id":execution}))?;
                for node in execution["nodes"].as_array().into_iter().flatten() {
                    let list = rpc("run.list", json!({"node_id":node["id"]}))?;
                    for run in items(&list) {
                        rows.push(show(
                            format!(
                                "{} {} · {}",
                                t("Run", "运行"),
                                run["generation"],
                                text(run, "state")
                            ),
                            View::Run {
                                id: text(run, "id"),
                                task: id.clone(),
                                after_seq: 0,
                            },
                        ));
                    }
                }
            }
        }
        View::Agents {
            task,
            project,
            revision,
            parent,
        } => {
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            let list = rpc(
                "agent_definition.list",
                json!({"project_id":project,"limit":50}),
            )?;
            for agent in items(&list) {
                let mut params = json!({"task_id":task,"expected_revision":revision,"agent_revision_id":agent["id"]});
                let method = if let Some(parent) = parent {
                    params["parent_execution_id"] = json!(parent);
                    "task.retry"
                } else {
                    "task.enqueue"
                };
                rows.push(item(
                    format!("{} · v{}", text(agent, "key"), agent["version"]),
                    command(method, params, View::Task(task.clone())),
                ));
            }
        }
        View::Run {
            id,
            task,
            after_seq,
        } => {
            let run = rpc("run.get", json!({"run_id":id}))?;
            let session = text(&run, "session_id");
            rows.insert(
                0,
                item(
                    format!("{} · {}", t("Run", "运行"), text(&run, "state")),
                    Action::None,
                ),
            );
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            if let Some(reason) = run["reason_code"].as_str() {
                rows.push(item(reason, Action::None));
            }
            if run["state"] == "uncertain" {
                let diagnostic = rpc("run.diagnose", json!({"run_id":id}))?;
                let proof = &diagnostic["evidence"];
                for (key, title) in [
                    (
                        "scope_empty",
                        t("Runner scope empty", "Runner 作用域已清空"),
                    ),
                    (
                        "git_baseline_clean",
                        t("Git baseline clean", "Git 基线干净"),
                    ),
                    (
                        "connections_closed",
                        t("Old connections closed", "旧连接已关闭"),
                    ),
                    (
                        "side_effects_bounded",
                        t("Known operation scope", "已核实操作范围"),
                    ),
                ] {
                    rows.push(item(
                        format!(
                            "{title} · {}",
                            if proof[key] == true {
                                t("verified", "已验证")
                            } else {
                                t("pending", "待核实")
                            }
                        ),
                        Action::None,
                    ));
                }
                for intent in diagnostic["operation_intents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    rows.push(item(
                        format!("{} · {}", text(intent, "kind"), text(intent, "state")),
                        Action::None,
                    ));
                }
                if diagnostic["can_release_for_retry"] == true {
                    rows.push(item(
                        t("Reconcile and release for retry", "协调并释放租约"),
                        Action::Prompt(Prompt::Reconcile {
                            run: id.clone(),
                            revision: number(&run, "revision"),
                            view: view.clone(),
                        }),
                    ));
                }
            }
            if run["state"] == "waiting_input" {
                rows.push(item(
                    t("Continue", "继续"),
                    Action::Prompt(Prompt::Continue {
                        run: id.clone(),
                        session: session.clone(),
                        revision: number(&run, "revision"),
                        view: view.clone(),
                    }),
                ));
                rows.push(item(t("Finish","结束"),command("run.finish",
                    json!({"run_id":id,"session_id":session,"expected_revision":run["revision"]}),view.clone())));
            }
            for request in items(&rpc("request.list", json!({"run_id":id}))?) {
                if request["state"] != "pending" {
                    continue;
                }
                if request["summary"]["scope"] == "workspace_read" {
                    rows.push(item(t("Approve reading this worktree for one turn","允许本轮读取当前工作目录"),
                        command("request.reply",json!({"request_id":request["id"],"expected_revision":request["revision"],
                            "decision":"allow_once"}),view.clone())));
                }
                if request["method"] == "item/tool/requestUserInput" {
                    for question in request["summary"]["questions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                    {
                        rows.push(item(
                            format!("{} · {}", text(question, "id"), text(question, "question")),
                            Action::None,
                        ));
                    }
                    rows.push(item(
                        t("Respond to user input request", "回应输入请求"),
                        Action::Prompt(Prompt::Answers {
                            request: text(request, "id"),
                            revision: number(request, "revision"),
                            view: view.clone(),
                        }),
                    ));
                }
                rows.push(item(t("Decline pending request","拒绝待处理请求"),command("request.reply",
                    json!({"request_id":request["id"],"expected_revision":request["revision"],"decision":"decline"}),view.clone())));
            }
            if let Some(wall) = run["resources"]["wall_ms"].as_i64() {
                rows.push(item(
                    format!(
                        "{} {wall} ms · CPU {} µs · {} {}",
                        t("Duration", "用时"),
                        run["resources"]["cpu_usec"],
                        t("Memory bytes", "内存字节"),
                        run["resources"]["cgroup_memory_peak"]
                    ),
                    Action::None,
                ));
            }
            let budget = &run["token_budget"];
            if let Some(limit) = budget["limit_tokens"].as_i64() {
                let usage = budget["reported_tokens"].as_i64().map_or_else(
                    || t("unknown", "未知").to_owned(),
                    |tokens| tokens.to_string(),
                );
                let mut summary =
                    format!("{} {usage}/{limit}", t("Soft Token budget", "Token 软预算"));
                if let Some(excess) = budget["overshoot_tokens"]
                    .as_i64()
                    .filter(|value| *value > 0)
                {
                    summary.push_str(&format!(" · {} {excess}", t("Over budget by", "超额")));
                }
                rows.push(item(summary, Action::None));
            }
            if !session.is_empty() {
                let attached = rpc("session.get", json!({"session_id":session}))?;
                rows.push(item(
                    format!(
                        "{} · {} · {}",
                        t("Session", "会话"),
                        text(&attached, "provider"),
                        text(&attached, "state")
                    ),
                    Action::None,
                ));
                if let Some(tokens) = attached["thread_total_tokens"].as_i64() {
                    rows.push(item(
                        format!("{} {tokens}", t("Session tokens", "会话 Token")),
                        Action::None,
                    ));
                }
                let turns = rpc("turn.list", json!({"session_id":session}))?;
                for turn in items(&turns) {
                    if run["state"] == "running" && turn["state"] == "running" {
                        rows.push(item(
                            t("Interrupt current Turn", "中断当前轮次"),
                            command(
                                "run.interrupt",
                                json!({"run_id":id,"session_id":session,"active_turn_id":turn["id"],
                                "expected_revision":run["revision"]}),
                                view.clone(),
                            ),
                        ));
                    }
                    rows.push(item(
                        format!(
                            "{} · {} · {} {}",
                            t("Turn", "轮次"),
                            text(turn, "state"),
                            t("Tokens", "Token"),
                            turn["usage"]["total_tokens"]
                        ),
                        Action::None,
                    ));
                }
            }
            if *after_seq != 0 {
                rows.push(show(
                    t("First transcript page", "记录首页"),
                    View::Run {
                        id: id.clone(),
                        task: task.clone(),
                        after_seq: 0,
                    },
                ));
            }
            let transcript = rpc(
                "run.transcript",
                json!({"run_id":id,"after_seq":after_seq,"limit":25}),
            )?;
            if transcript["items"]
                .as_array()
                .is_some_and(|list| list.len() == 25)
            {
                rows.push(show(
                    t("Next transcript page", "下一页记录"),
                    View::Run {
                        id: id.clone(),
                        task: task.clone(),
                        after_seq: number(&transcript, "after_seq"),
                    },
                ));
            }
            for output in items(&transcript) {
                if let Some(tool) = output["item"]["tool"].as_str() {
                    rows.push(item(
                        format!(
                            "{} · {} · {}",
                            t("Tool", "工具"),
                            tool,
                            text(&output["item"], "status")
                        ),
                        Action::None,
                    ));
                }
                let delta = text(&output["item"], "delta");
                for line in delta.lines().take(10) {
                    rows.push(item(
                        line.chars()
                            .filter(|c| !c.is_control())
                            .take(200)
                            .collect::<String>(),
                        Action::None,
                    ));
                }
            }
        }
    }
    Ok(rows)
}
