//! Native Project definition catalogs and global Runtime Control.

use super::*;
use crate::production_setup::{self, Operation, Setup};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum Kind {
    #[default]
    Workflow,
    Agent,
    Recipe,
    Schedule,
}
impl Kind {
    const ALL: [Self; 4] = [Self::Workflow, Self::Agent, Self::Recipe, Self::Schedule];

    fn key(self) -> &'static str {
        match self {
            Self::Workflow => "workflow",
            Self::Agent => "agent_definition",
            Self::Recipe => "test_recipe",
            Self::Schedule => "schedule",
        }
    }

    fn title(self, lang: Language) -> &'static str {
        let (en, zh) = match self {
            Self::Workflow => ("Workflows", "工作流定义"),
            Self::Agent => ("Agents", "Agent 定义"),
            Self::Recipe => ("Test Recipes", "测试配方"),
            Self::Schedule => ("Schedules", "周期调度"),
        };
        orchestration_browser::label(lang, en, zh)
    }

    fn id_field(self) -> &'static str {
        match self {
            Self::Workflow | Self::Agent => "revision_id",
            Self::Recipe => "reference",
            Self::Schedule => "schedule_id",
        }
    }

    fn response_id(self) -> &'static str {
        if self == Self::Recipe {
            "reference"
        } else {
            "id"
        }
    }

    fn input(self, document: &str, project: &str, detail: &Value) -> Result<Value, String> {
        if document.is_empty() || document.len() > 64 * 1024 {
            return Err("Definition must contain 1–65536 bytes".into());
        }
        let parsed = || serde_json::from_str::<Value>(document).map_err(|error| error.to_string());
        let mut args = match self {
            Self::Workflow => json!({"toml":document}),
            Self::Agent => {
                let input = parsed()?;
                reject_unknown(&input, &["key", "name", "definition"])?;
                json!({"key":input["key"],"name":input["name"],"definition":input["definition"]})
            }
            Self::Recipe => json!({"definition":parsed()?}),
            Self::Schedule => {
                let data = parsed()?;
                reject_unknown(
                    &data,
                    &[
                        "workflow_revision_id",
                        "interval_ms",
                        "first_due_ms",
                        "inputs",
                    ],
                )?;
                json!({"workflow_revision_id":data["workflow_revision_id"],
                    "interval_ms":data["interval_ms"],"first_due_ms":data["first_due_ms"],"inputs":data["inputs"]})
            }
        };
        args["project_id"] = json!(project);
        if !detail.is_null() {
            match self {
                Self::Agent => {
                    if args["key"] != detail["key"] {
                        return Err("Use New to publish under a different Agent key".into());
                    }
                }
                Self::Recipe => {
                    if args["definition"]["key"] != detail["definition"]["key"] {
                        return Err("Use New to publish under a different Test Recipe key".into());
                    }
                    if args["definition"]["version"].as_u64()
                        != detail["latest_version"]
                            .as_u64()
                            .and_then(|v| v.checked_add(1))
                    {
                        return Err("Use the next Test Recipe version shown when editing".into());
                    }
                }
                Self::Workflow | Self::Schedule => {}
            }
        }
        Ok(args)
    }

    fn template(self) -> String {
        match self {
            Self::Workflow => "schema = 1\nkey = \"approval\"\nname = \"Operator approval\"\n\n[[nodes]]\nid = \"approve\"\nkind = \"gate\"\nworkspace = \"none\"\ngate = \"operator_approval\"\n".into(),
            Self::Agent => pretty(&json!({"key":"implementer","name":"Implementer",
                "definition":{"provider":"codex","role":"implementer","model":"default","instructions":"",
                    "sandbox":"workspace","approval":"deny","max_turns":1,"wall_seconds":180,"approval_seconds":60}})),
            Self::Recipe => pretty(&json!({"key":"checks","name":"Checks","version":1,
                "steps":[{"argv":["/usr/bin/true"],"cwd":".","required":true,"timeout_seconds":15,
                    "resources":{"cpu_millicores":500,"memory_mib":512,"pids":128}}],"files":{}})),
            Self::Schedule => {
                let first_due = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default().as_millis() as u64;
                pretty(&json!({"workflow_revision_id":"","interval_ms":3600000,"first_due_ms":first_due+3600000,"inputs":{}}))
            }
        }
    }

    fn edit(self, detail: &Value) -> String {
        match self {
            Self::Workflow => value(detail, "toml").into(),
            Self::Agent => pretty(
                &json!({"key":detail["key"],"name":detail["name"],"definition":detail["definition"]}),
            ),
            Self::Recipe => {
                let mut recipe = detail["definition"].clone();
                recipe["version"] = json!(
                    detail["latest_version"]
                        .as_u64()
                        .unwrap_or(0)
                        .saturating_add(1)
                );
                pretty(&recipe)
            }
            Self::Schedule => pretty(
                &json!({"workflow_revision_id":detail["workflow_revision_id"],
                "interval_ms":detail["interval_ms"],"first_due_ms":detail["first_due_ms"],"inputs":detail["inputs"]}),
            ),
        }
    }
}

