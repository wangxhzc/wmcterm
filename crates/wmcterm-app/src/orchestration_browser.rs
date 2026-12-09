//! Native Task and Run workspace projections for the independent orchestration service.

use crate::{
    i18n::Language,
    production_setup::{self, Operation, Setup},
};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum View {
    Projects,
    Project(String),
    Tasks(String),
    TaskPage {
        project: String,
        state: Option<&'static str>,
        page: Option<String>,
    },
    CodexSetup(Setup),
    RetryPreview(Value),
    TestRecipes {
        project: String,
        page: Option<String>,
    },
    TestRecipe {
        project: String,
        reference: String,
    },
    Task(String),
    History {
        project: String,
        task: String,
        state: Option<&'static str>,
        before: Option<i64>,
        previous: Vec<Option<i64>>,
    },
    Agents {
        task: String,
        project: String,
        revision: i64,
        parent: Option<String>,
    },
    WorkflowCatalog {
        task: String,
        project: String,
        revision: i64,
        parent: Option<String>,
        page: Option<String>,
    },
    WorkflowDag {
        execution: String,
        task: String,
    },
    WorkflowNode {
        execution: String,
        task: String,
        id: String,
    },
    Artifact {
        execution: String,
        task: String,
        node: String,
        name: String,
        offset: u64,
    },
    Run {
        id: String,
        task: String,
        after_seq: i64,
        follow: bool,
    },
    Snapshots {
        execution: String,
        task: String,
    },
    Diff {
        snapshot: String,
        execution: String,
        task: String,
        after: i64,
        directory: String,
    },
    Reviews {
        execution: String,
        task: String,
    },
    ReviewAgents {
        snapshot: String,
        execution: String,
        task: String,
    },
    Review {
        id: String,
        execution: String,
        task: String,
    },
    Patch {
        snapshot: String,
        execution: String,
        task: String,
        file: i64,
        offset: i64,
        split: bool,
        directory: String,
    },
}

impl View {
    pub(crate) fn native_execution(&self) -> bool {
        matches!(
            self,
            Self::History { .. }
                | Self::RetryPreview(_)
                | Self::WorkflowDag { .. }
                | Self::WorkflowNode { .. }
                | Self::Artifact { .. }
                | Self::Run { .. }
                | Self::Snapshots { .. }
                | Self::Diff { .. }
                | Self::Reviews { .. }
                | Self::Review { .. }
                | Self::Patch { .. }
        )
    }

    pub(crate) fn history(project: String, task: String) -> Self {
        Self::History {
            project,
            task,
            state: None,
            before: None,
            previous: Vec::new(),
        }
    }