fn reject_unknown(value: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = value.as_object().ok_or("Expected a JSON object")?;
    if let Some(field) = object
        .keys()
        .find(|field| !allowed.contains(&field.as_str()))
    {
        return Err(format!("Unsupported field: {field}"));
    }
    Ok(())
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

#[derive(Clone, Debug)]
pub(super) enum Request {
    List {
        kind: Kind,
        project: String,
        cursor: Option<String>,
    },
    Detail {
        kind: Kind,
        project: String,
        id: String,
    },
    Validate {
        kind: Kind,
        params: Value,
    },
    Templates,
    Scheduler,
    Runtime {
        setup: Setup,
        operation: Option<Operation>,
    },
}
impl Request {
    pub(super) fn read(&self) -> Result<Value, String> {
        match self {
            Self::List {
                kind,
                project,
                cursor,
            } => {
                let mut args = json!({"project_id":project,"limit":20,"management":true});
                if let Some(cursor) = cursor {
                    args["page_token"] = json!(cursor);
                }
                rpc(&format!("{}.list", kind.key()), args)
            }
            Self::Detail { kind, project, id } => {
                let mut args = json!({"project_id":project, "metadata":true});
                args[kind.id_field()] = json!(id);
                let mut value = rpc(&format!("{}.get", kind.key()), args)?;
                if *kind == Kind::Schedule {
                    value["scheduler"] = rpc("scheduler.status", json!({})).unwrap_or(Value::Null);
                }
                Ok(value)
            }
            Self::Validate { kind, params } => {
                rpc(&format!("{}.validate", kind.key()), params.clone())
            }
            Self::Templates => rpc("workflow.templates", json!({})),
            Self::Scheduler => rpc("scheduler.status", json!({})),
            Self::Runtime { setup, operation } => {
                let setup = if setup.executable.is_empty() && setup.port.is_empty() {
                    load_connection().unwrap_or_else(|| production_setup::remembered(setup))
                } else {
                    setup.clone()
                };
                let check = if *operation == Some(Operation::Diagnose) {
                    production_setup::validate(&setup)
                        .map(|()| "Connection fields validated".into())
                } else {
                    operation.map_or(Ok(String::new()), |op| {
                        production_setup::perform(op, &setup)
                    })
                };
                let operation_failed = operation.is_some() && check.is_err();
                let diagnostics = rpc("service.diagnostics", json!({}));
                let scheduler = rpc("scheduler.status", json!({}));
                let provider = rpc("provider.catalog", json!({}));
                let system = production_setup::status(&setup).ok();
                Ok(json!({
                    "executable":setup.executable,"port":setup.port,
                    "active":system.as_ref().map(|status| &status.state),
                    "override_saved":system.as_ref().is_some_and(|status| status.configured),
                    "authorized":system.as_ref().and_then(|status| status.account.as_ref().ok().copied().flatten()),
                    "account_check_failed":system.as_ref().is_some_and(|status| status.account.is_err()),
                    "diagnostics_error":diagnostics.as_ref().err(),
                    "diagnostics":diagnostics.ok(),"scheduler":scheduler.ok(),"providers":provider.ok(),
                    // External command stdout, stderr, account details, and proxy credentials stay out of native views.
                    "check":check.ok().filter(|message| !message.is_empty()),
                    "operation_failed":operation_failed,
                    "connection_check":*operation == Some(Operation::Diagnose),
                }))
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) kind: Kind,
    list: Listing,
    selected: Option<String>,
    detail: Value,
    editing: bool,
    preview: Option<(Value, Value)>,
    edit_revision: i64,
    preview_open: bool,
    templates: Value,
    showing_templates: bool,
    node: Option<String>,
    pub(super) document: TextEditor,
    pub(super) executable: TextEditor,
    pub(super) port: TextEditor,
    pub(super) confirm_text: TextEditor,
    runtime: Value,
    pub(super) scroll: usize,
    runtime_confirmation: Option<Operation>,
}

#[derive(Clone, Debug)]
pub(super) enum Input {
    Kind(Kind),
    Select(String),
    New,
    Edit,
    Back,
    Refresh,
    Next,
    Previous,
    Validate,
    Preview,
    Save,
    Remove,
    Templates,
    Template(String),
    Node(String),
    ScheduleAction(&'static str),
    RuntimeOperation(Operation),
    SaveConnection,
    CancelRuntimeOperation,
    ConfirmRuntimeOperation,
    OpenExecution { task: String, execution: String },
}

impl State {
    pub(super) fn has_editor(&self) -> bool {
        self.editing && !self.preview_open
    }

    fn setup(&self) -> Setup {
        Setup {
            executable: self.executable.text().into(),
            port: self.port.text().into(),
        }
    }

    pub(super) fn query(&self, page: Page, project: Option<String>) -> Option<Request> {
        if page == Page::Runtime {
            return Some(Request::Runtime {
                setup: self.setup(),
                operation: None,
            });
        }
        let project = project?;
        if let Some(id) = &self.selected {
            Some(Request::Detail {
                kind: self.kind,
                project,
                id: id.clone(),
            })
        } else {
            Some(Request::List {
                kind: self.kind,
                project,
                cursor: self.list.cursor.clone(),
            })
        }
    }

    pub(super) fn changed(&mut self, field: Field) {
        match field {
            Field::Definition => {
                self.preview = None;
                self.preview_open = false;
                self.node = None;
            }
            Field::CodexExecutable | Field::CodexPort => {
                self.runtime["check"] = Value::Null;
                self.runtime["authorized"] = Value::Null;
                self.runtime_confirmation = None;
            }
            _ => {}
        }
    }

    pub(super) fn apply(&mut self, request: Request, result: Value) {
        match request {
            Request::List { .. } => self.list.replace(result),
            Request::Detail { .. } => self.detail = result,
            Request::Validate { kind, params } => {
                if kind == Kind::Workflow
                    && !self.detail.is_null()
                    && result["graph"]["key"] != self.detail["key"]
                {
                    self.preview = None;
                    self.preview_open = false;
                } else {
                    self.preview = Some((params, result));
                    self.preview_open = true;
                }
            }
            Request::Scheduler => {}
            Request::Templates => {
                self.templates = result;
                self.showing_templates = true;
            }
            Request::Runtime { .. } => {
                self.executable = TextEditor::new(value(&result, "executable").into());
                self.port = TextEditor::new(value(&result, "port").into());
                self.runtime = result;
            }
        }
    }

    fn request(&self, operation: Option<Operation>) -> Query {
        Query::Manage(Box::new(Request::Runtime {
            setup: self.setup(),
            operation,
        }))
    }
}

impl WmctermApplication {
    pub(crate) fn open_runtime_control(&mut self) {
        self.set_main_mode(MainMode::Project);
        self.apply_project_action(Action::Page(Page::Runtime));
    }

    pub(crate) fn open_test_recipes(&mut self, project: String) {
        self.set_main_mode(MainMode::Project);
        if self.project_ui.project.as_deref() != Some(project.as_str()) {
            self.apply_project_action(Action::Select(project));
        }
        self.apply_project_action(Action::Manage(Input::Kind(Kind::Recipe)));
    }

    pub(super) fn apply_management(&mut self, input: Input) {
        if matches!(input, Input::Refresh) && self.project_ui.unknown {
            self.apply_project_action(Action::Refresh);
            return;
        }
        if let Input::OpenExecution { task, execution } = &input {
            self.load_orchestration_view(
                orchestration_browser::View::WorkflowDag {
                    task: task.clone(),
                    execution: execution.clone(),
                },
                None,
                false,
            );
            return;
        }
        let state = &mut self.project_ui;
        state.notice = None;
        state.error = false;
        let m = &mut state.management;
        let kind = m.kind;
        let project = state.project.clone();
        let args = |m: &State| -> Result<Value, String> {
            let project = project.as_deref().ok_or("Choose a project first")?;
            kind.input(m.document.text(), project, &m.detail)
        };
        let mut refresh = false;
        let mut submit = None;
        match input {
            Input::Kind(kind) => {
                m.kind = kind;
                m.list = Listing::default();
                m.selected = None;
                m.detail = Value::Null;
                m.editing = false;
                m.preview = None;
                m.preview_open = false;
                m.showing_templates = false;
                state.go(Page::Workflows);
            }
            Input::Select(id) => {
                state.route = state.route.wrapping_add(1);
                m.selected = Some(id);
                m.detail = Value::Null;
                m.editing = false;
                m.preview = None;
                m.preview_open = false;
                m.node = None;
                refresh = true;
            }
            Input::New => {
                state.route = state.route.wrapping_add(1);
                m.selected = None;
                m.detail = Value::Null;
                m.editing = true;
                m.edit_revision = 0;
                m.preview = None;
                m.preview_open = false;
                m.node = None;
                m.document = TextEditor::new(kind.template());
                state.invalidate_read();
            }
            Input::Edit => {
                if !m.detail.is_null() {
                    m.document = TextEditor::new(kind.edit(&m.detail));
                    m.editing = true;
                    let revision = if kind == Kind::Schedule {
                        "revision"
                    } else {
                        "latest_version"
                    };
                    m.edit_revision = m.detail[revision].as_i64().unwrap_or(0);
                    m.preview = None;
                    m.preview_open = false;
                    state.invalidate_read();
                }
            }
            Input::Back => {
                state.route = state.route.wrapping_add(1);
                if m.preview_open {
                    m.preview_open = false;
                } else if m.showing_templates {
                    m.showing_templates = false;
                } else if m.editing && m.selected.is_some() {
                    m.editing = false;
                    m.preview = None;
                } else {
                    m.editing = false;
                    m.selected = None;
                    m.detail = Value::Null;
                    m.preview = None;
                    refresh = true;
                }
                state.invalidate_read();
            }
            Input::Refresh => refresh = true,
            Input::Next | Input::Previous => {
                let list = &mut m.list;
                if matches!(input, Input::Next) {
                    if let Some(next) = list.next.clone() {
                        list.previous.push(list.cursor.replace(next));
                    }
                } else if let Some(cursor) = list.previous.pop() {
                    list.cursor = cursor;
                }
                refresh = true;
            }
            Input::Validate => match args(m) {
                Ok(params) => {
                    state.request(Query::Manage(Box::new(Request::Validate { kind, params })))
                }
                Err(error) => {
                    state.notice = Some(error);
                    state.error = true;
                }
            },
            Input::Preview => m.preview_open = !m.preview_open,
            Input::Save => match args(m) {
                Ok(mut params)
                    if m.preview
                        .as_ref()
                        .is_some_and(|(verified, _)| verified == &params) =>
                {
                    let version = m.edit_revision;
                    let method = match kind {
                        Kind::Agent => "agent_definition.publish",
                        Kind::Workflow => "workflow.publish",
                        Kind::Recipe => "test_recipe.publish",
                        Kind::Schedule if m.selected.is_some() => "schedule.update",
                        Kind::Schedule => "schedule.create",
                    };
                    match kind {
                        Kind::Agent | Kind::Workflow => {
                            params["expected_revision"] = json!(version)
                        }
                        Kind::Schedule if m.selected.is_some() => {
                            params["schedule_id"] = m.detail["id"].clone();
                            params["expected_revision"] = json!(version);
                        }
                        _ => {}
                    }
                    submit = Some(make_write(method, params));
                }
                _ => {
                    state.notice = Some("Validate the current document before saving".into());
                    state.error = true;
                }
            },
            Input::Remove => {
                if let Some(project) = project
                    && !m.detail.is_null()
                    && state.pending.is_none()
                {
                    let mut params = json!({"project_id":project,"expected_revision":m.detail["latest_version"]});
                    let method = match kind {
                        Kind::Agent => {
                            params["definition_id"] = m.detail["definition_id"].clone();
                            "agent_definition.archive"
                        }
                        Kind::Workflow => {
                            params["workflow_id"] = m.detail["workflow_id"].clone();
                            "workflow.archive"
                        }
                        Kind::Recipe => {
                            params["reference"] = m.detail["reference"].clone();
                            params["expected_sha256"] = m.detail["sha256"].clone();
                            "test_recipe.delete"
                        }
                        Kind::Schedule => {
                            params["schedule_id"] = m.detail["id"].clone();
                            params["expected_revision"] = m.detail["revision"].clone();
                            "schedule.delete"
                        }
                    };
                    state.confirmation = Some((
                        make_write(method, params),
                        "Remove the selected definition?",
                        "移除当前定义？",
                    ));
                }
            }
            Input::Templates => state.request(Query::Manage(Box::new(Request::Templates))),
            Input::Template(source) => {
                m.selected = None;
                m.detail = Value::Null;
                m.document = TextEditor::new(source);
                m.edit_revision = 0;
                m.showing_templates = false;
                m.editing = true;
                m.preview = None;
                m.preview_open = false;
                state.invalidate_read();
            }
            Input::Node(id) => {
                m.node = if m.node.as_ref() == Some(&id) {
                    None
                } else {
                    Some(id)
                };
                state.management.scroll = 0;
            }
            Input::ScheduleAction(method) => {
                let params = if method.starts_with("scheduler.") {
                    json!({"expected_revision":m.runtime["scheduler"]["revision"]})
                } else {
                    json!({"project_id":project,"schedule_id":m.detail["id"],"expected_revision":m.detail["revision"]})
                };
                if method == "schedule.disable" && state.pending.is_none() {
                    state.confirmation = Some((
                        make_write(method, params),
                        "Disable future occurrences?",
                        "停止以后各次派发？",
                    ));
                } else {
                    submit = Some(make_write(method, params));
                }
            }
            Input::SaveConnection => {
                if m.runtime["check"].is_string() {
                    let saved = connection_path()
                        .ok_or("Configuration directory unavailable")
                        .and_then(|path| {
                            super::execution_location::write_private_json(
                                &path,
                                &json!({"executable":m.executable.text(),"port":m.port.text()}),
                            )
                            .map_err(|_| "Could not save connection settings")
                        });
                    state.error = saved.is_err();
                    state.notice = Some(
                        saved
                            .err()
                            .unwrap_or("Connection saved for this GUI / 已保存连接设置")
                            .into(),
                    );
                }
            }
            Input::RuntimeOperation(operation) => {
                m.confirm_text.clear();
                let checking = matches!(operation, Operation::Diagnose);
                if checking && state.loading.is_empty() {
                    let request = m.request(Some(operation));
                    state.request(request);
                } else if !checking {
                    m.runtime_confirmation = Some(operation);
                }
            }
            Input::CancelRuntimeOperation => m.runtime_confirmation = None,
            Input::ConfirmRuntimeOperation => {
                if state.loading.is_empty()
                    && let Some(operation) = m.runtime_confirmation
                    && confirmation_word(operation)
                        .is_none_or(|word| m.confirm_text.text().trim() == word)
                {
                    m.runtime_confirmation = None;
                    m.confirm_text.clear();
                    let request = m.request(Some(operation));
                    state.request(request);
                }
            }
            Input::OpenExecution { .. } => unreachable!(),
        }
        if refresh {
            state.management.scroll = 0;
            state.query_page();
        }
        if let Some(submit) = submit
            && state.pending.is_none()
        {
            self.start_project_write(submit);
        }
    }
}

pub(super) fn apply_write(state: &mut ProjectUi, method: &str, value: &Value) {
    if state.route == state.pending_route {
        let m = &mut state.management;
        if matches!(
            method,
            "agent_definition.publish"
                | "workflow.publish"
                | "test_recipe.publish"
                | "schedule.create"
                | "schedule.update"
        ) {
            m.selected = string(value, m.kind.response_id()).map(str::to_owned);
            m.editing = false;
            m.preview = None;
            m.preview_open = false;
            m.detail = Value::Null;
        } else if method.ends_with(".archive") || method.ends_with(".delete") {
            m.selected = None;
            m.detail = Value::Null;
            m.preview = None;
            m.preview_open = false;
            m.list.cursor = None;
        }
        state.notice = Some("Saved / 已保存".into());
        state.query_page();
    }
}

pub(super) fn recheck(write: &Mutation) -> Query {
    let (prefix, method) = write.method.split_once('.').unwrap_or_default();
    let kind = Kind::ALL.into_iter().find(|kind| kind.key() == prefix);
    let project = value(&write.params, "project_id").to_owned();
    Query::Manage(Box::new(match kind {
        Some(Kind::Schedule) if !matches!(method, "delete" | "create") => Request::Detail {
            kind: Kind::Schedule,
            project,
            id: value(&write.params, "schedule_id").into(),
        },
        Some(kind) => Request::List {
            kind,
            project,
            cursor: None,
        },
        None => Request::Scheduler,
    }))
}

pub(super) fn is_write(method: &str) -> bool {
    [
        "agent_definition.",
        "workflow.",
        "test_recipe.",
        "schedule.",
        "scheduler.",
    ]
    .iter()
    .any(|prefix| method.starts_with(prefix))
}

fn control(p: &mut Paint<'_>, area: ui::Bounds, title: &str, input: Input, selected: bool) {
    p.button(area, title, Action::Manage(input), selected);
}

fn lines(p: &mut Paint<'_>, area: ui::Bounds, lines: &[String]) {
    let scroll = ui::scrolled_range(
        lines.len(),
        p.state.management.scroll,
        (area.height / 23.0) as usize,
    );
    for (row, line) in lines[scroll].iter().enumerate() {
        p.text(
            rect(
                area.x + 6.0,
                area.y + row as f32 * 23.0,
                area.width - 12.0,
                21.0,
            ),
            line,
            13.0,
            p.foreground,
        );
    }
}

pub(super) fn paint(p: &mut Paint<'_>, lang: Language, area: ui::Bounds) {
    let m = &p.state.management;
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let width = (area.width - 12.0) / 4.0;
    for (i, kind) in Kind::ALL.into_iter().enumerate() {
        control(
            p,
            rect(area.x + i as f32 * (width + 4.0), area.y, width, 28.0),
            kind.title(lang),
            Input::Kind(kind),
            m.kind == kind,
        );
    }
    let top = area.y + 40.0;
    let (x, w) = (area.x, area.width);
    if p.state.project.is_none() {
        p.text(
            rect(x, top, w, 30.0),
            t(
                "Choose a project to manage definitions",
                "选择项目后管理定义",
            ),
            14.0,
            p.muted,
        );
        return;
    }
    if m.editing || m.selected.is_some() || m.showing_templates {
        control(
            p,
            rect(x, top, 93.0, 27.0),
            t("Back", "返回"),
            Input::Back,
            false,
        );
    }
    if m.showing_templates {
        for (i, item) in items(&m.templates).iter().enumerate() {
            control(
                p,
                rect(x, top + 36.0 + i as f32 * 30.0, w, 27.0),
                value(item, "key"),
                Input::Template(value(item, "toml").into()),
                false,
            );
        }
        return;
    }
    if m.editing {
        control(
            p,
            rect(x + 100.0, top, 97.0, 27.0),
            t("Validate", "校验"),
            Input::Validate,
            false,
        );
        if m.preview.is_some() {
            control(
                p,
                rect(x + 203.0, top, 116.0, 27.0),
                if m.preview_open {
                    t("Edit source", "编辑源文本")
                } else {
                    t("View preview", "查看预检")
                },
                Input::Preview,
                m.preview_open,
            );
            control(
                p,
                rect(x + 327.0, top, 96.0, 27.0),
                t("Save", "保存"),
                Input::Save,
                false,
            );
        }
        let format = if m.kind == Kind::Workflow {
            "Workflow TOML"
        } else {
            "JSON"
        };
        let body = rect(x, top + 57.0, w, area.height - 143.0);
        if let Some((_, preview)) = &m.preview
            && m.preview_open
        {
            p.text(
                rect(x, top + 32.0, w, 22.0),
                t("Validated by daemon", "已由 daemon 校验"),
                13.0,
                p.muted,
            );
            if m.kind == Kind::Workflow {
                dag(p, lang, body, &preview["graph"]);
            } else {
                lines(p, body, &preview_lines(m.kind, preview, lang));
            }
        } else {
            p.labeled_field(
                x,
                top + 33.0,
                w,
                area.height - 145.0,
                format,
                Field::Definition,
            );
        }
        return;
    }
    if m.selected.is_some() {
        if m.detail.is_null() {
            p.text(
                rect(x, top + 39.0, w, 26.0),
                t("Loading definition…", "正在加载定义…"),
                13.0,
                p.muted,
            );
            control(
                p,
                rect(x + 100.0, top, 91.0, 27.0),
                t("Refresh", "刷新"),
                Input::Refresh,
                false,
            );
            return;
        }
        control(
            p,
            rect(x + 100.0, top, 91.0, 27.0),
            t("Edit", "编辑"),
            Input::Edit,
            false,
        );
        control(
            p,
            rect(x + 197.0, top, 91.0, 27.0),
            t("Remove", "移除"),
            Input::Remove,
            false,
        );
        control(
            p,
            rect(x + 294.0, top, 91.0, 27.0),
            t("Refresh", "刷新"),
            Input::Refresh,
            false,
        );
        if m.kind == Kind::Schedule {
            paint_schedule(
                p,
                lang,
                rect(x, top + 38.0, w, area.height - 120.0),
                &m.detail,
            );
        } else if m.kind == Kind::Workflow {
            dag(
                p,
                lang,
                rect(x, top + 39.0, w, area.height - 108.0),
                &m.detail["graph"],
            );
        } else {
            let data = if m.kind == Kind::Agent {
                preview_lines(Kind::Agent, &m.detail, lang)
            } else {
                let mut data = vec![format!(
                    "{} · SHA-256 {}",
                    value(&m.detail, "reference"),
                    value(&m.detail, "sha256")
                )];
                data.extend(pretty(&m.detail["definition"]).lines().map(str::to_owned));
                data
            };
            lines(p, rect(x, top + 39.0, w, area.height - 110.0), &data);
        }
        return;
    }
    control(
        p,
        rect(x, top, 99.0, 27.0),
        t("New", "新建"),
        Input::New,
        false,
    );
    control(
        p,
        rect(x + 106.0, top, 99.0, 27.0),
        t("Refresh", "刷新"),
        Input::Refresh,
        false,
    );
    if m.kind == Kind::Workflow {
        control(
            p,
            rect(x + 212.0, top, 118.0, 27.0),
            t("Templates", "模板"),
            Input::Templates,
            false,
        );
    }
    let header = rect(x, top + 38.0, w, 26.0);
    p.columns(
        header,
        &[
            (t("Definition", "定义"), 0.41),
            (t("Revision / State", "修订 / 状态"), 0.19),
            (t("Identity", "标识"), 0.4),
        ],
        true,
    );
    let capacity = ((area.height - 137.0) / 30.0).max(1.0) as usize;
    if m.list.items.is_empty() {
        p.text(
            rect(x, top + 75.0, w, 28.0),
            if p.state.loading.is_empty() {
                t("No definitions on this page", "此页没有定义")
            } else {
                t("Loading…", "正在加载…")
            },
            13.0,
            p.muted,
        );
    }
    let visible = ui::scrolled_range(m.list.items.len(), m.scroll, capacity);
    for (i, row) in m.list.items[visible].iter().enumerate() {
        let bounds = rect(x, top + 66.0 + 30.0 * i as f32, w, 29.0);
        p.fill(bounds, p.panel);
        let label = row["name"]
            .as_str()
            .or_else(|| row["key"].as_str())
            .unwrap_or_else(|| value(row, "id"));
        let revision = row["version"]
            .as_u64()
            .map(|v| format!("v{v}"))
            .unwrap_or_else(|| state_text(lang, value(row, "state")).to_owned());
        let id = value(row, m.kind.response_id());
        let identity = if m.kind == Kind::Schedule {
            utc(row["next_due_ms"].as_i64())
        } else {
            id.to_owned()
        };
        p.columns(
            bounds,
            &[(label, 0.41), (&revision, 0.19), (&identity, 0.4)],
            false,
        );
        p.hits
            .push((bounds, Action::Manage(Input::Select(id.to_owned()))));
    }
    let y = area.y + area.height - 34.0;
    if !m.list.previous.is_empty() {
        control(
            p,
            rect(x, y, 107.0, 27.0),
            t("Previous page", "上一页"),
            Input::Previous,
            false,
        );
    }
    if m.list.next.is_some() {
        control(
            p,
            rect(x + 113.0, y, 107.0, 27.0),
            t("Next page", "下一页"),
            Input::Next,
            false,
        );
    }
}

fn preview_lines(kind: Kind, preview: &Value, lang: Language) -> Vec<String> {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    if kind == Kind::Agent {
        let mut data = vec![
            format!("{} · {}", value(preview, "key"), value(preview, "name")),
            t(
                "Project: ownership only. Model “default”: Provider selection.",
                "项目限定定义归属。default 模型由 Provider 选择。",
            )
            .into(),
            t(
                "Tools: codex-standard · Network: off · Runner applies host policy",
                "工具策略 codex-standard · 网络关闭 · Runner 应用宿主策略",
            )
            .into(),
        ];
        if let Some(fields) = preview["definition"].as_object() {
            for (key, value) in fields {
                let source = preview["sources"][key]
                    .as_str()
                    .unwrap_or("published_revision");
                data.push(format!("{key} = {value}  ·  {source}"));
            }
        }
        data
    } else if kind == Kind::Schedule {
        let mut data = vec![format!(
            "{} · {}",
            t("First due", "首次触发"),
            utc(preview["first_due_ms"].as_i64())
        )];
        data.extend(pretty(preview).lines().map(str::to_owned));
        data
    } else {
        pretty(preview).lines().map(str::to_owned).collect()
    }
}

// UTC civil date conversion. Dates are limited by the daemon before rendering.
fn utc(milliseconds: Option<i64>) -> String {
    let Some(ms) = milliseconds else {
        return "—".into();
    };
    let seconds = ms.div_euclid(1000);
    let z = seconds.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let day_seconds = seconds.rem_euclid(86400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        day_seconds / 3600,
        day_seconds / 60 % 60,
        day_seconds % 60
    )
}

fn paint_schedule(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, data: &Value) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let (x, y, w) = (area.x, area.y, area.width);
    let lines = [
        format!(
            "{} · {}   |   {} ms",
            t("Schedule definition", "计划定义"),
            state_text(lang, value(data, "state")),
            data["interval_ms"]
        ),
        format!(
            "{}: {}",
            t("Next due", "下次触发"),
            utc(data["next_due_ms"].as_i64())
        ),
        format!(
            "{}: {}",
            t("Workflow revision", "工作流修订"),
            value(data, "workflow_revision_id")
        ),
        format!(
            "{}: {}",
            t("Dispatch reason", "派发原因"),
            data["reason_code"]
                .as_str()
                .or_else(|| data["scheduler"]["reason_code"].as_str())
                .unwrap_or_else(|| if data["scheduler"]["paused"] == true {
                    t("Scheduler paused", "调度器已暂停")
                } else {
                    "—"
                }),
        ),
    ];
    for (i, line) in lines.into_iter().enumerate() {
        p.text(
            rect(x, y + i as f32 * 23.0, w, 23.0),
            line,
            13.0,
            p.foreground,
        );
    }
    let enabled = data["state"] == "enabled";
    control(
        p,
        rect(x, y + 100.0, 114.0, 28.0),
        if enabled {
            t("Pause", "暂停")
        } else {
            t("Enable", "启用")
        },
        Input::ScheduleAction(if enabled {
            "schedule.pause"
        } else {
            "schedule.resume"
        }),
        false,
    );
    if data["state"] != "disabled" {
        control(
            p,
            rect(x + 122.0, y + 100.0, 114.0, 28.0),
            t("Disable", "禁用"),
            Input::ScheduleAction("schedule.disable"),
            false,
        );
    }
    p.text(
        rect(x, y + 141.0, w, 24.0),
        t(
            "Recent occurrences · open Execution",
            "最近触发 · 打开执行批次",
        ),
        13.0,
        p.muted,
    );
    let records = data["occurrences"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let capacity = ((area.height - 180.0) / 29.0).max(0.0) as usize;
    let visible = ui::scrolled_range(records.len(), p.state.management.scroll, capacity);
    for (i, record) in records[visible].iter().enumerate() {
        let title = format!(
            "{} · {} · {}",
            utc(record["due_at_ms"].as_i64()),
            state_text(lang, value(record, "execution_state")),
            value(record, "execution_id")
        );
        control(
            p,
            rect(x, y + 170.0 + i as f32 * 29.0, w, 27.0),
            &title,
            Input::OpenExecution {
                task: value(record, "task_id").into(),
                execution: value(record, "execution_id").into(),
            },
            false,
        );
    }
}

fn dag(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, graph: &Value) {
    let m = &p.state.management;
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let Some(nodes) = graph["nodes"].as_array() else {
        return;
    };
    let graph_view = json!({
        "nodes":nodes.iter().map(|compiled| json!({"id":compiled["node"]["id"]})).collect::<Vec<_>>(),
        "edges":nodes.iter().flat_map(|compiled| {
            let node=&compiled["node"];
            node["needs"].as_array().into_iter().flatten()
                .map(move |parent| json!({"parent_id":parent,"child_id":node["id"]}))
        }).collect::<Vec<_>>()
    });
    let depths = super::execution::levels(&graph_view);
    p.text(
        rect(area.x, area.y, area.width, 25.0),
        format!(
            "{} · {}",
            t("Workflow definition DAG", "工作流定义 DAG"),
            value(graph, "key")
        ),
        14.0,
        p.foreground,
    );
    let inputs = graph["inputs"]
        .as_object()
        .map(|v| v.keys().cloned().collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    p.text(
        rect(area.x, area.y + 25.0, area.width, 23.0),
        format!(
            "{}: {inputs}   ·   {}: {}",
            t("Workflow inputs", "工作流输入"),
            t("Parallel", "并行度"),
            graph["max_parallel"]
        ),
        13.0,
        p.muted,
    );
    let start = area.y + 55.0;
    if let Some(id) = &m.node
        && let Some(compiled) = nodes
            .iter()
            .find(|entry| entry["node"]["id"] == id.as_str())
    {
        control(
            p,
            rect(area.x, start, 150.0, 27.0),
            t("Back to DAG", "返回 DAG"),
            Input::Node(id.clone()),
            false,
        );
        let node = &compiled["node"];
        let mut rows = vec![format!("{} · {}", id, value(node, "kind"))];
        for field in [
            "agent",
            "workspace",
            "needs",
            "inputs",
            "outputs",
            "gate",
            "check",
            "when",
        ] {
            if !node[field].is_null() {
                rows.push(format!("{field}: {}", node[field]));
            }
        }
        if let Some(revision) = compiled["agent"]["revision_id"].as_str() {
            rows.push(format!("Agent revision: {revision}"));
        }
        lines(
            p,
            rect(area.x, start + 32.0, area.width, area.height - 87.0),
            &rows,
        );
        return;
    }
    let capacity = ((area.height - 55.0) / 32.0).max(0.0) as usize;
    let visible = ui::scrolled_range(nodes.len().min(64), m.scroll, capacity);
    for (i, compiled) in nodes[visible].iter().enumerate() {
        let node = &compiled["node"];
        let id = value(node, "id");
        let depth = depths.get(id).copied().unwrap_or(0).min(8);
        let inset = depth as f32 * 13.0;
        let parents = node["needs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if parents.is_empty() {
            String::new()
        } else {
            format!("   ← {parents}")
        };
        let role = node["agent"]
            .as_str()
            .or_else(|| node["gate"].as_str())
            .or_else(|| node["check"].as_str())
            .unwrap_or("");
        let label = format!("{id} · {} {role}{suffix}", value(node, "kind"));
        control(
            p,
            rect(
                area.x + inset,
                start + 32.0 * i as f32,
                area.width - inset,
                30.0,
            ),
            &label,
            Input::Node(id.into()),
            false,
        );
    }
}

fn connection_path() -> Option<PathBuf> {
    Some(state_path()?.with_file_name("project-runtime-connection.json"))
}

fn load_connection() -> Option<Setup> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(connection_path()?)
        .ok()?
        .take(4097)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 4096 {
        return None;
    }
    let data: Value = serde_json::from_slice(&bytes).ok()?;
    let executable = string(&data, "executable")?;
    let port = string(&data, "port")?;
    executable.starts_with('/').then_some(())?;
    executable
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"/._-@".contains(&byte))
        .then_some(())?;
    port.parse::<u16>().ok().filter(|port| *port != 0)?;
    Some(Setup {
        executable: executable.to_owned(),
        port: port.to_owned(),
    })
}

fn confirmation_word(operation: Operation) -> Option<&'static str> {
    match operation {
        Operation::Enable => Some("ENABLE"),
        Operation::Start => Some("START"),
        _ => None,
    }
}

pub(super) fn runtime(p: &mut Paint<'_>, lang: Language, area: ui::Bounds) {
    let m = &p.state.management;
    let r = &m.runtime;
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let (x, y, w) = (area.x, area.y, area.width);
    control(
        p,
        rect(x, y, 106.0, 28.0),
        t("Refresh", "刷新"),
        Input::Refresh,
        false,
    );
    p.text(
        rect(x + 116.0, y + 4.0, w - 116.0, 25.0),
        if p.state.loading.is_empty() {
            t("Runtime Control", "运行控制")
        } else {
            t("Checking Runtime…", "正在检查运行状态…")
        },
        15.0,
        p.foreground,
    );
    let d = &r["diagnostics"];
    let active = value(r, "active");
    let counts = &d["counts"];
    let dispatch = if r["diagnostics"].is_null() {
        t("unknown", "未知")
    } else if d["production_block_reason"].is_null() {
        t("admitted", "已准入")
    } else {
        value(d, "production_block_reason")
    };
    p.text(
        rect(x, y + 38.0, w, 24.0),
        format!(
            "daemon {} · systemd {active} · {} {dispatch}",
            value(d, "version"),
            t("Dispatch", "派发")
        ),
        13.0,
        p.foreground,
    );
    p.text(
        rect(x, y + 62.0, w, 24.0),
        format!(
            "{} {} · {} {} · {} {}",
            t("Active runs", "活动任务"),
            counts["active_runs"],
            t("Uncertain", "待人工协调"),
            counts["uncertain_runs"],
            t("Worktree leases", "工作树租约"),
            counts["worktree_claims"]
        ),
        13.0,
        p.foreground,
    );
    let scheduler = &r["scheduler"];
    if let Some(paused) = scheduler["paused"].as_bool() {
        control(
            p,
            rect(x, y + 89.0, 157.0, 27.0),
            if paused {
                t("Resume Scheduler", "恢复调度器")
            } else {
                t("Pause Scheduler", "暂停调度器")
            },
            Input::ScheduleAction(if paused {
                "scheduler.resume"
            } else {
                "scheduler.pause"
            }),
            false,
        );
        p.text(
            rect(x + 169.0, y + 93.0, w - 169.0, 24.0),
            if paused {
                t("Scheduler paused", "调度器已暂停")
            } else {
                t("Scheduler ready", "调度器就绪")
            },
            13.0,
            p.muted,
        );
    }
    let account = match r["authorized"].as_bool() {
        Some(true) => t("Dedicated account authorized", "专用账户已授权"),
        Some(false) => t("Dedicated account needs authorization", "专用账户待授权"),
        None if r["account_check_failed"] == true => t("Account check failed", "专用账户检查失败"),
        None => t("Account status unknown", "账户状态未知"),
    };
    p.text(
        rect(x, y + 128.0, w, 25.0),
        format!("Codex · {account}"),
        15.0,
        p.foreground,
    );
    let route_w = w.min(600.0);
    let port_w = route_w.min(135.0);
    p.labeled_field(
        x,
        y + 158.0,
        route_w - port_w - 8.0,
        28.0,
        t("Codex executable", "Codex 可执行文件"),
        Field::CodexExecutable,
    );
    p.labeled_field(
        x + route_w - port_w,
        y + 158.0,
        port_w,
        28.0,
        t("CONNECT port", "CONNECT 端口"),
        Field::CodexPort,
    );
    control(
        p,
        rect(x, y + 216.0, 172.0, 27.0),
        t("Validate connection", "校验连接设置"),
        Input::RuntimeOperation(Operation::Diagnose),
        false,
    );
    let validated = r["check"].is_string();
    if validated {
        control(
            p,
            rect(x + 182.0, y + 216.0, 150.0, 27.0),
            t("Save connection", "保存连接"),
            Input::SaveConnection,
            false,
        );
    }
    let message_x = if validated { 342.0 } else { 182.0 };
    p.text(
        rect(x + message_x, y + 219.0, w - message_x, 24.0),
        if r["operation_failed"] == true && r["connection_check"] == true {
            t(
                "Use the native Codex binary and a valid loopback port.",
                "请选择 Codex 原生可执行文件，并检查本机端口。",
            )
        } else if r["operation_failed"] == true {
            t(
                "Operation failed. Check service, executable and proxy.",
                "操作失败，请检查服务、可执行文件及代理。",
            )
        } else if r["check"].is_string() {
            t("Connection fields validated", "连接字段已校验")
        } else if r["override_saved"] == true {
            t("Dispatch override saved", "已保存派发配置")
        } else {
            t(
                "Apply saved configuration on next service start",
                "已保存的配置在下次启动服务时生效",
            )
        },
        13.0,
        if r["operation_failed"] == true {
            p.warning
        } else {
            p.muted
        },
    );
    let mut buttons = Vec::new();
    if matches!(active, "inactive" | "failed") {
        buttons.extend([
            (t("Authorize account", "授权专用账户"), Operation::Login),
            (t("Sign out", "退出账户"), Operation::Logout),
            (
                if r["override_saved"] == true {
                    t("Remove override", "移除派发配置")
                } else {
                    t("Save dispatch opt-in", "保存派发启用配置")
                },
                if r["override_saved"] == true {
                    Operation::Disable
                } else {
                    Operation::Enable
                },
            ),
            (t("Start service", "启动服务"), Operation::Start),
        ]);
    } else if active == "active" {
        buttons.push((t("Drain and stop", "等待任务并停止"), Operation::Drain));
    }
    let per_row = (w / 175.0).floor().max(1.0) as usize;
    for (i, (label, operation)) in buttons.iter().enumerate() {
        control(
            p,
            rect(
                x + (i % per_row) as f32 * 175.0,
                y + 254.0 + (i / per_row) as f32 * 30.0,
                169.0,
                27.0,
            ),
            label,
            Input::RuntimeOperation(*operation),
            false,
        );
    }
    let meta_y = y + 263.0 + buttons.len().div_ceil(per_row) as f32 * 30.0;
    if let Some(operation) = m.runtime_confirmation {
        let label = match operation {
            Operation::Enable => t(
                "Save explicit dispatch opt-in for next start?",
                "保存明确启用派发的配置？下次启动生效。",
            ),
            Operation::Disable => t(
                "Remove the saved dispatch override?",
                "移除已保存的派发配置？",
            ),
            Operation::Login => t(
                "Open browser for dedicated Codex authorization?",
                "打开浏览器授权 Codex 专用账户？",
            ),
            Operation::Logout => t(
                "Sign out from the dedicated account?",
                "退出 Codex 专用账户？",
            ),
            Operation::Start => t(
                "Start the installed user service using saved settings?",
                "使用已保存的设置启动服务？",
            ),
            Operation::Drain => t(
                "Drain and stop the user service?",
                "等待现有活动结束并停止服务？",
            ),
            Operation::Diagnose => t("Validate connection fields?", "校验连接字段？"),
        };
        p.text(rect(x, meta_y, w, 24.0), label, 13.0, p.warning);
        if let Some(word) = confirmation_word(operation) {
            p.field(
                rect(x + 220.0, meta_y + 25.0, 150.0, 28.0),
                word,
                Field::RuntimeConfirm,
            );
        }
        control(
            p,
            rect(x, meta_y + 25.0, 100.0, 28.0),
            t("Confirm", "确认"),
            Input::ConfirmRuntimeOperation,
            false,
        );
        control(
            p,
            rect(x + 108.0, meta_y + 25.0, 100.0, 28.0),
            t("Cancel", "取消"),
            Input::CancelRuntimeOperation,
            false,
        );
    } else {
        let providers = &r["providers"];
        let mut info = items(providers)
            .iter()
            .map(|row| {
                format!(
                    "Provider {} · {}  /  {}: {}",
                    value(row, "id"),
                    value(row, "protocol_version"),
                    t("Default model", "默认模型"),
                    value(row, "model_default")
                )
            })
            .collect::<Vec<_>>();
        info.push(format!(
            "{}: {} · {}: {}",
            t("Agent resource defaults", "Agent 默认资源"),
            providers["resource_defaults"],
            t("Host controllers", "宿主控制器"),
            d["host_resources"]
        ));
        if r["diagnostics_error"].is_string() {
            info.push(
                t(
                    "Daemon unavailable. Workspace remains available.",
                    "daemon 暂不可用，仍可使用工作区。",
                )
                .into(),
            );
        }
        lines(p, rect(x, meta_y, w, area.height - (meta_y - y)), &info);
    }
}

impl State {
    pub(super) fn save_location(&self, page: Page, project: Option<&str>) {
        let view = match page {
            Page::Workflows => "definitions",
            Page::Runtime => "runtime",
            _ => return,
        };
        super::execution_location::write_data(json!({"view":view,"project":project,
            "kind":self.kind.key(),"selected":self.selected,"cursor":self.list.cursor}));
    }

    pub(super) fn load_location() -> Option<(Option<String>, Page, Self)> {
        let data = super::execution_location::read_data()?;
        let project = super::execution_location::uuid(&data, "project");
        let mut state = Self::default();
        let page = match data["view"].as_str()? {
            "runtime" => Page::Runtime,
            "definitions" if project.is_some() => {
                state.kind = Kind::ALL
                    .into_iter()
                    .find(|kind| data["kind"] == kind.key())?;
                state.selected = data["selected"]
                    .as_str()
                    .filter(|id| id.len() <= 100)
                    .map(str::to_owned);
                state.list.cursor = data["cursor"]
                    .as_str()
                    .filter(|id| id.len() <= 100)
                    .map(str::to_owned);
                Page::Workflows
            }
            _ => return None,
        };
        Some((project, page, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_a_definition_invalidates_validation() {
        let mut state = State {
            preview: Some((json!({"project_id":"first"}), json!({"approved":true}))),
            preview_open: true,
            ..State::default()
        };
        state.changed(Field::Definition);
        assert!(state.preview.is_none());
        assert!(!state.preview_open);
    }

    #[test]
    fn schedule_timestamps_are_utc() {
        assert_eq!(utc(Some(0)), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(Some(-1)), "1969-12-31 23:59:59 UTC");
        assert_eq!(utc(Some(1709251200000)), "2024-03-01 00:00:00 UTC");
    }

    #[test]
    fn draft_edits_cannot_publish_another_agents_key() {
        let detail = json!({"key":"original"});
        assert!(
            Kind::Agent
                .input(&Kind::Agent.template(), "scope", &detail)
                .is_err()
        );
        assert!(
            Kind::Agent
                .input(&Kind::Agent.template(), "scope", &Value::Null)
                .is_ok()
        );
    }
}