    pub(crate) fn title(&self, language: Language) -> &'static str {
        let title = match self {
            Self::Projects => ("Project tasks", "项目任务"),
            Self::Project(_) => ("Project overview", "项目概览"),
            Self::CodexSetup(_) => ("Background Codex", "后台 Codex"),
            Self::TestRecipes { .. } => ("Project test recipes", "项目测试配方"),
            Self::TestRecipe { .. } => ("Test recipe revision", "测试配方修订版"),
            Self::RetryPreview(_) => ("Selective retry preview", "选择性重跑预览"),
            Self::Tasks(_) | Self::TaskPage { .. } => ("Tasks", "任务"),
            Self::Task(_) => ("Task and execution", "任务与执行批次"),
            Self::History { .. } => ("Execution history", "执行批次历史"),
            Self::Agents { .. } => ("Select an Agent revision", "选择 Agent 修订版"),
            Self::WorkflowCatalog { .. } => ("Workflow revisions", "工作流修订版"),
            Self::WorkflowDag { .. } => ("Workflow dependencies", "工作流依赖"),
            Self::WorkflowNode { .. } => ("Workflow node", "工作流节点"),
            Self::Artifact { .. } => ("Workflow artifact", "工作流工件"),
            Self::Run { .. } => ("Run and transcript", "运行与记录"),
            Self::Snapshots { .. } => ("Diff snapshots", "变更快照"),
            Self::Diff { .. } => ("Changed files", "变更文件"),
            Self::Reviews { .. } => ("Review history", "审查历史"),
            Self::ReviewAgents { .. } => ("Select Reviewer revision", "选择 Reviewer 修订版"),
            Self::Review { .. } => ("Snapshot review", "快照审查"),
            Self::Patch { .. } => ("File diff", "文件差异"),
        };
        label(language, title.0, title.1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    Show(View),
    Command {
        method: &'static str,
        params: Value,
        view: View,
    },
    Prompt(Prompt),
    OpenCheckout {
        name: String,
        path: String,
    },
    Production(Operation, Setup),
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Prompt {
    TaskTitle(String),
    TaskSpec(String, String),
    EditTask {
        id: String,
        revision: i64,
        title: String,
        spec: String,
        priority: i64,
        field: &'static str,
    },
    CodexExecutable(Setup),
    CodexPort(Setup),
    ConfirmProduction(Operation, Setup),
    RetryNodes {
        task: String,
        revision: i64,
        workflow: String,
        parent: String,
    },
    WorkflowInputs {
        task: String,
        revision: i64,
        workflow: String,
        parent: Option<String>,
        selected: Option<Vec<String>>,
    },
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
    ReviewDecision {
        params: Value,
        view: View,
    },
    DiffComment {
        params: Value,
        view: View,
        editing: bool,
    },
}

impl Prompt {
    pub(crate) fn label(&self, lang: Language) -> &'static str {
        match self {
            Self::TaskTitle(_) => label(lang, "Task title", "任务标题"),
            Self::TaskSpec(..) => label(lang, "Task instructions", "任务说明"),
            Self::EditTask { field: "title", .. } => label(lang, "Task title", "任务标题"),
            Self::EditTask {
                field: "priority", ..
            } => label(lang, "Priority (1–5)", "优先级（1–5）"),
            Self::EditTask { .. } => label(lang, "Task instructions", "任务说明"),
            Self::CodexExecutable(_) => label(
                lang,
                "Absolute path to supported Codex executable",
                "输入支持的 Codex 可执行文件绝对路径",
            ),
            Self::CodexPort(_) => label(
                lang,
                "Port of your existing local CONNECT proxy",
                "输入已有本机 CONNECT 代理的端口",
            ),
            Self::ConfirmProduction(Operation::Enable, _) => label(
                lang,
                "Type ENABLE to allow queued tasks to run when the service starts",
                "输入 ENABLE 确认服务启动后可执行排队任务",
            ),
            Self::ConfirmProduction(Operation::Start, _) => label(
                lang,
                "Type START to start the service; enabled dispatch can run queued tasks",
                "输入 START 启动服务，已启用的派发可执行排队任务",
            ),
            Self::ConfirmProduction(_, _) => label(
                lang,
                "Type CONFIRM to apply this action",
                "输入 CONFIRM 执行此操作",
            ),
            Self::RetryNodes { .. } => label(
                lang,
                "Node keys, separated by spaces",
                "输入节点标识，以空格分隔",
            ),
            Self::WorkflowInputs { .. } => label(
                lang,
                "Workflow inputs as JSON",
                "以 JSON 对象输入工作流参数",
            ),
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
            Self::ReviewDecision { .. } => {
                label(lang, "Record review decision note", "填写审查决定说明")
            }
            Self::DiffComment { editing, .. } => {
                if *editing {
                    label(lang, "Revise snapshot comment", "修改快照评论")
                } else {
                    label(lang, "Add snapshot comment", "添加快照评论")
                }
            }
        }
    }

    pub(crate) fn initial(&self) -> String {
        match self {
            Self::EditTask {
                field: "title",
                title,
                ..
            } => title.clone(),
            Self::EditTask {
                field: "priority",
                priority,
                ..
            } => priority.to_string(),
            Self::EditTask { spec, .. } => spec.clone(),
            Self::CodexExecutable(setup) => setup.executable.clone(),
            Self::CodexPort(setup) => setup.port.clone(),
            _ => String::new(),
        }
    }

    pub(crate) fn submit(self, input: String) -> Action {
        match self {
            Self::CodexExecutable(mut setup) => {
                setup.executable = input.trim().to_owned();
                setup.notice = None;
                Action::Show(View::CodexSetup(setup))
            }
            Self::CodexPort(mut setup) => {
                setup.port = input.trim().to_owned();
                setup.notice = None;
                Action::Show(View::CodexSetup(setup))
            }
            Self::ConfirmProduction(operation, setup) => {
                let expected = match operation {
                    Operation::Enable => "ENABLE",
                    Operation::Start => "START",
                    _ => "CONFIRM",
                };
                if input.trim() == expected {
                    Action::Production(operation, setup)
                } else {
                    Action::Show(View::CodexSetup(setup))
                }
            }
            Self::EditTask {
                id,
                revision,
                field,
                ..
            } => {
                let mut params = json!({"task_id":id,"expected_revision":revision});
                params[field] = if field == "priority" {
                    input
                        .trim()
                        .parse::<i64>()
                        .ok()
                        .map_or(Value::Null, |priority| json!(priority))
                } else {
                    json!(input)
                };
                command("task.update", params, View::Task(id))
            }
            Self::TaskTitle(project) => Action::Prompt(Self::TaskSpec(project, input)),
            Self::TaskSpec(project, title) => command(
                "task.create",
                json!({"project_id":project,
                 "title":title,"spec":input}),
                View::Tasks(project),
            ),
            Self::RetryNodes {
                task,
                revision,
                workflow,
                parent,
            } => {
                let nodes: Vec<_> = input.split_whitespace().map(str::to_owned).collect();
                if nodes.is_empty() {
                    Action::Prompt(Self::RetryNodes {
                        task,
                        revision,
                        workflow,
                        parent,
                    })
                } else {
                    Action::Prompt(Self::WorkflowInputs {
                        task,
                        revision,
                        workflow,
                        parent: Some(parent),
                        selected: Some(nodes),
                    })
                }
            }
            Self::WorkflowInputs {
                task,
                revision,
                workflow,
                parent,
                selected,
            } => match serde_json::from_str::<serde_json::Map<String, Value>>(&input) {
                Ok(inputs) => {
                    let mut params = json!({"task_id":task,"expected_revision":revision,
                            "workflow_revision_id":workflow,"inputs":inputs});
                    let method = if let Some(parent) = parent {
                        params["parent_execution_id"] = json!(parent);
                        "task.retry"
                    } else {
                        "task.enqueue"
                    };
                    if let Some(selected) = selected {
                        params["selected_nodes"] = json!(selected);
                        return Action::Show(View::RetryPreview(params));
                    }
                    command(method, params, View::Task(task))
                }
                Err(_) => Action::Prompt(Self::WorkflowInputs {
                    task,
                    revision,
                    workflow,
                    parent,
                    selected,
                }),
            },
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
            Self::ReviewDecision { mut params, view } => {
                params["note"] = json!(input);
                command("review.decide", params, view)
            }
            Self::DiffComment {
                mut params,
                view,
                editing,
            } => {
                params["body"] = json!(input);
                command(
                    if editing {
                        "diff.comment.update"
                    } else {
                        "diff.comment.add"
                    },
                    params,
                    view,
                )
            }
        }
    }
}

#[derive(Debug, PartialEq)]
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
pub(crate) fn prepend_error(rows: &mut Vec<Row>, error: String) {
    rows.insert(0, item(error, Action::None));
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

fn state_label(state: &str, lang: Language) -> &str {
    match state {
        "enabled" => label(lang, "Enabled", "已启用"),
        "paused" => label(lang, "Paused", "已暂停"),
        "archived" => label(lang, "Archived", "已归档"),
        "ready" => label(lang, "Ready", "就绪"),
        "draft" => label(lang, "Draft", "草稿"),
        "queued" => label(lang, "Queued", "排队中"),
        "running" => label(lang, "Running", "运行中"),
        "blocked" => label(lang, "Blocked", "已阻塞"),
        "awaiting_review" => label(lang, "Awaiting review", "待审查"),
        "succeeded" => label(lang, "Succeeded", "已成功"),
        "failed" => label(lang, "Failed", "失败"),
        "cancelled" => label(lang, "Cancelled", "已取消"),
        state => state,
    }
}

fn dispatch_reason<'a>(status: &Value, lang: Language) -> &'a str {
    match status["reason_code"].as_str() {
        Some("production_dispatch_disabled") => {
            label(lang, "Background dispatch is off", "后台派发未启用")
        }
        Some("restore_requires_readmission") => label(
            lang,
            "Restored data requires readmission",
            "恢复数据后需要重新准入",
        ),
        Some("production_storage_unavailable") => {
            label(lang, "Background storage unavailable", "后台存储不可用")
        }
        Some("production_scope_unverified") => label(
            lang,
            "Previous runner ownership needs verification",
            "需要核查旧 Runner 进程归属",
        ),
        _ if status["dispatch_enabled"] == true => {
            label(lang, "Background dispatch enabled", "后台派发已启用")
        }
        _ => label(lang, "Background dispatch unavailable", "后台派发不可用"),
    }
}

fn load_tasks(
    project: &str,
    state: Option<&'static str>,
    page: Option<&str>,
    lang: Language,
) -> Result<Vec<Row>, String> {
    let t = |en, zh| label(lang, en, zh);
    let view = View::TaskPage {
        project: project.into(),
        state,
        page: page.map(str::to_owned),
    };
    let project_info = rpc("project.get", json!({"project_id":project}))?;
    let mut rows = vec![
        item(text(&project_info, "name"), Action::None),
        show(
            t("Project overview", "项目概览"),
            View::Project(project.into()),
        ),
        item(
            t("Create draft task", "创建任务草稿"),
            Action::Prompt(Prompt::TaskTitle(project.into())),
        ),
        show(t("Refresh", "刷新"), view),
    ];
    if state.is_some() {
        rows.push(show(
            t("Clear task status filter", "清除任务状态筛选"),
            View::Tasks(project.into()),
        ));
    } else {
        for state in [
            "draft",
            "queued",
            "running",
            "awaiting_review",
            "blocked",
            "failed",
            "succeeded",
            "cancelled",
        ] {
            rows.push(show(
                format!("{} · {}", t("Filter", "筛选"), state_label(state, lang)),
                View::TaskPage {
                    project: project.into(),
                    state: Some(state),
                    page: None,
                },
            ));
        }
    }
    let tasks = rpc(
        "task.list",
        json!({"project_id":project,"state":state,"page_token":page,"limit":40}),
    )?;
    for task in items(&tasks) {
        let task_state = text(task, "state");
        let mut title = format!(
            "{} · {} · P{}",
            text(task, "title"),
            state_label(&task_state, lang),
            number(task, "priority")
        );
        if let Some(execution_no) = task["execution_no"].as_i64() {
            let execution_state = text(task, "execution_state");
            title.push_str(&format!(
                " · {} #{execution_no} {}",
                t("Execution", "批次"),
                state_label(&execution_state, lang)
            ));
        }
        if let Some(worktree) = task["worktree_id"].as_str() {
            title.push_str(&format!(
                " · Worktree {}",
                worktree.chars().take(8).collect::<String>()
            ));
        }
        rows.push(show(title, View::Task(text(task, "id"))));
    }
    if items(&tasks).next().is_none() {
        rows.push(item(t("No matching tasks", "没有匹配的任务"), Action::None));
    }
    if let Some(token) = tasks["next_page_token"].as_str() {
        rows.push(show(
            t("Next page", "下一页"),
            View::TaskPage {
                project: project.into(),
                state,
                page: Some(token.into()),
            },
        ));
    }
    if page.is_some() {
        rows.push(show(
            t("First page", "返回第一页"),
            View::TaskPage {
                project: project.into(),
                state,
                page: None,
            },
        ));
    }
    Ok(rows)
}

fn load_setup(rows: &mut Vec<Row>, setup: &Setup, lang: Language) {
    let t = |en, zh| label(lang, en, zh);
    let setup = production_setup::remembered(setup);
    let refresh = show(t("Refresh", "刷新"), View::CodexSetup(setup.clone()));
    rows[0] = refresh;
    rows.push(show(t("Projects", "项目列表"), View::Projects));
    if let Some(notice) = &setup.notice {
        rows.insert(0, item(notice, Action::None));
    }
    if !cfg!(target_os = "linux") {
        rows.push(item(
            t(
                "Background Codex is available on Linux",
                "后台 Codex 支持 Linux",
            ),
            Action::None,
        ));
        return;
    }
    let service = production_setup::status(&setup);
    let state = service
        .as_ref()
        .map(|status| status.state.as_str())
        .unwrap_or("");
    rows.push(item(
        format!("{} · {state}", t("User service", "用户服务")),
        Action::None,
    ));
    match service.as_ref() {
        Ok(status) => {
            match &status.account {
                Ok(authenticated) => {
                    let auth = match authenticated {
                        Some(true) => t("Dedicated account authorized", "专用账户已授权"),
                        Some(false) => t("Dedicated account needs authorization", "专用账户待授权"),
                        None => t(
                            "Enter the Codex executable to check the account",
                            "输入 Codex 路径以查询专用账户",
                        ),
                    };
                    rows.push(item(auth, Action::None));
                }
                Err(error) => rows.push(item(format!("{error:#}"), Action::None)),
            }
            if status.configured {
                rows.push(item(
                    t("GUI dispatch override configured", "已配置 GUI 派发设置"),
                    Action::None,
                ));
            }
        }
        Err(error) => rows.push(item(error.to_string(), Action::None)),
    }
    rows.push(item(
        format!(
            "{} · {}",
            t("Codex executable", "Codex 可执行文件"),
            setup.executable
        ),
        Action::Prompt(Prompt::CodexExecutable(setup.clone())),
    ));
    rows.push(item(
        format!(
            "{} · {}",
            t("Local CONNECT proxy port", "本机 CONNECT 代理端口"),
            setup.port
        ),
        Action::Prompt(Prompt::CodexPort(setup.clone())),
    ));
    if matches!(state, "inactive" | "failed") {
        rows.push(item(
            t(
                "Authorize dedicated account in browser",
                "在浏览器授权专用账户",
            ),
            Action::Production(Operation::Login, setup.clone()),
        ));
        rows.push(item(
            t("Sign out dedicated account", "退出专用账户"),
            Action::Prompt(Prompt::ConfirmProduction(Operation::Logout, setup.clone())),
        ));
        let configured = service.as_ref().is_ok_and(|status| status.configured);
        let (title, operation) = if configured {
            (
                t("Disable background dispatch", "禁用后台派发"),
                Operation::Disable,
            )
        } else {
            (
                t(
                    "Configure and enable background dispatch",
                    "配置并启用后台派发",
                ),
                Operation::Enable,
            )
        };
        rows.push(item(
            title,
            Action::Prompt(Prompt::ConfirmProduction(operation, setup.clone())),
        ));
        rows.push(item(
            t("Start user service", "启动用户服务"),
            Action::Prompt(Prompt::ConfirmProduction(Operation::Start, setup.clone())),
        ));
    } else if state == "active" {
        rows.push(item(
            t("Drain and stop user service", "等待活动任务结束并停止服务"),
            Action::Prompt(Prompt::ConfirmProduction(Operation::Drain, setup.clone())),
        ));
    }
    rows.push(item(
        t("Check running service diagnostics", "查看后台服务诊断"),
        Action::Production(Operation::Diagnose, setup),
    ));
}

#[derive(Debug, PartialEq)]
pub(crate) enum Content {
    None,
    History {
        task: Value,
        page: Value,
    },
    Execution(Value),
    Node {
        node: Value,
        gate: Option<Value>,
    },
    Run {
        run: Value,
        turns: Value,
        transcript: Value,
        requests: Value,
    },
    Artifact(Value),
    Snapshot {
        details: Value,
        page: Value,
    },
    Collection(Value),
    Patch(Value),
    Review(Value),
    Retry(Value),
}

#[derive(Debug, PartialEq)]
pub(crate) struct Projection {
    pub rows: Vec<Row>,
    pub content: Content,
    pub operation_error: Option<String>,
}

impl Projection {
    pub(crate) fn same_view(&self, other: &Self) -> bool {
        self.operation_error == other.operation_error
            && self.content == other.content
            && self.rows.len() == other.rows.len()
            && self.rows.iter().zip(&other.rows).all(|(a, b)| {
                a.title == b.title
                    && match (&a.action, &b.action) {
                        (
                            Action::Command {
                                method: a,
                                params: left,
                                view: x,
                            },
                            Action::Command {
                                method: b,
                                params: right,
                                view: y,
                            },
                        ) => {
                            a == b
                                && x == y
                                && left
                                    .as_object()
                                    .zip(right.as_object())
                                    .is_some_and(|(l, r)| {
                                        l.len() == r.len()
                                            && l.iter().all(|(key, value)| {
                                                key == "idempotency_key"
                                                    || r.get(key) == Some(value)
                                            })
                                    })
                        }
                        _ => a.action == b.action,
                    }
            })
    }
}

pub(crate) const HISTORY_STATES: [&str; 8] = [
    "queued",
    "running",
    "blocked",
    "awaiting_review",
    "cancelling",
    "succeeded",
    "failed",
    "cancelled",
];

pub(crate) fn load(view: &View, lang: Language) -> Result<Projection, String> {
    let t = |en, zh| label(lang, en, zh);
    let mut rows = vec![show(t("Refresh", "刷新"), view.clone())];
    let mut content = Content::None;
    match view {
        View::Projects => {
            rows.push(show(
                t("Background Codex setup", "后台 Codex 设置"),
                View::CodexSetup(Setup::default()),
            ));
            match rpc("scheduler.status", json!({})) {
                Ok(status) => {
                    let (title, method) = if status["paused"] == true {
                        (t("Resume scheduler", "恢复调度"), "scheduler.resume")
                    } else {
                        (t("Pause scheduler", "暂停调度"), "scheduler.pause")
                    };
                    rows.push(item(
                        title,
                        command(
                            method,
                            json!({"expected_revision":status["revision"]}),
                            view.clone(),
                        ),
                    ));
                    if status["dispatch_enabled"] == false {
                        rows.push(item(dispatch_reason(&status, lang), Action::None));
                    }
                }
                Err(error) => rows.push(item(
                    format!("{} · {error}", t("Service unavailable", "后台服务不可用"),),
                    Action::None,
                )),
            }
            if let Ok(page) = rpc("project.list", json!({"limit":100})) {
                for project in items(&page) {
                    rows.push(show(
                        format!(
                            "{} · {} · {}",
                            text(project, "name"),
                            state_label(&text(project, "state"), lang),
                            text(project, "checkout_label")
                        ),
                        View::Project(text(project, "id")),
                    ));
                }
                if items(&page).next().is_none() {
                    rows.push(item(
                        t(
                            "Register a workspace from the command palette",
                            "从命令面板注册当前工作区",
                        ),
                        Action::None,
                    ));
                }
            }
        }
        View::Project(id) => {
            let project = rpc("project.get", json!({"project_id":id}))?;
            let name = text(&project, "name");
            rows.insert(
                0,
                item(
                    format!("{} · {}", name, state_label(&text(&project, "state"), lang)),
                    Action::None,
                ),
            );
            rows.push(show(t("All projects", "项目列表"), View::Projects));
            rows.push(show(t("Tasks", "任务列表"), View::Tasks(id.clone())));
            rows.push(show(
                t("Test recipes", "测试配方"),
                View::TestRecipes {
                    project: id.clone(),
                    page: None,
                },
            ));
            rows.push(item(
                format!(
                    "{} · {}",
                    t("Checkout", "检出目录"),
                    text(&project, "checkout_label")
                ),
                Action::None,
            ));
            rows.push(item(
                format!(
                    "{} · {}",
                    t("Base ref", "基准引用"),
                    text(&project, "base_ref")
                ),
                Action::None,
            ));
            if let Some(path) = project["checkout_path"].as_str() {
                rows.push(item(
                    t("Open project terminal", "打开项目终端"),
                    Action::OpenCheckout {
                        name,
                        path: path.into(),
                    },
                ));
            }
            if let Ok(status) = rpc("scheduler.status", json!({})) {
                rows.push(show(
                    dispatch_reason(&status, lang),
                    View::CodexSetup(Setup::default()),
                ));
            }
            if project["state"] != "archived" {
                let paused = project["state"] == "paused";
                rows.push(item(
                    if paused {
                        t("Resume this project", "恢复此项目")
                    } else {
                        t("Pause this project", "暂停此项目")
                    },
                    command(
                        "project.update",
                        json!({"project_id":id,"expected_revision":project["revision"],
                        "state": if paused { "enabled" } else { "paused" }}),
                        view.clone(),
                    ),
                ));
                rows.push(item(
                    t("Create managed Worktree", "创建受管 Worktree"),
                    command(
                        "worktree.create",
                        json!({"project_id":id,"expected_revision":project["revision"]}),
                        view.clone(),
                    ),
                ));
            }
            let worktrees = rpc("worktree.list", json!({"project_id":id,"limit":100}))?;
            rows.push(item(t("Managed Worktrees", "受管 Worktree"), Action::None));
            for tree in items(&worktrees) {
                rows.push(item(
                    format!(
                        "{} · {} · {}",
                        text(tree, "branch_ref"),
                        state_label(&text(tree, "state"), lang),
                        text(tree, "path_label")
                    ),
                    Action::None,
                ));
            }
            if items(&worktrees).next().is_none() {
                rows.push(item(
                    t("No managed Worktrees", "暂无受管 Worktree"),
                    Action::None,
                ));
            }
        }
        View::CodexSetup(setup) => load_setup(&mut rows, setup, lang),
        View::Tasks(project) => rows = load_tasks(project, None, None, lang)?,
        View::TaskPage {
            project,
            state,
            page,
        } => {
            rows = load_tasks(project, *state, page.as_deref(), lang)?;
        }
        View::History {
            project,
            task,
            state,
            before,
            ..
        } => {
            let detail = rpc("task.get", json!({"task_id":task}))?;
            if detail["project_id"] != project.as_str() {
                return Err(t("Task belongs to another project", "任务属于其他项目").into());
            }
            let page = rpc(
                "execution.list",
                json!({"project_id":project,"task_id":task,
                "state":state,"before":before,"limit":24}),
            )?;
            rows.push(show(
                t("Task actions", "任务操作"),
                View::Task(task.clone()),
            ));
            content = Content::History { task: detail, page };
        }
        View::Task(id) => {
            let task = rpc("task.get", json!({"task_id":id}))?;
            let project = text(&task, "project_id");
            let state = text(&task, "state");
            let execution = text(&task, "execution_id");
            let details = if execution.is_empty() {
                Value::Null
            } else {
                rpc("execution.get", json!({"execution_id":execution}))?
            };
            let workflow = details["workflow"] == true;
            rows.insert(
                0,
                item(
                    format!("{} · {}", text(&task, "title"), state_label(&state, lang)),
                    Action::None,
                ),
            );
            rows.push(show(
                t("All project tasks", "项目任务列表"),
                View::Tasks(project.clone()),
            ));
            let priority = number(&task, "priority");
            rows.push(item(
                format!("{} · {priority}", t("Priority", "优先级")),
                Action::None,
            ));
            if let Some(tree) = details["primary_worktree_id"]
                .as_str()
                .or(task["requested_worktree_id"].as_str())
            {
                rows.push(item(format!("Worktree · {tree}"), Action::None));
            }
            if let Some(node) = details["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|node| node["dispatch_wait_reason"].is_string())
            {
                rows.push(item(
                    format!(
                        "{} · {}",
                        t("Dispatch blocked", "等待派发"),
                        text(node, "dispatch_wait_reason")
                    ),
                    Action::None,
                ));
            } else if matches!(state.as_str(), "draft" | "queued")
                && let Ok(status) = rpc("scheduler.status", json!({}))
                && status["dispatch_enabled"] == false
            {
                rows.push(show(
                    dispatch_reason(&status, lang),
                    View::CodexSetup(Setup::default()),
                ));
            }
            let spec = text(&task, "spec");
            for line in spec.lines().filter(|line| !line.trim().is_empty()).take(8) {
                rows.push(item(
                    line.chars().take(240).collect::<String>(),
                    Action::None,
                ));
            }
            if state == "draft" {
                for (field, title) in [
                    ("title", t("Edit task title", "编辑标题")),
                    ("spec", t("Edit task instructions", "编辑任务说明")),
                    ("priority", t("Edit priority", "编辑优先级")),
                ] {
                    rows.push(item(
                        title,
                        Action::Prompt(Prompt::EditTask {
                            id: id.clone(),
                            revision: number(&task, "revision"),
                            title: text(&task, "title"),
                            spec: spec.clone(),
                            priority,
                            field,
                        }),
                    ));
                }
            }
            rows.push(show(
                t("Execution history", "执行批次历史"),
                View::history(text(&task, "project_id"), id.clone()),
            ));
            if state == "draft" || workflow && matches!(state.as_str(), "failed" | "cancelled") {
                rows.push(show(
                    t("Select Workflow revision", "选择工作流修订版"),
                    View::WorkflowCatalog {
                        task: id.clone(),
                        project: project.clone(),
                        revision: number(&task, "revision"),
                        parent: (!execution.is_empty()).then_some(execution.clone()),
                        page: None,
                    },
                ));
            }
            if workflow && matches!(state.as_str(), "failed" | "cancelled") {
                let keys: Vec<_> = details["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|node| text(node, "key"))
                    .collect();
                rows.push(item(
                    format!(
                        "{} · {}",
                        t("Select nodes to rerun", "选择重跑节点"),
                        keys.join(" ")
                    ),
                    Action::Prompt(Prompt::RetryNodes {
                        task: id.clone(),
                        revision: number(&task, "revision"),
                        workflow: text(&details, "workflow_revision_id"),
                        parent: execution.clone(),
                    }),
                ));
            }
            if !workflow && matches!(state.as_str(), "draft" | "failed" | "cancelled") {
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
            if matches!(state.as_str(), "queued" | "running")
                || workflow && matches!(state.as_str(), "awaiting_review" | "blocked")
            {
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
            if workflow {
                rows.push(show(
                    t("Workflow dependencies", "工作流依赖"),
                    View::WorkflowDag {
                        execution,
                        task: id.clone(),
                    },
                ));
            } else if !execution.is_empty() {
                rows.push(show(
                    t("Review history", "审查历史"),
                    View::Reviews {
                        execution: execution.clone(),
                        task: id.clone(),
                    },
                ));
                if matches!(
                    state.as_str(),
                    "succeeded" | "awaiting_review" | "failed" | "cancelled"
                ) {
                    rows.push(show(
                        t("Diff snapshots", "变更快照"),
                        View::Snapshots {
                            execution: execution.clone(),
                            task: id.clone(),
                        },
                    ));
                }
                for node in details["nodes"].as_array().into_iter().flatten() {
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
                                follow: true,
                            },
                        ));
                    }
                }
            }
        }
        View::WorkflowCatalog {
            task,
            project,
            revision,
            parent,
            page,
        } => {
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            let mut params = json!({"project_id":project,"limit":32});
            if let Some(page) = page {
                params["page_token"] = json!(page);
            }
            let catalog = rpc("workflow.list", params)?;
            for entry in items(&catalog)
                .filter(|entry| entry["revoked_ms"].is_null() && entry["key"] != "single_agent")
            {
                rows.push(item(
                    format!(
                        "{} · {} @{}",
                        text(entry, "name"),
                        text(entry, "key"),
                        entry["version"]
                    ),
                    Action::Prompt(Prompt::WorkflowInputs {
                        task: task.clone(),
                        revision: *revision,
                        workflow: text(entry, "id"),
                        parent: parent.clone(),
                        selected: None,
                    }),
                ));
            }
            if let Some(next) = catalog["next_page_token"].as_str() {
                rows.push(show(
                    t("Next Workflow revisions", "下一页工作流修订版"),
                    View::WorkflowCatalog {
                        task: task.clone(),
                        project: project.clone(),
                        revision: *revision,
                        parent: parent.clone(),
                        page: Some(next.into()),
                    },
                ));
            }
        }
        View::WorkflowDag { execution, task } => {
            let mut graph = rpc("execution.get", json!({"execution_id":execution}))?;
            if graph["task_id"] != task.as_str() {
                return Err(t("Execution belongs to another task", "执行批次属于其他任务").into());
            }
            graph["current_task"] = rpc("task.get", json!({"task_id":task}))?;
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            rows.push(item(
                format!("{} · {}", t("Execution", "执行批次"), text(&graph, "state")),
                Action::None,
            ));
            if let Some(tokens) = graph["reported_tokens"].as_u64() {
                let count = graph["soft_token_budget"].as_u64().map_or_else(
                    || tokens.to_string(),
                    |budget| format!("{tokens} / {budget}"),
                );
                rows.push(item(
                    format!("{} · {count}", t("Reported tokens", "已报告 Token")),
                    Action::None,
                ));
            }
            if let Some(reserved) = graph["reserved_resources"].as_object() {
                let budget = graph["resource_budget"].as_object();
                let limits: Vec<_> = [
                    ("cpu_millicores", "mCPU"),
                    ("memory_mib", "MiB"),
                    ("pids", "PIDs"),
                ]
                .into_iter()
                .map(|(key, unit)| {
                    let used = reserved
                        .get(key)
                        .and_then(Value::as_u64)
                        .unwrap_or_default();
                    budget
                        .and_then(|budget| budget.get(key))
                        .and_then(Value::as_u64)
                        .map_or_else(
                            || format!("{used} {unit}"),
                            |limit| format!("{used}/{limit} {unit}"),
                        )
                })
                .collect();
                rows.push(item(
                    format!(
                        "{} · {}",
                        t("Reserved resources", "已预留资源"),
                        limits.join(" · ")
                    ),
                    Action::None,
                ));
            }
            if matches!(
                text(&graph, "state").as_str(),
                "queued" | "running" | "awaiting_review"
            ) {
                let (verb, title) = if graph["paused"] == true {
                    ("execution.resume", t("Resume Workflow", "恢复工作流"))
                } else {
                    ("execution.pause", t("Pause Workflow", "暂停工作流"))
                };
                rows.push(item(
                    title,
                    command(
                        verb,
                        json!({"execution_id":execution,"expected_revision":graph["revision"]}),
                        view.clone(),
                    ),
                ));
            }
            rows.push(show(
                t("Diff snapshots", "变更快照"),
                View::Snapshots {
                    execution: execution.clone(),
                    task: task.clone(),
                },
            ));
            rows.push(show(
                t("Review history", "审查历史"),
                View::Reviews {
                    execution: execution.clone(),
                    task: task.clone(),
                },
            ));
            if matches!(
                graph["state"].as_str(),
                Some("queued" | "running" | "blocked" | "awaiting_review")
            ) {
                let current = &graph["current_task"];
                if current["execution_id"] == execution.as_str() {
                    rows.push(item(
                        t("Cancel current execution", "取消当前批次"),
                        command(
                            "task.cancel",
                            json!({"task_id":task,"execution_id":execution,
                        "expected_revision":current["revision"]}),
                            view.clone(),
                        ),
                    ));
                }
            }
            content = Content::Execution(graph.clone());
            let names: std::collections::BTreeMap<_, _> = graph["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|node| (text(node, "id"), text(node, "key")))
                .collect();
            let mut parents: std::collections::BTreeMap<String, Vec<&str>> =
                std::collections::BTreeMap::new();
            for edge in graph["edges"].as_array().into_iter().flatten() {
                if let Some(name) = names.get(&text(edge, "parent_id")) {
                    parents
                        .entry(text(edge, "child_id"))
                        .or_default()
                        .push(name);
                }
            }
            for node in graph["nodes"].as_array().into_iter().flatten().take(64) {
                let id = text(node, "id");
                let status = if node["inherited_node_id"].is_string() {
                    t("Reused", "已复用").to_string()
                } else if node["paused"] == true {
                    t("Paused", "已暂停").to_string()
                } else {
                    text(node, "state")
                };
                let title = format!("{} · {status}", text(node, "key"));
                let title = if node["dispatch_wait_reason"].is_string() {
                    format!("{title} · {}", t("Account slot", "账户槽位"))
                } else {
                    title
                };
                let title = match parents.get(&id) {
                    Some(dependencies) => format!("{title} ← {}", dependencies.join(", ")),
                    None => title,
                };
                rows.push(show(
                    title,
                    View::WorkflowNode {
                        execution: execution.clone(),
                        task: task.clone(),
                        id,
                    },
                ));
            }
        }
        View::WorkflowNode {
            execution,
            task,
            id,
        } => {
            let graph = rpc("execution.get", json!({"execution_id":execution}))?;
            if graph["task_id"] != task.as_str() {
                return Err(t("Execution belongs to another task", "执行批次属于其他任务").into());
            }
            let node = graph["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|node| node["id"] == id.as_str())
                .ok_or_else(|| t("Workflow node is unavailable", "工作流节点不可用").to_owned())?;
            rows.push(show(
                t("Workflow dependencies", "工作流依赖"),
                View::WorkflowDag {
                    execution: execution.clone(),
                    task: task.clone(),
                },
            ));
            rows.push(item(
                format!("{} · {}", text(node, "key"), text(node, "state")),
                Action::None,
            ));
            if node["paused"].is_boolean()
                && matches!(node["state"].as_str(), Some("pending" | "ready"))
            {
                let (method, label) = if node["paused"] == true {
                    ("node.resume", t("Resume node", "恢复节点"))
                } else {
                    ("node.pause", t("Pause node", "暂停节点"))
                };
                rows.push(item(label,command(method,
                    json!({"node_id":id,"execution_id":execution,"expected_revision":node["revision"]}),view.clone())));
            }
            if let Some(worktree) = node["worktree_id"].as_str() {
                rows.push(item(
                    format!("{} · {worktree}", t("Worktree", "工作树")),
                    Action::None,
                ));
            }
            if graph["verified_artifacts"] == true
                && matches!(node["state"].as_str(), Some("succeeded" | "failed"))
            {
                let artifacts = rpc(
                    "artifact.list",
                    json!({"execution_id":execution,"node_id":id,"limit":16}),
                )?;
                for artifact in items(&artifacts) {
                    rows.push(show(
                        format!(
                            "{} {} · SHA-256 {}",
                            t("Artifact", "工件"),
                            text(artifact, "name"),
                            text(artifact, "sha256")
                        ),
                        View::Artifact {
                            execution: execution.clone(),
                            task: task.clone(),
                            node: id.clone(),
                            name: text(artifact, "name"),
                            offset: 0,
                        },
                    ));
                }
            }
            content = Content::Node {
                node: node.clone(),
                gate: None,
            };
            if node["kind"] == "gate" {
                let gate = rpc("gate.get", json!({"node_id":id}))?;
                content = Content::Node {
                    node: node.clone(),
                    gate: Some(gate.clone()),
                };
                if let Some(review) = gate["review"]["id"].as_str() {
                    rows.push(show(
                        t("Candidate review findings", "候选审查发现"),
                        View::Review {
                            id: review.to_owned(),
                            execution: execution.clone(),
                            task: task.clone(),
                        },
                    ));
                    if let Some(test) = graph["nodes"].as_array().into_iter().flatten().find(|n| {
                        n["kind"] == "check"
                            && n["result"]["test"]["snapshot_id"] == gate["review"]["snapshot_id"]
                    }) {
                        rows.push(show(
                            t("Candidate test evidence", "候选测试证据"),
                            View::Artifact {
                                execution: execution.clone(),
                                task: task.clone(),
                                node: text(test, "id"),
                                name: "test_report".into(),
                                offset: 0,
                            },
                        ));
                    }
                }
                if gate["state"] == "waiting_input" && gate["revoked"] == false {
                    for (decision, title) in [
                        ("approve", t("Approve gate", "批准人工门")),
                        ("reject", t("Reject gate", "拒绝人工门")),
                        ("changes_requested", t("Request changes", "要求修改")),
                    ] {
                        rows.push(item(
                            title,
                            command(
                                "gate.resolve",
                                json!({"node_id":id,"execution_id":execution,
                            "expected_revision":gate["revision"],"expected_review_revision":gate["review"]["revision"],"decision":decision}),
                                view.clone(),
                            ),
                        ));
                    }
                }
            } else {
                for run in items(&rpc("run.list", json!({"node_id":id}))?) {
                    rows.push(show(
                        format!(
                            "{} {} · {}",
                            t("Run", "运行"),
                            run["generation"],
                            text(run, "state")
                        ),
                        View::Run {
                            id: text(run, "id"),
                            task: task.clone(),
                            after_seq: 0,
                            follow: true,
                        },
                    ));
                }
            }
            if node["kind"] == "integrate" {
                if node["state"] == "blocked"
                    && node["result"]["reason_code"] == "integration_conflict"
                {
                    let mut params = json!({"node_id":id,"execution_id":execution,"expected_revision":node["revision"]});
                    if let Some(edit) = node["conflict_edit_id"].as_str() {
                        params["edit_id"] = json!(edit);
                        if node["conflict_edit_kind"] == "workflow.conflict.edit" {
                            rows.push(item(
                                t("Submit edited conflict files", "提交已编辑的冲突文件"),
                                command("integration.edit.submit", params.clone(), view.clone()),
                            ));
                        }
                        rows.push(item(
                            t("Cancel conflict edit", "取消冲突处理"),
                            command("integration.edit.cancel", params, view.clone()),
                        ));
                    } else {
                        rows.push(item(
                            t("Reserve conflict checkout", "认领冲突目录"),
                            command("integration.edit.begin", params, view.clone()),
                        ));
                    }
                }
                let candidate = &node["result"]["candidate"];
                if let Some(snapshot) = candidate["snapshot_id"].as_str() {
                    rows.push(show(
                        t("Candidate Diff", "候选变更"),
                        View::Diff {
                            snapshot: snapshot.to_owned(),
                            execution: execution.clone(),
                            task: task.clone(),
                            after: 0,
                            directory: String::new(),
                        },
                    ));
                }
                if let Some(oid) = candidate["oid"].as_str() {
                    rows.push(item(
                        format!("{} · {oid}", t("Candidate commit", "候选提交")),
                        Action::None,
                    ));
                }
                if let Some(checkout) = candidate["checkout"].as_str() {
                    rows.push(item(
                        format!("{} · {checkout}", t("Conflict checkout", "冲突工作目录")),
                        Action::None,
                    ));
                }
                for path in candidate["paths"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .take(32)
                {
                    rows.push(item(
                        format!("{} · {path}", t("Conflict", "冲突")),
                        Action::None,
                    ));
                }
            }
            if let Some(reason) = node["dispatch_wait_reason"].as_str() {
                rows.push(item(
                    if reason == "provider_account_busy" {
                        t("Waiting for Codex account slot", "等待 Codex 账户槽位")
                    } else {
                        t(
                            "Waiting for the previous Codex scope to be verified",
                            "等待核实上一 Codex 进程作用域",
                        )
                    },
                    Action::None,
                ));
            }
            for key in ["reason_code", "decision"] {
                if let Some(value) = node["result"][key].as_str() {
                    rows.push(item(value, Action::None));
                }
            }
        }
        View::Artifact {
            execution,
            task,
            node,
            name,
            offset,
        } => {
            let artifact = rpc(
                "artifact.get",
                json!({"execution_id":execution,"node_id":node,"name":name,"offset":offset}),
            )?;
            content = Content::Artifact(artifact.clone());
            rows.push(show(
                t("Workflow node", "工作流节点"),
                View::WorkflowNode {
                    execution: execution.clone(),
                    task: task.clone(),
                    id: node.clone(),
                },
            ));
            rows.push(item(
                format!("{name} · SHA-256 {}", text(&artifact, "sha256")),
                Action::None,
            ));
            if let Some(content) = artifact["content"].as_array() {
                rows.push(item(
                    format!(
                        "{} · {} B",
                        text(&artifact, "media_type"),
                        artifact["bytes"]
                    ),
                    Action::None,
                ));
                let prefix: Vec<u8> = content
                    .iter()
                    .take(256)
                    .filter_map(|byte| byte.as_u64().map(|value| value as u8))
                    .collect();
                if text(&artifact, "media_type").starts_with("text/")
                    && let Ok(sample) = std::str::from_utf8(&prefix)
                {
                    for line in sample.lines().take(12) {
                        let safe: String = line
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .take(120)
                            .collect();
                        rows.push(item(safe, Action::None));
                    }
                } else {
                    for (line, bytes) in prefix.chunks(16).enumerate() {
                        let bytes = bytes
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        rows.push(item(
                            format!("{:08x}  {bytes}", *offset + (16 * line) as u64),
                            Action::None,
                        ));
                    }
                }
            }
            if let Some(next) = artifact["next_offset"].as_u64() {
                rows.push(show(
                    t("Next file page", "下一页文件内容"),
                    View::Artifact {
                        execution: execution.clone(),
                        task: task.clone(),
                        node: node.clone(),
                        name: name.clone(),
                        offset: next,
                    },
                ));
            }
            let display = artifact
                .get("value")
                .and_then(|value| serde_json::to_string_pretty(value).ok())
                .unwrap_or_default();
            for line in display.lines().take(48) {
                let safe: String = line
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(180)
                    .collect();
                rows.push(item(safe, Action::None));
            }
        }
        View::TestRecipes { project, page } => {
            rows.push(show(
                t("Project tasks", "项目任务"),
                View::Tasks(project.clone()),
            ));
            let catalog = rpc(
                "test_recipe.list",
                json!({"project_id":project,"page_token":page}),
            )?;
            for recipe in items(&catalog) {
                let reference = text(recipe, "reference");
                rows.push(show(
                    format!("{} · {reference}", text(recipe, "name")),
                    View::TestRecipe {
                        project: project.clone(),
                        reference,
                    },
                ));
            }
            if let Some(next) = catalog["next_page_token"].as_str() {
                rows.push(show(
                    t("Next page", "下一页"),
                    View::TestRecipes {
                        project: project.clone(),
                        page: Some(next.to_owned()),
                    },
                ));
            }
        }
        View::TestRecipe { project, reference } => {
            rows.push(show(
                t("Project test recipes", "项目测试配方"),
                View::TestRecipes {
                    project: project.clone(),
                    page: None,
                },
            ));
            let recipe = rpc(
                "test_recipe.get",
                json!({"project_id":project,"reference":reference}),
            )?;
            rows.push(item(
                format!("{} · {reference}", text(&recipe, "name")),
                Action::None,
            ));
            for step in recipe["steps"].as_array().into_iter().flatten() {
                let argv = step["argv"].to_string();
                rows.push(item(
                    format!(
                        "{} · {}s · {}",
                        if step["required"] == true {
                            t("Required", "必需")
                        } else {
                            t("Optional", "可选")
                        },
                        step["timeout_seconds"],
                        argv.chars().take(180).collect::<String>()
                    ),
                    Action::None,
                ));
            }
        }
        View::RetryPreview(request) => {
            let task = View::Task(text(request, "task_id"));
            rows.push(show(t("Task details", "任务详情"), task.clone()));
            let preview = rpc("task.retry.preview", request.clone())?;
            content = Content::Retry(preview.clone());
            for key in preview["rerun_nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                rows.push(item(
                    format!("{} · {key}", t("Rerun", "重跑")),
                    Action::None,
                ));
            }
            if let Some(nodes) = preview["reused_nodes"].as_object() {
                for (key, source) in nodes {
                    rows.push(item(
                        format!(
                            "{} · {key} · {}",
                            t("Reuse", "复用"),
                            text(source, "source_node_id")
                        ),
                        Action::None,
                    ));
                }
            }
            let mut request = request.clone();
            request["expected_retry_plan"] = preview;
            rows.push(item(
                t("Confirm new execution", "确认创建新执行批次"),
                command("task.retry", request, task),
            ));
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
        View::Snapshots { execution, task } => {
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            for (comparison, include, en, zh) in [
                (
                    "base",
                    false,
                    "Freeze against task base",
                    "冻结与任务基准的差异",
                ),
                (
                    "base",
                    true,
                    "Freeze against task base and include untracked files",
                    "冻结与任务基准的差异并纳入未跟踪文件",
                ),
                ("staged", false, "Freeze staged changes", "冻结暂存变更"),
                (
                    "unstaged",
                    false,
                    "Freeze unstaged changes",
                    "冻结未暂存变更",
                ),
            ] {
                rows.push(item(
                    t(en, zh),
                    command(
                        "diff.snapshot",
                        json!({"execution_id":execution,
                    "comparison":comparison,"include_untracked":include}),
                        view.clone(),
                    ),
                ));
            }
            let list = rpc("diff.list", json!({"execution_id":execution}))?;
            content = Content::Collection(list.clone());
            for snapshot in items(&list) {
                let state = text(snapshot, "status");
                let name = format!(
                    "{} · {} · {}",
                    text(snapshot, "comparison"),
                    state,
                    text(snapshot, "id").chars().take(8).collect::<String>()
                );
                rows.push(if state == "ready" {
                    show(
                        name,
                        View::Diff {
                            snapshot: text(snapshot, "id"),
                            execution: execution.clone(),
                            task: task.clone(),
                            after: 0,
                            directory: String::new(),
                        },
                    )
                } else {
                    item(
                        format!("{} {}", name, text(snapshot, "reason_code")),
                        Action::None,
                    )
                });
            }
        }
        View::Diff {
            snapshot,
            execution,
            task,
            after,
            directory,
        } => {
            rows.push(show(
                t("Diff snapshots", "变更快照"),
                View::Snapshots {
                    execution: execution.clone(),
                    task: task.clone(),
                },
            ));
            let details = rpc("diff.get", json!({"snapshot_id":snapshot}))?;
            rows.push(item(
                format!(
                    "{} {} · {} {}",
                    t("Base", "基准"),
                    text(&details, "base_oid")
                        .chars()
                        .take(12)
                        .collect::<String>(),
                    t("Snapshot", "快照"),
                    text(&details, "fingerprint")
                        .chars()
                        .take(12)
                        .collect::<String>()
                ),
                Action::None,
            ));
            if details["review_artifact"] == true && details["superseded"] != true {
                rows.push(show(
                    t("Start read-only review", "启动只读审查"),
                    View::ReviewAgents {
                        snapshot: snapshot.clone(),
                        execution: execution.clone(),
                        task: task.clone(),
                    },
                ));
            }
            if details["superseded"] == true {
                rows.push(item(t("Snapshot superseded", "快照已过时"), Action::None));
            }
            let browser = |directory, after| View::Diff {
                snapshot: snapshot.clone(),
                execution: execution.clone(),
                task: task.clone(),
                after,
                directory,
            };
            if !directory.is_empty() {
                let end = directory
                    .as_bytes()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .rev()
                    .skip(1)
                    .position(|pair| pair == b"2f")
                    .map_or(0, |back| directory.len() - 2 * (back + 1));
                rows.push(show(
                    t("Parent directory", "上级目录"),
                    browser(directory[..end].to_owned(), 0),
                ));
            }
            let page = rpc(
                "diff.page",
                json!({"snapshot_id":snapshot,"after_file_id":after,"directory_hex":directory}),
            )?;
            content = Content::Snapshot {
                details: details.clone(),
                page: page.clone(),
            };
            let mut directories = std::collections::HashSet::new();
            let depth = directory
                .as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .filter(|pair| *pair == b"2f")
                .count();
            for file in items(&page) {
                let current = text(file, "path");
                let raw_path = text(file, "path_hex");
                if let Some(relative) = raw_path.strip_prefix(directory)
                    && let Some(slash) = relative
                        .as_bytes()
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .position(|pair| pair == b"2f")
                {
                    let target = &raw_path[..directory.len() + 2 * (slash + 1)];
                    if directories.insert(target.to_owned()) {
                        let label = current.split('/').nth(depth).unwrap_or(&current);
                        rows.push(show(format!("{label}/"), browser(target.to_owned(), 0)));
                    }
                    continue;
                }
                let display = match file["old_path"].as_str() {
                    Some(old) => format!("{old} → {current}"),
                    None => current,
                };
                let stats = if file["binary"] == true {
                    t("binary", "二进制").to_owned()
                } else {
                    format!(
                        "+{} −{}",
                        number(file, "additions"),
                        number(file, "deletions")
                    )
                };
                rows.push(show(
                    format!("{} {} · {}", text(file, "status"), display, stats),
                    View::Patch {
                        snapshot: snapshot.clone(),
                        execution: execution.clone(),
                        task: task.clone(),
                        file: number(file, "file_id"),
                        offset: 0,
                        split: false,
                        directory: directory.clone(),
                    },
                ));
            }
            if let Some(next) = page["next_after_file_id"].as_i64() {
                rows.push(show(
                    t("Next file page", "下一页文件"),
                    browser(directory.clone(), next),
                ));
            }
        }
        View::Reviews { execution, task } => {
            rows.push(show(
                t("Task details", "任务详情"),
                View::Task(task.clone()),
            ));
            let reviews = rpc("review.list", json!({"execution_id":execution}))?;
            content = Content::Collection(reviews.clone());
            for review in items(&reviews) {
                let id = text(review, "id");
                rows.push(show(
                    format!(
                        "{} · {}",
                        text(review, "state"),
                        id.chars().take(8).collect::<String>()
                    ),
                    View::Review {
                        id,
                        execution: execution.clone(),
                        task: task.clone(),
                    },
                ));
            }
        }
        View::ReviewAgents {
            snapshot,
            execution,
            task,
        } => {
            rows.push(show(
                t("Changed files", "变更文件"),
                View::Diff {
                    snapshot: snapshot.clone(),
                    execution: execution.clone(),
                    task: task.clone(),
                    after: 0,
                    directory: String::new(),
                },
            ));
            let details = rpc("diff.get", json!({"snapshot_id":snapshot}))?;
            let ex = rpc("execution.get", json!({"execution_id":execution}))?;
            let revisions = rpc(
                "agent_definition.list",
                json!({"project_id":details["project_id"]}),
            )?;
            for agent in items(&revisions) {
                let full = rpc("agent_definition.get", json!({"revision_id":agent["id"]}))?;
                let policy = &full["definition"];
                if policy["sandbox"] != "read_only"
                    || policy["approval"] != "deny"
                    || policy["max_turns"] != 1
                    || policy["wall_seconds"]
                        .as_u64()
                        .is_none_or(|value| value > 180)
                {
                    continue;
                }
                rows.push(item(format!("{} · v{}",text(agent,"key"),agent["version"]),command("review.start",
                    json!({"execution_id":execution,"snapshot_id":snapshot,"expected_revision":ex["revision"],"agent_revision_id":agent["id"]}),
                    View::Reviews{execution:execution.clone(),task:task.clone()})));
            }
        }
        View::Review {
            id,
            execution,
            task,
        } => {
            rows.push(show(
                t("Review history", "审查历史"),
                View::Reviews {
                    execution: execution.clone(),
                    task: task.clone(),
                },
            ));
            let review = rpc("review.get", json!({"review_id":id}))?;
            content = Content::Review(review.clone());
            let snapshot = text(&review, "snapshot_id");
            rows.push(show(
                t("Reviewed diff", "被审查差异"),
                View::Diff {
                    snapshot: snapshot.clone(),
                    execution: execution.clone(),
                    task: task.clone(),
                    after: 0,
                    directory: String::new(),
                },
            ));
            rows.push(item(
                format!(
                    "{} · {}",
                    text(&review, "state"),
                    snapshot.chars().take(8).collect::<String>()
                ),
                Action::None,
            ));
            let ex = rpc("execution.get", json!({"execution_id":execution}))?;
            if review["state"] == "reviewed" && ex["workflow"] != true {
                for (decision, en, zh) in [
                    ("approved", "Approve snapshot", "批准快照"),
                    ("rejected", "Reject snapshot", "拒绝快照"),
                    ("changes_requested", "Request changes", "要求修改"),
                ] {
                    rows.push(item(t(en,zh),Action::Prompt(Prompt::ReviewDecision{
                        params:json!({"review_id":id,"snapshot_id":snapshot,"execution_id":execution,
                            "expected_revision":review["revision"],"expected_execution_revision":ex["revision"],"decision":decision}),view:view.clone()
                    })));
                }
            }
            for decision in review["decisions"].as_array().into_iter().flatten() {
                let note: String = text(decision, "note")
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(160)
                    .collect();
                rows.push(item(
                    format!(
                        "{} · {} · {} {}",
                        text(decision, "decision"),
                        text(decision, "state"),
                        text(decision, "reason_code"),
                        note
                    ),
                    Action::None,
                ));
            }
            let result = &review["result"];
            for finding in result["findings"].as_array().into_iter().flatten().take(30) {
                rows.push(show(
                    format!(
                        "P{} · {} · {}:{}–{}",
                        finding["severity"],
                        text(finding, "title"),
                        text(finding, "path"),
                        finding["start_line"],
                        finding["end_line"]
                    ),
                    View::Patch {
                        snapshot: snapshot.clone(),
                        execution: execution.clone(),
                        task: task.clone(),
                        file: number(finding, "file_id"),
                        offset: number(&finding["evidence"], "offset"),
                        split: false,
                        directory: String::new(),
                    },
                ));
                rows.push(item(
                    text(finding, "description")
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    Action::None,
                ));
            }
            if !text(result, "untrusted_text").is_empty() {
                rows.push(item(
                    t("Provider text (unverified)", "Provider 原文（未核验）"),
                    Action::None,
                ));
            }
            for line in text(result, "untrusted_text").lines().take(120) {
                rows.push(item(
                    line.chars()
                        .filter(|ch| !ch.is_control())
                        .take(400)
                        .collect::<String>(),
                    Action::None,
                ));
            }
        }

        View::Patch {
            snapshot,
            execution,
            task,
            file,
            offset,
            split,
            directory,
        } => {
            rows.push(show(
                t("Changed files", "变更文件"),
                View::Diff {
                    snapshot: snapshot.clone(),
                    execution: execution.clone(),
                    task: task.clone(),
                    after: 0,
                    directory: directory.clone(),
                },
            ));
            let patch = rpc(
                "diff.file",
                json!({"snapshot_id":snapshot,"file_id":file,"offset":offset}),
            )?;
            content = Content::Patch(patch.clone());
            let page_view = |offset, split| View::Patch {
                snapshot: snapshot.clone(),
                execution: execution.clone(),
                task: task.clone(),
                file: *file,
                offset,
                split,
                directory: directory.clone(),
            };
            if patch["binary"] == true {
                rows.push(item(t("Binary file", "二进制文件"), Action::None));
            }
            if patch["truncated"] == true {
                rows.push(item(t("Diff truncated", "差异已截断"), Action::None));
            }
            if *offset != 0 {
                rows.push(show(
                    t("First patch page", "差异首页"),
                    page_view(0, *split),
                ));
            }
            if let Some(next) = patch["next_offset"].as_i64() {
                rows.push(show(
                    t("Next patch page", "下一页差异"),
                    page_view(next, *split),
                ));
            }
            rows.push(show(
                if *split {
                    t("Unified diff", "统一差异")
                } else {
                    t("Side-by-side diff", "并排差异")
                },
                page_view(*offset, !*split),
            ));
            rows.push(item(
                t("Add file comment", "添加文件评论"),
                Action::Prompt(Prompt::DiffComment {
                    params: json!({"snapshot_id":snapshot,"file_id":file}),
                    view: view.clone(),
                    editing: false,
                }),
            ));
            let comments = rpc(
                "diff.comment.list",
                json!({"snapshot_id":snapshot,"file_id":file}),
            )?;
            for comment in items(&comments) {
                let body = text(comment, "body")
                    .chars()
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .take(120)
                    .collect::<String>();
                let anchor = comment["line"]
                    .as_i64()
                    .map(|line| format!("{} {line}", text(comment, "side")))
                    .unwrap_or_else(|| t("file", "文件").to_owned());
                let params = json!({"snapshot_id":snapshot,"file_id":file,"comment_id":comment["id"],"expected_revision":comment["revision"]});
                rows.push(item(
                    format!(
                        "{} · {anchor} · {body}",
                        if comment["resolved"] == true {
                            t("Resolved", "已解决")
                        } else {
                            t("Comment", "评论")
                        }
                    ),
                    Action::Prompt(Prompt::DiffComment {
                        params: params.clone(),
                        view: view.clone(),
                        editing: true,
                    }),
                ));
                let mut update = params;
                let resolved = comment["resolved"] == true;
                update["resolved"] = json!(!resolved);
                rows.push(item(
                    format!(
                        "{} · {anchor} · {body}",
                        if resolved {
                            t("Reopen comment", "重新打开评论")
                        } else {
                            t("Resolve comment", "解决评论")
                        }
                    ),
                    command("diff.comment.update", update, view.clone()),
                ));
            }
            if let Some(hunks) = patch["hunks"].as_array() {
                for hunk in hunks
                    .iter()
                    .filter(|hunk| hunk["offset"].as_i64() != Some(*offset))
                    .take(16)
                {
                    if let Some(target) = hunk["offset"].as_i64() {
                        rows.push(show(
                            format!(
                                "{} {}",
                                t("Jump to hunk", "跳转到差异块"),
                                text(hunk, "label")
                            ),
                            page_view(target, *split),
                        ));
                    }
                }
            }
        }
        View::Run {
            id,
            task,
            after_seq,
            follow,
        } => {
            let run = rpc("run.get", json!({"run_id":id}))?;
            if run["task_id"].is_string() && run["task_id"] != task.as_str() {
                return Err(t("Run belongs to another task", "运行属于其他任务").into());
            }
            if let (Some(execution), Some(node)) =
                (run["execution_id"].as_str(), run["node_id"].as_str())
            {
                rows.push(show(
                    t("Workflow node", "工作流节点"),
                    View::WorkflowNode {
                        execution: execution.into(),
                        task: task.clone(),
                        id: node.into(),
                    },
                ));
            }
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
            let requests = rpc("request.list", json!({"run_id":id}))?;
            for request in items(&requests) {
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
            let mut turn_page = Value::Null;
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
                turn_page = turns.clone();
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
            rows.push(show(
                if *follow {
                    t("Transcript history", "历史记录")
                } else {
                    t("Latest transcript", "最新记录")
                },
                View::Run {
                    id: id.clone(),
                    task: task.clone(),
                    after_seq: 0,
                    follow: !follow,
                },
            ));
            if !follow && *after_seq != 0 {
                rows.push(show(
                    t("First transcript page", "记录首页"),
                    View::Run {
                        id: id.clone(),
                        task: task.clone(),
                        after_seq: 0,
                        follow: false,
                    },
                ));
            }
            let transcript = rpc(
                "run.transcript",
                json!({"run_id":id,"after_seq":after_seq,"limit":25,"tail":follow}),
            )?;
            if !follow
                && transcript["items"]
                    .as_array()
                    .is_some_and(|list| list.len() == 25)
            {
                rows.push(show(
                    t("Next transcript page", "下一页记录"),
                    View::Run {
                        id: id.clone(),
                        task: task.clone(),
                        after_seq: number(&transcript, "after_seq"),
                        follow: false,
                    },
                ));
            }
            content = Content::Run {
                run: run.clone(),
                turns: turn_page,
                transcript: transcript.clone(),
                requests,
            };
        }
    }
    Ok(Projection {
        rows,
        content,
        operation_error: None,
    })
}
