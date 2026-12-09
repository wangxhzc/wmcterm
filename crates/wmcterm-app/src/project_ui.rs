//! Project workspace navigation, page state, and RPC completion handling.

use super::*;

mod execution;
mod execution_location;
mod management;

const PAGE_SIZE: usize = 16;
const ROW: f32 = 30.0;
const STATES: [&str; 8] = [
    "draft",
    "queued",
    "running",
    "awaiting_review",
    "blocked",
    "succeeded",
    "failed",
    "cancelled",
];

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum MainMode {
    #[default]
    Workspace,
    Project,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Page {
    #[default]
    Overview,
    Tasks,
    Trees,
    Workflows,
    Runtime,
    Reviews,
    Settings,
    Register,
    Compatibility,
    Execution,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Field {
    ProjectSearch,
    TaskSearch,
    Path,
    Name,
    Base,
    Title,
    Priority,
    Spec,
    Definition,
    CodexExecutable,
    CodexPort,
    RuntimeConfirm,
}

impl Field {
    fn multiline(self) -> bool {
        matches!(self, Self::Spec | Self::Definition)
    }
}

#[derive(Clone, Debug)]
enum Query {
    Catalog {
        cursor: Option<String>,
    },
    Project(String),
    Tasks {
        project: String,
        cursor: Option<String>,
        state: Option<&'static str>,
    },
    Trees {
        project: String,
        cursor: Option<String>,
    },
    Task(String),
    Preview(String),
    Directories(PathBuf),
    Operation(String),
    Reconcile(Box<Query>),
    Manage(Box<management::Request>),
}

impl Query {
    fn read(&self) -> Result<Value, String> {
        match self {
            Self::Reconcile(query) => return query.read(),
            Self::Manage(query) => return query.read(),
            Self::Directories(path) => {
                let directory = path.canonicalize().map_err(|error| error.to_string())?;
                let mut dirs = std::fs::read_dir(&directory)
                    .map_err(|error| error.to_string())?
                    .take(240)
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .filter_map(|entry| entry.path().to_str().map(str::to_owned))
                    .filter(|path| {
                        !std::path::Path::new(path)
                            .file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
                    })
                    .collect::<Vec<_>>();
                dirs.sort_unstable();
                dirs.truncate(28);
                return Ok(json!({"directory": directory, "entries":dirs}));
            }
            _ => {}
        }
        let p = |id: &str| json!({"project_id":id});
        let (method, params) = match self {
            Self::Catalog { cursor, .. } => (
                "project.list",
                json!({"limit":PAGE_SIZE,"page_token":cursor}),
            ),
            Self::Project(id) => {
                let mut project = rpc("project.get", p(id))?;
                if let Some(path) = project["checkout_path"].as_str()
                    && let Ok(preview) = rpc("project.preview", json!({"path":path}))
                {
                    project["checkout_branch"] = preview["branch"].clone();
                }
                return Ok(project);
            }
            Self::Tasks {
                project,
                cursor,
                state,
            } => (
                "task.list",
                json!({"project_id":project,"limit":PAGE_SIZE,"page_token":cursor,"state":state}),
            ),
            Self::Trees { project, cursor } => {
                let mut trees = rpc(
                    "worktree.list",
                    json!({"project_id":project,"limit":PAGE_SIZE,"page_token":cursor}),
                )?;
                if let Ok(tasks) = rpc("task.list", json!({"project_id":project,"limit":PAGE_SIZE}))
                {
                    trees["known_tasks"] = tasks["items"].clone();
                }
                return Ok(trees);
            }
            Self::Task(id) => ("task.get", json!({"task_id":id})),
            Self::Preview(path) => ("project.preview", json!({"path":path})),
            Self::Operation(id) => ("operation.get", json!({"operation_id":id})),
            Self::Reconcile(_) | Self::Directories(_) | Self::Manage(_) => unreachable!(),
        };
        rpc(method, params)
    }
}

fn rpc(method: &str, params: Value) -> Result<Value, String> {
    wmcterm_orchestration::call(method, params)
}

#[derive(Clone, Debug)]
pub(super) struct Ticket {
    revision: u64,
    query: Query,
}

#[derive(Clone, Debug)]
struct Mutation {
    method: &'static str,
    params: Value,
}

pub(super) struct ExecutionWrite {
    pub generation: u64,
    pub method: &'static str,
    pub params: Value,
    pub view: orchestration_browser::View,
    pub unknown: bool,
    pub checked: bool,
}

pub(super) fn uncertain_execution_write(error: &str) -> bool {
    returned_rpc_error(error).is_none_or(|code| matches!(code, -32019 | -32021 | -32603))
}

#[derive(Debug)]
pub(super) enum Reply {
    Read(Ticket, Result<Value, String>),
    Write(Result<Value, String>),
}

#[derive(Clone, Debug)]
enum Action {
    Select(String),
    SelectSettings(String),
    Page(Page),
    Catalog,
    CatalogMore,
    CatalogPrevious,
    Sidebar,
    Refresh,
    Previous,
    Next,
    Filter,
    StartRegister,
    FromWorkspace,
    Preview,
    Browse(Option<PathBuf>),
    ChooseDirectory,
    CloseBrowse,
    Register,
    OpenCheckout,
    Focus(Field),
    NewDraft,
    SelectTask(String),
    BackToTasks,
    SaveDraft,
    SaveSettings,
    ChangeState(&'static str),
    NewTree,
    SelectTree(String),
    Copy(String),
    CheckOperation(String),
    RemoveTree(Value),
    Compatibility(orchestration_browser::Action),
    Confirm(Mutation, &'static str, &'static str),
    Submit(Mutation),
    ClearConfirmation,
    RetryWrite,
    BrowserBack,
    BrowserActions,
    ToggleRetryNode(String),
    RetryNodes,
    ReplayBrowserWrite,
    Manage(management::Input),
}

#[derive(Default)]
struct Form {
    path: TextEditor,
    name: TextEditor,
    base: TextEditor,
    title: TextEditor,
    priority: TextEditor,
    spec: TextEditor,
}

#[derive(Default)]
struct Listing {
    items: Vec<Value>,
    cursor: Option<String>,
    previous: Vec<Option<String>>,
    next: Option<String>,
    scroll: usize,
}

impl Listing {
    fn replace(&mut self, data: Value) {
        self.items = items(&data).to_vec();
        self.next = string(&data, "next_page_token").map(str::to_owned);
    }
}

pub(super) struct ProjectUi {
    pub mode: MainMode,
    pub sidebar: bool,
    pub sidebar_width: f32,
    pub resizing: bool,
    workspace_focus: (bool, bool, bool),
    page: Page,
    project: Option<String>,
    detail: Value,
    catalog: Listing,
    tasks: Listing,
    trees: Listing,
    tree_tasks: Vec<Value>,
    selected_tree: Option<String>,
    task: Value,
    branch_by_project: HashMap<String, String>,
    task_open: bool,
    filter: usize,
    project_search: TextEditor,
    task_search: TextEditor,
    form: Form,
    preview: Option<(String, Value)>,
    directory_picker: Option<Value>,
    focus: Option<Field>,
    hits: Vec<(ui::Bounds, Action)>,
    editor_bounds: Option<ui::Bounds>,
    scroll: usize,
    legacy_scroll: usize,
    execution_actions: bool,
    execution_stack: Vec<(orchestration_browser::View, usize, usize)>,
    restore_execution_scroll: Option<(usize, usize)>,
    action_scroll: usize,
    retry_nodes: Vec<String>,
    location_loaded: bool,
    management: management::State,

    ticket: u64,
    loading: Vec<Ticket>,
    requested: Option<Query>,
    pending: Option<Mutation>,
    pending_route: u64,
    route: u64,
    operation: Option<String>,
    unknown: bool,
    reconciled: bool,
    context_project: Option<(String, f32, f32)>,
    confirmation: Option<(Mutation, &'static str, &'static str)>,
    notice: Option<String>,
    error: bool,
}

impl Default for ProjectUi {
    fn default() -> Self {
        Self {
            mode: MainMode::Workspace,
            sidebar: true,
            sidebar_width: 210.0,
            resizing: false,
            workspace_focus: (false, false, false),
            page: Page::Overview,
            project: None,
            detail: Value::Null,
            catalog: Listing::default(),
            tasks: Listing::default(),
            trees: Listing::default(),
            tree_tasks: Vec::new(),
            selected_tree: None,
            task: Value::Null,
            branch_by_project: HashMap::new(),
            task_open: false,
            filter: 0,
            project_search: TextEditor::default(),
            task_search: TextEditor::default(),
            form: Form::default(),
            preview: None,
            directory_picker: None,
            focus: None,
            hits: Vec::new(),
            editor_bounds: None,
            scroll: 0,
            legacy_scroll: 0,
            execution_actions: false,
            execution_stack: Vec::new(),
            restore_execution_scroll: None,
            action_scroll: 0,
            retry_nodes: Vec::new(),
            location_loaded: false,
            management: management::State::default(),

            ticket: 0,
            loading: Vec::new(),
            requested: None,
            pending: None,
            pending_route: 0,
            route: 0,
            operation: None,
            unknown: false,
            reconciled: false,
            context_project: None,
            confirmation: None,
            notice: None,
            error: false,
        }
    }
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str()
}

fn value<'a>(data: &'a Value, field: &str) -> &'a str {
    string(data, field).unwrap_or("—")
}

fn items(value: &Value) -> &[Value] {
    value["items"].as_array().map_or(&[], Vec::as_slice)
}

fn make_write(method: &'static str, mut params: Value) -> Mutation {
    params["idempotency_key"] = json!(uuid::Uuid::new_v4());
    Mutation { method, params }
}

impl ProjectUi {
    fn editor(&self, field: Field) -> &TextEditor {
        match field {
            Field::ProjectSearch => &self.project_search,
            Field::TaskSearch => &self.task_search,
            Field::Path => &self.form.path,
            Field::Name => &self.form.name,
            Field::Base => &self.form.base,
            Field::Title => &self.form.title,
            Field::Priority => &self.form.priority,
            Field::Spec => &self.form.spec,
            Field::Definition => &self.management.document,
            Field::CodexExecutable => &self.management.executable,
            Field::CodexPort => &self.management.port,
            Field::RuntimeConfirm => &self.management.confirm_text,
        }
    }

    fn editor_mut(&mut self, field: Field) -> &mut TextEditor {
        match field {
            Field::ProjectSearch => &mut self.project_search,
            Field::TaskSearch => &mut self.task_search,
            Field::Path => &mut self.form.path,
            Field::Name => &mut self.form.name,
            Field::Base => &mut self.form.base,
            Field::Title => &mut self.form.title,
            Field::Priority => &mut self.form.priority,
            Field::Spec => &mut self.form.spec,
            Field::Definition => &mut self.management.document,
            Field::CodexExecutable => &mut self.management.executable,
            Field::CodexPort => &mut self.management.port,
            Field::RuntimeConfirm => &mut self.management.confirm_text,
        }
    }

    fn changed(&mut self, field: Field) {
        match field {
            Field::Path => {
                self.preview = None;
                self.invalidate_read();
            }
            Field::ProjectSearch => self.catalog.scroll = 0,
            Field::TaskSearch => self.tasks.scroll = 0,
            Field::Definition | Field::CodexExecutable | Field::CodexPort => {
                self.management.changed(field);
                self.invalidate_read();
            }
            _ => {}
        }
    }

    fn invalidate_read(&mut self) {
        self.ticket = self.ticket.wrapping_add(1);
        self.requested = None;
    }

    fn request(&mut self, query: Query) {
        self.ticket = self.ticket.wrapping_add(1);
        self.requested = Some(query);
    }

    fn query_page(&mut self) {
        if matches!(self.page, Page::Workflows | Page::Runtime) {
            if let Some(query) = self.management.query(self.page, self.project.clone()) {
                self.request(Query::Manage(Box::new(query)));
            }
            return;
        }
        let Some(project) = self.project.clone() else {
            return;
        };
        match self.page {
            Page::Tasks | Page::Reviews => self.request(Query::Tasks {
                project,
                cursor: self.tasks.cursor.clone(),
                state: STATES.get(self.filter.wrapping_sub(1)).copied(),
            }),
            Page::Trees => self.request(Query::Trees {
                project,
                cursor: self.trees.cursor.clone(),
            }),
            Page::Overview | Page::Settings => self.request(Query::Project(project)),
            _ => {}
        }
    }

    fn go(&mut self, page: Page) {
        self.route = self.route.wrapping_add(1);
        self.focus = None;
        self.context_project = None;
        self.hits.clear();
        self.scroll = 0;
        self.preview = None;
        self.directory_picker = None;
        self.invalidate_read();
        self.page = page;
        self.query_page();
    }

    fn apply_read(&mut self, ticket: Ticket, result: Result<Value, String>) {
        self.loading
            .retain(|active| active.revision != ticket.revision);
        if ticket.revision != self.ticket {
            return;
        }
        let result = match result {
            Ok(value) => value,
            Err(error) => {
                self.notice = Some(error);
                self.error = true;
                return;
            }
        };
        self.error = false;
        if !self.unknown {
            self.notice = None;
        }
        match ticket.query {
            Query::Manage(request) => {
                self.management.apply(*request, result);
                self.management
                    .save_location(self.page, self.project.as_deref());
                if self.catalog.items.is_empty() && self.catalog.cursor.is_none() {
                    self.request(Query::Catalog { cursor: None });
                }
            }
            Query::Catalog { .. } => {
                self.catalog.replace(result);
                if self.project.is_none()
                    && self.page == Page::Overview
                    && let Some(id) = self
                        .catalog
                        .items
                        .first()
                        .and_then(|entry| string(entry, "id"))
                {
                    self.project = Some(id.into());
                    self.query_page();
                } else if let Some(id) = &self.project
                    && self.detail.is_null()
                {
                    self.request(Query::Project(id.clone()));
                }
            }
            Query::Project(id) => {
                if let Some(branch) = string(&result, "checkout_branch") {
                    self.branch_by_project.insert(id, branch.into());
                }
                if self.page == Page::Settings && self.detail.is_null() {
                    self.load_settings(&result);
                }
                self.detail = result;
            }
            Query::Tasks { .. } => self.tasks.replace(result),
            Query::Trees { .. } => {
                self.tree_tasks = result["known_tasks"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                self.trees.replace(result);
            }

            Query::Task(_) => {
                self.form.title = TextEditor::new(value(&result, "title").into());
                self.form.spec = TextEditor::new(value(&result, "spec").into());
                self.form.priority = TextEditor::new(result["priority"].to_string());
                self.task = result;
                self.task_open = true;
            }
            Query::Preview(path) => {
                if path == self.form.path.text().trim() {
                    self.preview = Some((path, result));
                }
            }
            Query::Directories(_) => {
                self.scroll = 0;
                self.directory_picker = Some(result);
            }
            Query::Reconcile(_) => {
                self.reconciled = self.unknown;
                self.error = self.unknown;
            }
            Query::Operation(_) => {
                let outcome = value(&result["outcome"], "diagnostic");
                self.notice = Some(format!(
                    "{} · {} · {}",
                    value(&result, "state"),
                    value(&result, "id"),
                    outcome
                ));
                self.error = matches!(value(&result, "state"), "uncertain" | "failed");
                if !self.error && self.page == Page::Trees {
                    self.query_page();
                }
            }
        }
    }

    fn load_settings(&mut self, detail: &Value) {
        self.form.name = TextEditor::new(value(detail, "name").into());
        self.form.base = TextEditor::new(value(detail, "base_ref").into());
        self.form.path =
            TextEditor::new(string(detail, "checkout_path").unwrap_or_default().into());
    }
}

fn returned_rpc_error(error: &str) -> Option<i32> {
    error
        .split_once("): ")
        .and_then(|(prefix, _)| prefix.rsplit_once(" ("))
        .and_then(|(_, code)| code.parse::<i32>().ok())
        .filter(|code| (-32768..=-32000).contains(code))
}

impl WmctermApplication {
    pub(super) fn set_main_mode(&mut self, mode: MainMode) {
        if self.project_ui.mode == mode {
            return;
        }
        if let Some((_, _, button)) = self.terminal_mouse_capture {
            self.send_captured_terminal_mouse(MouseActionInput::Release, Some(button));
            self.terminal_mouse_capture = None;
        }
        for (_, (terminal, input)) in self.terminal_key_presses.drain() {
            if let Some(runtime) = self.terminals.get(&terminal) {
                let _ = runtime.session.send(SessionCommand::KeyRelease(input));
            }
        }
        self.mouse_pressed = false;
        self.text_edit_drag = None;
        self.sidebar_drag = false;
        self.split_drag = None;
        self.workspace_drag = None;
        self.tab_context_menu = None;
        self.workspace_context_menu = None;
        self.sidebar_context_menu = None;
        self.terminal_context_menu = None;
        self.tab_overflow_menu = None;
        if mode == MainMode::Project {
            self.project_ui.workspace_focus = (
                self.workspace_search_focused,
                self.search_focused,
                self.search_visible,
            );
            self.workspace_search_focused = false;
            self.search_focused = false;
            self.search_visible = false;
        } else {
            (
                self.workspace_search_focused,
                self.search_focused,
                self.search_visible,
            ) = self.project_ui.workspace_focus;
        }
        self.pending_unmodified_tab = None;
        self.workspace_search.clear_preedit();
        self.search_editor.clear_preedit();
        if let Some(field) = self.project_ui.focus.take() {
            self.project_ui.editor_mut(field).clear_preedit();
        }
        self.set_command_palette_visible(false);
        self.project_ui.mode = mode;
        self.project_ui.resizing = false;
        self.navigation_hover = None;
        if mode == MainMode::Project && !self.project_ui.location_loaded {
            self.project_ui.location_loaded = true;
            if let Some((project, page, management)) = management::State::load_location() {
                self.project_ui.project = project;
                self.project_ui.management = management;
                self.project_ui.go(page);
                self.start_project_read();
            } else if let Some((project, view)) = execution_location::load() {
                self.project_ui.project = Some(project);
                self.load_orchestration_view(view, None, false);
            }
        }
        if mode == MainMode::Project
            && self.project_ui.catalog.items.is_empty()
            && !matches!(self.project_ui.page, Page::Workflows | Page::Runtime)
        {
            self.project_ui.request(Query::Catalog { cursor: None });
            self.start_project_read();
        }
        self.rebuild_scene();
    }

    pub(super) fn start_project_read(&mut self) {
        let state = &mut self.project_ui;
        if state.loading.len() >= 2 {
            return;
        }
        let Some(query) = state.requested.take() else {
            return;
        };
        let ticket = Ticket {
            revision: state.ticket,
            query,
        };
        state.loading.push(ticket.clone());
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let result = ticket.query.read();
            let _ = proxy.send_event(UserEvent::ProjectUi(Reply::Read(ticket, result)));
        });
    }

    fn start_project_write(&mut self, payload: Mutation) {
        if self.project_ui.pending.is_none() {
            self.project_ui.pending_route = self.project_ui.route;
        }
        self.project_ui.pending = Some(payload.clone());
        self.project_ui.unknown = false;
        self.project_ui.reconciled = false;
        self.project_ui.notice = None;
        self.project_ui.confirmation = None;
        let proxy = self.proxy.clone();
        thread::spawn(move || {
            let result = rpc(payload.method, payload.params);
            let _ = proxy.send_event(UserEvent::ProjectUi(Reply::Write(result)));
        });
    }

    pub(super) fn project_reply(&mut self, reply: Reply) {
        let state = &mut self.project_ui;
        match reply {
            Reply::Read(ticket, result) => state.apply_read(ticket, result),
            Reply::Write(result) => {
                let Some(action) = state.pending.clone() else {
                    return;
                };
                match result {
                    Ok(value) => {
                        state.pending = None;
                        state.unknown = false;
                        state.error = false;
                        match action.method {
                            "project.register" => {
                                if state.page == Page::Register
                                    && state.route == state.pending_route
                                {
                                    state.project = string(&value, "id").map(str::to_owned);
                                    state.detail = value.clone();
                                    state.tasks = Listing::default();
                                    state.trees = Listing::default();
                                    state.tree_tasks.clear();
                                    state.selected_tree = None;
                                    state.task = Value::Null;
                                    state.task_open = false;
                                    state.go(Page::Overview);
                                }
                                if !state
                                    .catalog
                                    .items
                                    .iter()
                                    .any(|entry| entry["id"] == value["id"])
                                {
                                    state.catalog.cursor = None;
                                    state.catalog.previous.clear();
                                    state.request(Query::Catalog { cursor: None });
                                }
                            }
                            "task.create" | "task.update" => {
                                if state.page == Page::Tasks
                                    && state.route == state.pending_route
                                    && state.project.as_deref() == string(&value, "project_id")
                                    && (state.task.is_null() || state.task["id"] == value["id"])
                                {
                                    state.task = value;
                                }
                                state.query_page();
                            }
                            "task.cancel" => {
                                if state.task["id"] == value["task_id"] {
                                    state.task["state"] = value["state"].clone();
                                    state.task["revision"] = value["revision"].clone();
                                }
                                state.query_page();
                            }
                            "worktree.create" | "worktree.remove" => {
                                if let Some(id) = string(&value, "operation_id") {
                                    state.operation = Some(id.to_owned());
                                    state.request(Query::Operation(id.into()));
                                } else {
                                    state.query_page();
                                }
                            }
                            method if management::is_write(method) => {
                                management::apply_write(state, method, &value);
                            }
                            _ => {
                                if state.detail["id"] == value["id"] {
                                    state.detail = value.clone();
                                }
                                if let Some(item) = state
                                    .catalog
                                    .items
                                    .iter_mut()
                                    .find(|item| item["id"] == value["id"])
                                {
                                    *item = value;
                                }
                                state.query_page();
                            }
                        }
                    }
                    Err(error) => {
                        state.error = true;
                        let code = returned_rpc_error(&error);
                        state.unknown = code.is_none()
                            || matches!(code, Some(-32019 | -32021 | -32603))
                            || action.method.starts_with("worktree.") && code == Some(-32602);
                        state.notice = Some(error);
                        if !state.unknown {
                            state.pending = None;
                        }
                    }
                }
            }
        }
        self.start_project_read();
        if self.project_ui.mode == MainMode::Project {
            self.rebuild_scene();
        }
    }

    pub(super) fn open_project_page(&mut self) {
        self.set_main_mode(MainMode::Project);
        self.project_ui.go(Page::Overview);
        if self.project_ui.project.is_none() {
            self.project_ui.request(Query::Catalog { cursor: None });
        }
        self.start_project_read();
        self.rebuild_scene();
    }

    pub(super) fn open_project_registration(&mut self, from_workspace: bool) {
        self.set_main_mode(MainMode::Project);
        self.apply_project_action(Action::StartRegister);
        if from_workspace {
            self.apply_project_action(Action::FromWorkspace);
        }
    }

    pub(super) fn project_browser_destination(&mut self, view: &orchestration_browser::View) {
        self.set_main_mode(MainMode::Project);
        let state = &mut self.project_ui;
        let destination = if view.native_execution() {
            Page::Execution
        } else {
            Page::Compatibility
        };
        if state.page != destination || self.orchestration_view.as_ref() != Some(view) {
            if state.page == Page::Execution
                && state.restore_execution_scroll.is_none()
                && let Some(parent) = self.orchestration_view.clone()
            {
                if state.execution_stack.len() == 20 {
                    state.execution_stack.remove(0);
                }
                state
                    .execution_stack
                    .push((parent, state.legacy_scroll, state.action_scroll));
            }
            self.orchestration_rows = None;
            self.orchestration_view = Some(view.clone());
            state.go(destination);
            state.execution_actions = false;
            state.retry_nodes.clear();
        }
    }

    fn apply_project_action(&mut self, action: Action) {
        let state = &mut self.project_ui;
        let lang = self.language;
        let t = |en, zh| orchestration_browser::label(lang, en, zh);
        if !matches!(action, Action::Focus(_))
            && let Some(field) = state.focus.take()
        {
            state.editor_mut(field).clear_preedit();
        }
        if matches!(
            action,
            Action::Select(_) | Action::SelectSettings(_) | Action::Page(_) | Action::StartRegister
        ) {
            self.orchestration_generation = self.orchestration_generation.wrapping_add(1);
            self.orchestration_loading = false;
            self.orchestration_refresh_in_flight = false;
            self.orchestration_refresh = None;
            self.orchestration_view = None;
            self.orchestration_rows = None;
            state.execution_stack.clear();
            state.restore_execution_scroll = None;
            state.retry_nodes.clear();
        }
        match action {
            Action::Select(ref id) | Action::SelectSettings(ref id) => {
                let settings = matches!(action, Action::SelectSettings(_));
                if state.project.as_deref() != Some(id.as_str()) {
                    state.detail = state
                        .catalog
                        .items
                        .iter()
                        .find(|entry| entry["id"] == *id)
                        .cloned()
                        .unwrap_or_default();
                    state.project = Some(id.clone());
                    state.management = management::State::default();
                    state.tasks = Listing::default();
                    state.trees = Listing::default();
                    state.tree_tasks.clear();
                    state.selected_tree = None;
                    state.task = Value::Null;
                    state.task_open = false;
                    state.filter = 0;
                    state.task_search.clear();
                }
                if settings {
                    state.load_settings(&state.detail.clone());
                }
                state.go(if settings {
                    Page::Settings
                } else {
                    Page::Overview
                });
            }
            Action::Page(page) => {
                if page == Page::Settings {
                    state.load_settings(&state.detail.clone());
                }
                state.go(page);
            }
            Action::Sidebar => state.sidebar = !state.sidebar,
            Action::Catalog => {
                state.catalog.previous.clear();
                state.catalog.cursor = None;
                state.request(Query::Catalog { cursor: None });
            }
            Action::CatalogPrevious => {
                if let Some(cursor) = state.catalog.previous.pop() {
                    state.catalog.cursor = cursor.clone();
                    state.catalog.scroll = 0;
                    state.request(Query::Catalog { cursor });
                }
            }
            Action::CatalogMore => {
                let next = state.catalog.next.clone();
                state.catalog.previous.push(state.catalog.cursor.clone());
                state.catalog.cursor = next.clone();
                state.catalog.scroll = 0;
                state.request(Query::Catalog { cursor: next });
            }
            Action::Refresh => {
                if state.unknown
                    && let Some(pending) = &state.pending
                {
                    let read = match pending.method {
                        "project.register" => Query::Preview(value(&pending.params, "path").into()),
                        "task.update" => Query::Task(value(&pending.params, "task_id").into()),
                        "task.create" => Query::Tasks {
                            project: value(&pending.params, "project_id").into(),
                            cursor: None,
                            state: None,
                        },
                        "worktree.create" => Query::Trees {
                            project: value(&pending.params, "project_id").into(),
                            cursor: None,
                        },
                        "worktree.remove" => {
                            state
                                .project
                                .as_ref()
                                .map_or(Query::Catalog { cursor: None }, |id| Query::Trees {
                                    project: id.clone(),
                                    cursor: None,
                                })
                        }
                        method if management::is_write(method) => management::recheck(pending),
                        _ => Query::Project(value(&pending.params, "project_id").into()),
                    };
                    state.request(Query::Reconcile(Box::new(read)));
                } else if state.project.is_some() {
                    state.query_page();
                } else {
                    state.request(Query::Catalog {
                        cursor: state.catalog.cursor.clone(),
                    });
                }
            }
            Action::Previous | Action::Next => {
                let listing = match state.page {
                    Page::Tasks => &mut state.tasks,
                    Page::Trees => &mut state.trees,
                    _ => &mut state.catalog,
                };
                if matches!(action, Action::Next) {
                    listing.previous.push(listing.cursor.clone());
                    listing.cursor = listing.next.clone();
                } else if let Some(cursor) = listing.previous.pop() {
                    listing.cursor = cursor;
                }
                listing.scroll = 0;
                state.query_page();
            }
            Action::Filter => {
                state.filter = (state.filter + 1) % (STATES.len() + 1);
                state.tasks = Listing::default();
                state.query_page();
            }
            Action::StartRegister => {
                state.form = Form::default();
                state.go(Page::Register);
                state.focus = Some(Field::Path);
            }
            Action::FromWorkspace => {
                if let Some(workspace) = self.state.active_workspace() {
                    if let Some(path) = workspace.cwd.to_str() {
                        state.form.path = TextEditor::new(path.into());
                        if state.form.name.text().is_empty() {
                            state.form.name = TextEditor::new(workspace.name.clone());
                        }
                        state.changed(Field::Path);
                        state.request(Query::Preview(path.into()));
                    } else {
                        state.notice = Some(
                            t("Workspace path is not UTF-8", "工作区路径需要 UTF-8 编码").into(),
                        );
                        state.error = true;
                    }
                }
            }
            Action::Preview => {
                let path = state.form.path.text().trim().to_owned();
                if !std::path::Path::new(&path).is_absolute() {
                    state.notice = Some(
                        t(
                            "Enter an absolute checkout path",
                            "请输入检出目录的绝对路径",
                        )
                        .into(),
                    );
                    state.error = true;
                } else {
                    state.preview = None;
                    state.request(Query::Preview(path));
                }
            }
            Action::Browse(path) => {
                let path = path
                    .or_else(|| {
                        let typed = PathBuf::from(state.form.path.text().trim());
                        typed.is_absolute().then_some(typed)
                    })
                    .or_else(|| {
                        self.state
                            .active_workspace()
                            .map(|workspace| workspace.cwd.clone())
                    });
                if let Some(path) = path {
                    state.request(Query::Directories(path));
                }
            }
            Action::ChooseDirectory => {
                if let Some(picker) = state.directory_picker.take()
                    && let Some(path) = string(&picker, "directory")
                {
                    state.form.path = TextEditor::new(path.into());
                    state.changed(Field::Path);
                    state.request(Query::Preview(path.into()));
                }
            }
            Action::CloseBrowse => {
                state.directory_picker = None;
                state.invalidate_read();
            }
            Action::Register => {
                if state.pending.is_none()
                    && let Some((path, preview)) = &state.preview
                    && path == state.form.path.text().trim()
                    && preview["checkout_path"].is_string()
                    && !state.form.name.text().trim().is_empty()
                {
                    let mutation = make_write(
                        "project.register",
                        json!({
                            "path":preview["checkout_path"],"name":state.form.name.text().trim(),
                            "expected_base_oid":preview["base_oid"],"expected_repository_identity":preview["repository_identity"],
                        }),
                    );
                    self.start_project_write(mutation);
                }
            }
            Action::OpenCheckout => {
                let checkout = string(&state.detail, "checkout_path");
                let name = value(&state.detail, "name").to_owned();
                if let Some(path) =
                    checkout.and_then(|path| ordinary_checkout(std::path::Path::new(path)))
                {
                    self.set_main_mode(MainMode::Workspace);
                    self.create_workspace_at(name, path);
                } else {
                    state.notice = Some(
                        t(
                            "Checkout unavailable for an ordinary terminal",
                            "此目录不可作为普通终端检出目录打开",
                        )
                        .into(),
                    );
                    state.error = true;
                }
            }
            Action::Focus(field) => state.focus = Some(field),
            Action::NewDraft => {
                state.route = state.route.wrapping_add(1);
                state.task = Value::Null;
                state.task_open = true;
                state.form.title.clear();
                state.form.spec.clear();
                state.form.priority = TextEditor::new("3".into());
                state.focus = Some(Field::Title);
            }
            Action::SelectTask(id) => {
                state.route = state.route.wrapping_add(1);
                state.request(Query::Task(id));
            }
            Action::BackToTasks => state.task_open = false,
            Action::SaveDraft => {
                if state.pending.is_none()
                    && let Some(project) = &state.project
                {
                    let title = state.form.title.text().trim();
                    let spec = state.form.spec.text();
                    if let Some(priority) = state
                        .form
                        .priority
                        .text()
                        .parse::<u8>()
                        .ok()
                        .filter(|p| (1..=5).contains(p))
                        && !title.is_empty()
                        && !spec.trim().is_empty()
                    {
                        let mutation = if state.task.is_null() {
                            make_write(
                                "task.create",
                                json!({"project_id":project,"title":title,"spec":spec,"priority":priority}),
                            )
                        } else {
                            make_write(
                                "task.update",
                                json!({"task_id":state.task["id"],"expected_revision":state.task["revision"],
                                "title":title,"spec":spec,"priority":priority}),
                            )
                        };
                        self.start_project_write(mutation);
                    } else {
                        state.notice = Some(
                            t(
                                "Enter a title, instructions and priority 1–5",
                                "请填写标题、任务说明和 1–5 的优先级",
                            )
                            .into(),
                        );
                        state.error = true;
                    }
                }
            }
            Action::SaveSettings => {
                if state.pending.is_none()
                    && !state.form.name.text().trim().is_empty()
                    && !state.form.base.text().trim().is_empty()
                    && let Some(id) = &state.project
                {
                    let mut params = json!({"project_id":id,"expected_revision":state.detail["revision"],
                        "name":state.form.name.text().trim(),"base_ref":state.form.base.text().trim()});
                    if string(&state.detail, "checkout_path") != Some(state.form.path.text().trim())
                    {
                        if let Some((path, preview)) = &state.preview
                            && path == state.form.path.text().trim()
                        {
                            params["path"] = preview["checkout_path"].clone();
                            state.confirmation = Some((
                                make_write("project.update", params),
                                "Relink the checkout and verify repository identity?",
                                "重新关联检出目录并核验仓库身份？",
                            ));
                        } else {
                            state.notice = Some(
                                t(
                                    "Preview the replacement checkout first",
                                    "请先预览新检出目录",
                                )
                                .into(),
                            );
                            state.error = true;
                        }
                    } else {
                        self.start_project_write(make_write("project.update", params));
                    }
                }
            }
            Action::ChangeState(next) => {
                let archived = next == "archived";
                let params = json!({"project_id":state.project,"expected_revision":state.detail["revision"],"state":next});
                let (en, zh) = match next {
                    "archived" => ("Archive this project?", "归档此项目？"),
                    "paused" => ("Pause dispatch for this project?", "暂停此项目的派发？"),
                    _ => ("Resume dispatch for this project?", "恢复此项目的派发？"),
                };
                if state.pending.is_none() {
                    state.confirmation = Some((
                        make_write(
                            if archived {
                                "project.archive"
                            } else {
                                "project.update"
                            },
                            params,
                        ),
                        en,
                        zh,
                    ));
                }
            }
            Action::CheckOperation(id) => state.request(Query::Operation(id)),
            Action::SelectTree(id) => state.selected_tree = Some(id),
            Action::Copy(text) => {
                if let Some(clipboard) = &mut self.clipboard {
                    let _ = clipboard.set_text(text);
                }
            }
            Action::NewTree => {
                if state.pending.is_none() {
                    let mutation = make_write(
                        "worktree.create",
                        json!({"project_id":state.project,
                        "expected_revision":state.detail["revision"]}),
                    );
                    self.start_project_write(mutation);
                }
            }
            Action::RemoveTree(tree) => {
                if state.pending.is_none() {
                    state.confirmation = Some((
                        make_write(
                            "worktree.remove",
                            json!({"worktree_id":tree["id"],
                        "expected_revision":tree["revision"]}),
                        ),
                        "Remove this managed Worktree? Git safety checks still apply.",
                        "移除此受管工作树？仍将执行 Git 安全检查。",
                    ));
                }
            }
            Action::ReplayBrowserWrite => {
                if let Some(write) = &self.orchestration_write
                    && write.unknown
                    && write.checked
                {
                    self.load_orchestration_view(
                        write.view.clone(),
                        Some((write.method, write.params.clone())),
                        false,
                    );
                    return;
                }
            }
            Action::BrowserBack => {
                if let Some((previous, scroll, actions)) = state.execution_stack.pop() {
                    state.restore_execution_scroll = Some((scroll, actions));
                    self.load_orchestration_view(previous, None, false);
                    return;
                }
                state.go(Page::Tasks);
            }
            Action::BrowserActions => state.execution_actions = !state.execution_actions,
            Action::ToggleRetryNode(id) => {
                if state.retry_nodes.contains(&id) {
                    state.retry_nodes.retain(|selection| selection != &id);
                } else {
                    state.retry_nodes.push(id);
                }
            }
            Action::RetryNodes => {
                if let Some(Ok(projection)) = &self.orchestration_rows
                    && let orchestration_browser::Content::Execution(graph) = &projection.content
                {
                    let task = &graph["current_task"];
                    let selected = graph["nodes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|node| {
                            string(node, "id")
                                .is_some_and(|id| state.retry_nodes.iter().any(|value| value == id))
                        })
                        .filter_map(|node| string(node, "key").map(str::to_owned))
                        .collect::<Vec<_>>();
                    if !selected.is_empty() && task["execution_id"] == graph["id"] {
                        self.orchestration_action(orchestration_browser::Action::Prompt(
                            orchestration_browser::Prompt::WorkflowInputs {
                                task: value(task, "id").into(),
                                revision: task["revision"].as_i64().unwrap_or_default(),
                                workflow: value(graph, "workflow_revision_id").into(),
                                parent: string(graph, "id").map(str::to_owned),
                                selected: Some(selected),
                            },
                        ));
                        return;
                    }
                }
            }
            Action::Manage(input) => {
                self.apply_management(input);
            }
            Action::Compatibility(action) => {
                self.orchestration_action(action);
                return;
            }
            Action::Confirm(mutation, en, zh) => {
                if state.pending.is_none() {
                    state.confirmation = Some((mutation, en, zh));
                }
            }
            Action::Submit(mutation) => {
                if state.pending.is_none() {
                    self.start_project_write(mutation);
                }
            }
            Action::ClearConfirmation => state.confirmation = None,
            Action::RetryWrite => {
                if state.unknown
                    && state.reconciled
                    && let Some(mutation) = state.pending.clone()
                {
                    self.start_project_write(mutation);
                }
            }
        }
        self.start_project_read();
        self.rebuild_scene();
    }
}

struct Paint<'a> {
    state: &'a ProjectUi,
    blocks: &'a mut Vec<TextBlock>,
    rects: &'a mut Vec<RectBlock>,
    hits: Vec<(ui::Bounds, Action)>,
    active_editor: Option<ui::Bounds>,
    foreground: [u8; 4],
    muted: [u8; 4],
    base: [u8; 4],
    chrome: [u8; 4],
    panel: [u8; 4],
    line: [u8; 4],
    active: [u8; 4],
    selection: [u8; 4],
    warning: [u8; 4],
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> ui::Bounds {
    ui::Bounds {
        x,
        y,
        width: width.max(0.0),
        height: height.max(0.0),
    }
}

impl Paint<'_> {
    fn fill(&mut self, bounds: ui::Bounds, color: [u8; 4]) {
        self.rects.push(RectBlock {
            left: bounds.x,
            top: bounds.y,
            width: bounds.width,
            height: bounds.height,
            color,
        });
    }

    fn text(&mut self, area: ui::Bounds, text: impl Into<String>, size: f32, color: [u8; 4]) {
        if area.width > 0.0 && area.height > 0.0 {
            self.blocks.push(TextBlock {
                text: {
                    let text = text.into();
                    if area.height < (size + 6.0) * 1.9 {
                        ui::truncate(&text, (area.width / (size * 0.61)).max(1.0) as usize)
                    } else {
                        text
                    }
                },
                spans: Vec::new(),
                left: area.x,
                top: area.y,
                width: area.width,
                height: area.height,
                color,
                font_size: size,
                line_height: size + 6.0,
            });
        }
    }

    fn button(&mut self, bounds: ui::Bounds, label: &str, action: Action, selected: bool) {
        self.fill(bounds, if selected { self.selection } else { self.panel });
        if selected {
            self.fill(
                rect(bounds.x, bounds.y + bounds.height - 2.0, bounds.width, 2.0),
                self.active,
            );
        }
        self.text(
            rect(
                bounds.x + 8.0,
                bounds.y + 4.0,
                bounds.width - 16.0,
                bounds.height - 4.0,
            ),
            label,
            13.0,
            self.foreground,
        );
        self.hits.push((bounds, action));
    }

    fn field(&mut self, bounds: ui::Bounds, placeholder: &str, field: Field) {
        let focused = self.state.focus == Some(field);
        self.fill(bounds, if focused { self.active } else { self.line });
        self.fill(
            rect(
                bounds.x + 1.0,
                bounds.y + 1.0,
                bounds.width - 2.0,
                bounds.height - 2.0,
            ),
            self.base,
        );
        let editor = self.state.editor(field);
        let area = rect(
            bounds.x + 8.0,
            bounds.y + 5.0,
            bounds.width - 16.0,
            bounds.height - 7.0,
        );
        if editor.text().is_empty() && !focused {
            self.text(area, placeholder, 13.0, self.muted);
        } else if field.multiline() {
            let cursor_line = editor.text()[..editor.cursor_byte()].matches('\n').count();
            let first = if focused {
                cursor_line.saturating_sub(2)
            } else {
                0
            };
            let lines = editor.text().split('\n').skip(first);
            for (index, line) in lines
                .take((area.height / 19.0).max(1.0) as usize)
                .enumerate()
            {
                self.text(
                    rect(area.x, area.y + index as f32 * 19.0, area.width, 19.0),
                    line,
                    13.0,
                    self.foreground,
                );
            }
            if focused {
                let column = ui::display_width(
                    editor.text()[..editor.cursor_byte()]
                        .rsplit('\n')
                        .next()
                        .unwrap_or(""),
                );
                let caret = rect(
                    area.x + (column as f32 * 7.8).min((area.width - 2.0).max(0.0)),
                    area.y + (cursor_line - first) as f32 * 19.0,
                    2.0,
                    16.0,
                );
                self.fill(caret, self.active);
                self.text(
                    rect(
                        caret.x + 3.0,
                        caret.y,
                        area.x + area.width - caret.x - 3.0,
                        19.0,
                    ),
                    editor.preedit(),
                    13.0,
                    self.active,
                );
            }
        } else {
            let columns = (area.width / 7.8).max(1.0) as usize;
            let viewport = if focused {
                editor.viewport(columns)
            } else {
                TextViewport {
                    start_byte: 0,
                    end_byte: editor.text().len(),
                    start_column: 0,
                    columns,
                }
            };
            if focused {
                push_editor_highlights(
                    self.rects,
                    editor,
                    area.x,
                    bounds.y + 4.0,
                    bounds.height - 8.0,
                    EditorHighlightStyle {
                        character_width: 7.8,
                        colors: (self.selection, self.active),
                        viewport,
                    },
                );
            }
            self.blocks.push(TextBlock {
                text: String::new(),
                spans: editor_spans(
                    editor,
                    self.foreground,
                    self.foreground,
                    self.base,
                    viewport,
                ),
                left: area.x,
                top: area.y,
                width: area.width,
                height: area.height,
                color: self.foreground,
                font_size: 13.0,
                line_height: 19.0,
            });
        }
        if focused {
            self.active_editor = Some(bounds);
        }
        self.hits.push((bounds, Action::Focus(field)));
    }

    fn labeled_field(
        &mut self,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        label: &str,
        field: Field,
    ) {
        self.text(rect(x, y, width, 20.0), label, 13.0, self.muted);
        self.field(rect(x, y + 21.0, width, height), label, field);
    }

    fn columns(&mut self, area: ui::Bounds, columns: &[(&str, f32)], head: bool) {
        let mut x = area.x;
        for (label, fraction) in columns {
            let width = area.width * fraction;
            self.text(
                rect(x + 7.0, area.y + 4.0, width - 14.0, area.height - 4.0),
                *label,
                if head { 12.0 } else { 13.0 },
                if head { self.muted } else { self.foreground },
            );
            x += width;
        }
    }
}

fn state_text(lang: Language, state: &str) -> &str {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    match state {
        "enabled" => t("Enabled", "已启用"),
        "archived" => t("Archived", "已归档"),
        "paused" => t("Paused", "已暂停"),
        "ready" => t("Ready", "就绪"),
        "draft" => t("Draft", "草稿"),
        "queued" => t("Queued", "排队中"),
        "running" => t("Running", "运行中"),
        "awaiting_review" => t("Awaiting review", "待审查"),
        "blocked" => t("Blocked", "已阻塞"),
        "succeeded" => t("Succeeded", "成功"),
        "failed" => t("Failed", "失败"),
        "cancelled" => t("Cancelled", "已取消"),
        "needs_attention" => t("Needs attention", "需处理"),
        "creating" => t("Creating", "创建中"),
        "removing" => t("Removing", "移除中"),
        "removed" => t("Removed", "已移除"),
        other => other,
    }
}

impl WmctermApplication {
    pub(super) fn paint_projects(
        &mut self,
        blocks: &mut Vec<TextBlock>,
        rects: &mut Vec<RectBlock>,
    ) {
        let mut p = Paint {
            state: &self.project_ui,
            blocks,
            rects,
            hits: Vec::new(),
            active_editor: None,
            foreground: theme_rgba(self.config.theme.foreground),
            muted: theme_rgba(self.config.theme.muted_foreground),
            base: theme_rgba(self.config.theme.background),
            chrome: theme_rgba(self.config.theme.sidebar_background),
            panel: theme_rgba(self.config.theme.panel_background),
            line: theme_rgba(self.config.theme.border),
            active: theme_rgba(self.config.theme.active_border),
            selection: theme_rgba(self.config.theme.selection_background),
            warning: theme_rgba(self.config.theme.warning),
        };
        let w = self.window_size.width as f32;
        let h = self.window_size.height as f32;
        let lang = self.language;
        let t = |en, zh| orchestration_browser::label(lang, en, zh);
        let sidebar = self.project_sidebar_width();
        p.fill(rect(0.0, 40.0, w, h - 40.0), p.base);
        if sidebar > 0.0 {
            p.fill(rect(0.0, 40.0, sidebar, h - 40.0), p.chrome);
            p.fill(rect(sidebar - 1.0, 40.0, 1.0, h - 40.0), p.line);
            p.field(
                rect(8.0, 51.0, sidebar - 51.0, 28.0),
                t("Search this page", "搜索本页项目"),
                Field::ProjectSearch,
            );
            p.button(
                rect(sidebar - 37.0, 51.0, 29.0, 28.0),
                "+",
                Action::StartRegister,
                false,
            );
            let query = p.state.project_search.text().trim().to_lowercase();
            let entries: Vec<_> = p
                .state
                .catalog
                .items
                .iter()
                .filter(|entry| {
                    query.is_empty()
                        || ["name", "checkout_label", "base_ref"]
                            .iter()
                            .any(|key| value(entry, key).to_lowercase().contains(&query))
                })
                .collect();
            let capacity = ((h - 178.0) / 47.0).max(1.0) as usize;
            let visible = ui::scrolled_range(entries.len(), p.state.catalog.scroll, capacity);
            for (index, project) in entries[visible].iter().enumerate() {
                let row = rect(6.0, 87.0 + index as f32 * 47.0, sidebar - 12.0, 44.0);
                let id = value(project, "id");
                if p.state.project.as_deref() == Some(id) {
                    p.fill(row, p.selection);
                    p.fill(rect(6.0, row.y, 3.0, row.height), p.active);
                }
                p.text(
                    rect(15.0, row.y + 2.0, row.width - 18.0, 20.0),
                    value(project, "name"),
                    15.0,
                    p.foreground,
                );
                let base = p
                    .state
                    .branch_by_project
                    .get(id)
                    .map(String::as_str)
                    .unwrap_or_else(|| value(project, "base_ref"));
                p.text(
                    rect(15.0, row.y + 23.0, row.width - 18.0, 19.0),
                    format!("{base}  ·  {}", state_text(lang, value(project, "state"))),
                    12.0,
                    p.muted,
                );
                p.hits.push((row, Action::Select(id.into())));
            }
            if entries.is_empty() {
                let state = if !p.state.loading.is_empty() {
                    t("Loading projects…", "正在加载项目…")
                } else if p.state.error {
                    t("Projects unavailable", "项目暂不可用")
                } else {
                    t("No matching projects", "没有匹配的项目")
                };
                p.text(rect(13.0, 94.0, sidebar - 26.0, 30.0), state, 13.0, p.muted);
            }
            if p.state.catalog.previous.is_empty() {
                p.button(
                    rect(8.0, h - 76.0, (sidebar - 21.0) / 2.0, 27.0),
                    t("Refresh", "刷新"),
                    Action::Catalog,
                    false,
                );
            } else {
                p.button(
                    rect(8.0, h - 76.0, (sidebar - 21.0) / 2.0, 27.0),
                    t("Previous", "上一页"),
                    Action::CatalogPrevious,
                    false,
                );
            }
            if p.state.catalog.next.is_some() {
                p.button(
                    rect(sidebar / 2.0 + 3.0, h - 76.0, (sidebar - 21.0) / 2.0, 27.0),
                    t("Next page", "下一页"),
                    Action::CatalogMore,
                    false,
                );
            }
            let half = (sidebar - 21.0) / 2.0;
            p.button(
                rect(8.0, h - 40.0, half, 29.0),
                t("Service", "后台服务"),
                Action::Page(Page::Runtime),
                false,
            );
            p.button(
                rect(sidebar / 2.0 + 3.0, h - 40.0, half, 29.0),
                t("Scheduler", "调度器"),
                Action::Page(Page::Runtime),
                false,
            );
        }
        let x = sidebar + 18.0;
        let width = (w - x - 18.0).max(1.0);
        let name = value(&p.state.detail, "name");
        if sidebar == 0.0 {
            p.button(
                rect(x, 52.0, 99.0, 29.0),
                t("Projects", "项目列表"),
                Action::Sidebar,
                false,
            );
        }
        let title_x = x + if sidebar == 0.0 { 111.0 } else { 0.0 };
        let title = if p.state.page == Page::Register {
            t("Register project", "注册项目")
        } else if p.state.page == Page::Runtime {
            t("Runtime Control", "运行控制")
        } else if name != "—" {
            name
        } else {
            t("Projects", "项目")
        };
        p.text(
            rect(title_x, 48.0, w - title_x - 18.0, 30.0),
            title,
            22.0,
            p.foreground,
        );
        if name != "—" && !matches!(p.state.page, Page::Register | Page::Runtime) {
            p.text(
                rect(title_x, 79.0, w - title_x - 18.0, 20.0),
                format!(
                    "{}  ·  {}",
                    string(&p.state.detail, "checkout_branch")
                        .unwrap_or_else(|| value(&p.state.detail, "base_ref")),
                    state_text(lang, value(&p.state.detail, "state"))
                ),
                13.0,
                p.muted,
            );
        }
        let mut top = 110.0;
        if p.state.project.is_some() && p.state.page != Page::Register {
            let tabs = [
                (Page::Overview, t("Overview", "概览")),
                (Page::Tasks, t("Tasks", "任务")),
                (Page::Trees, t("Worktrees", "工作树")),
                (Page::Workflows, t("Workflows", "工作流")),
                (
                    Page::Reviews,
                    if width < 690.0 {
                        t("Review", "审查")
                    } else {
                        t("Code review", "代码审查")
                    },
                ),
                (Page::Settings, t("Settings", "项目设置")),
            ];
            let tab_width = (width / tabs.len() as f32).clamp(50.0, 115.0);
            for (idx, (page, label)) in tabs.into_iter().enumerate() {
                p.button(
                    rect(x + idx as f32 * tab_width, 104.0, tab_width - 3.0, 29.0),
                    label,
                    Action::Page(page),
                    p.state.page == page,
                );
            }
            top = 149.0;
        }
        let active_read = p
            .state
            .loading
            .iter()
            .any(|ticket| ticket.revision == p.state.ticket);
        let status = if active_read {
            Some(t("Loading…", "正在加载…"))
        } else if p.state.pending.is_some() && !p.state.unknown {
            Some(t("Saving…", "正在提交…"))
        } else {
            p.state.notice.as_deref()
        };
        if let Some(status) = status {
            p.text(
                rect(x, top, width, 22.0),
                status,
                13.0,
                if p.state.error { p.warning } else { p.muted },
            );
            top += 25.0;
            if p.state.error {
                p.button(
                    rect(x, top, 93.0, 27.0),
                    t("Refresh", "刷新"),
                    Action::Refresh,
                    false,
                );
                if p.state.unknown && p.state.reconciled {
                    p.button(
                        rect(x + 103.0, top, 186.0, 27.0),
                        t("Retry the same request", "按原幂等键重试"),
                        Action::RetryWrite,
                        false,
                    );
                }
                if status.to_lowercase().contains("connection refused") && name != "—" {
                    p.text(
                        rect(x + 103.0, top + 5.0, width - 103.0, 24.0),
                        t(
                            "Daemon offline · Showing cached data",
                            "服务离线 · 显示最近加载的数据",
                        ),
                        13.0,
                        p.muted,
                    );
                }
                top += 35.0;
            }
        }
        match p.state.page {
            Page::Register => {
                if let Some(picker) = &p.state.directory_picker {
                    paint_directory_picker(&mut p, lang, picker, rect(x, top, width, h - top));
                } else {
                    paint_register(&mut p, lang, x, top, width);
                }
            }
            Page::Overview | Page::Settings if p.state.project.is_none() => {
                p.text(
                    rect(x, top, width, 24.0),
                    t(
                        "Select or register a Git checkout to get started.",
                        "选择项目，或注册本机的 Git 检出目录。",
                    ),
                    14.0,
                    p.muted,
                );
                p.button(
                    rect(x, top + 38.0, 150.0, 30.0),
                    t("Register project", "注册项目"),
                    Action::StartRegister,
                    false,
                );
            }
            Page::Overview => {
                for (index, (label, key)) in [
                    (t("Checkout", "检出目录"), "checkout_label"),
                    (t("Base ref", "基准引用"), "base_ref"),
                    (t("Project ID", "项目 ID"), "id"),
                ]
                .into_iter()
                .enumerate()
                {
                    let y = top + index as f32 * 47.0;
                    p.text(rect(x, y, width, 19.0), label, 12.0, p.muted);
                    p.text(
                        rect(x, y + 20.0, width, 23.0),
                        value(&p.state.detail, key),
                        14.0,
                        p.foreground,
                    );
                }
                p.button(
                    rect(x, top + 151.0, 160.0, 29.0),
                    t("Open terminal", "打开项目终端"),
                    Action::OpenCheckout,
                    false,
                );
            }
            Page::Settings => paint_settings(&mut p, lang, x, top, width),
            Page::Tasks | Page::Reviews => paint_tasks(&mut p, lang, rect(x, top, width, h - top)),
            Page::Trees => paint_trees(&mut p, lang, rect(x, top, width, h - top)),
            Page::Workflows => management::paint(&mut p, lang, rect(x, top, width, h - top)),
            Page::Runtime => management::runtime(&mut p, lang, rect(x, top, width, h - top)),
            Page::Execution => {
                execution::paint(
                    &mut p,
                    lang,
                    rect(x, top, width, h - top),
                    self.orchestration_view.as_ref(),
                    self.orchestration_rows.as_ref(),
                    self.orchestration_loading && !self.orchestration_refresh_in_flight,
                );
                if let Some(write) = &self.orchestration_write
                    && write.unknown
                {
                    let y = h - 35.0;
                    p.fill(rect(x, y, width, 33.0), p.chrome);
                    p.text(
                        rect(x + 8.0, y + 5.0, width - 214.0, 26.0),
                        t(
                            "Write result unknown · refresh the original page",
                            "提交结果未知 · 请刷新原页面",
                        ),
                        13.0,
                        p.warning,
                    );
                    if write.checked {
                        p.button(
                            rect(x + width - 195.0, y + 1.0, 188.0, 29.0),
                            t("Retry the same request", "按原请求重试"),
                            Action::ReplayBrowserWrite,
                            false,
                        );
                    } else {
                        p.button(
                            rect(x + width - 195.0, y + 1.0, 188.0, 29.0),
                            t("Recheck original page", "核对原页面"),
                            Action::Compatibility(orchestration_browser::Action::Show(
                                write.view.clone(),
                            )),
                            false,
                        );
                    }
                }
            }
            Page::Compatibility => {
                if let Some(view) = &self.orchestration_view {
                    p.text(
                        rect(x, top, width, 27.0),
                        view.title(lang),
                        18.0,
                        p.foreground,
                    );
                }
                top += 34.0;
                if self.orchestration_loading && !self.orchestration_refresh_in_flight {
                    p.text(
                        rect(x, top, width, 28.0),
                        t("Loading…", "正在加载…"),
                        14.0,
                        p.muted,
                    );
                } else if let Some(result) = &self.orchestration_rows {
                    match result {
                        Ok(projection) => {
                            let rows = &projection.rows;
                            let capacity = ((h - top - 10.0) / ROW).max(1.0) as usize;
                            let visible =
                                ui::scrolled_range(rows.len(), p.state.legacy_scroll, capacity);
                            for (index, row) in rows[visible].iter().enumerate() {
                                let bounds = rect(x, top + index as f32 * ROW, width, ROW - 2.0);
                                if matches!(row.action, orchestration_browser::Action::None) {
                                    p.text(
                                        rect(
                                            x + 8.0,
                                            bounds.y + 4.0,
                                            width - 16.0,
                                            bounds.height - 4.0,
                                        ),
                                        &row.title,
                                        13.0,
                                        p.muted,
                                    );
                                } else {
                                    p.button(
                                        bounds,
                                        &row.title,
                                        Action::Compatibility(row.action.clone()),
                                        false,
                                    );
                                }
                            }
                        }
                        Err(error) => p.text(rect(x, top, width, 27.0), error, 13.0, p.warning),
                    }
                }
            }
        }
        if let Some((id, px, py)) = &p.state.context_project {
            let bounds = rect(px.min(w - 181.0), py.min(h - 63.0), 176.0, 62.0);
            p.fill(bounds, p.line);
            p.hits.clear();
            p.button(
                rect(bounds.x + 1.0, bounds.y + 1.0, bounds.width - 2.0, 29.0),
                t("Open overview", "打开概览"),
                Action::Select(id.clone()),
                false,
            );
            p.button(
                rect(bounds.x + 1.0, bounds.y + 31.0, bounds.width - 2.0, 29.0),
                t("Project settings", "项目设置"),
                Action::SelectSettings(id.clone()),
                false,
            );
        }
        if let Some((mutation, en, zh)) = &p.state.confirmation {
            let area = rect((w - 420.0) / 2.0, (h - 137.0) / 2.0, 420.0, 137.0);
            // The renderer draws text after rectangles. Remove covered scene text
            // before adding the dialog so its buttons never share underlying glyphs.
            p.blocks.retain(|block| {
                block.left + block.width <= area.x
                    || block.left >= area.x + area.width
                    || block.top + block.height <= area.y
                    || block.top >= area.y + area.height
            });
            p.fill(area, p.line);
            p.fill(
                rect(
                    area.x + 1.0,
                    area.y + 1.0,
                    area.width - 2.0,
                    area.height - 2.0,
                ),
                p.chrome,
            );
            p.text(
                rect(area.x + 14.0, area.y + 15.0, area.width - 28.0, 49.0),
                t(en, zh),
                15.0,
                p.foreground,
            );
            p.hits.clear();
            p.button(
                rect(area.x + 185.0, area.y + 91.0, 100.0, 29.0),
                t("Cancel", "取消"),
                Action::ClearConfirmation,
                false,
            );
            p.button(
                rect(area.x + 299.0, area.y + 91.0, 106.0, 29.0),
                t("Confirm", "确认"),
                Action::Submit(mutation.clone()),
                true,
            );
        }
        let Paint {
            hits,
            active_editor,
            ..
        } = p;
        self.project_ui.hits = hits;
        self.project_ui.editor_bounds = active_editor;
    }

    pub(super) fn project_sidebar_width(&self) -> f32 {
        if self.project_ui.sidebar {
            self.project_ui
                .sidebar_width
                .min(self.window_size.width as f32 * 0.34)
        } else {
            0.0
        }
    }

    pub(super) fn project_modal(&self) -> bool {
        self.project_ui.confirmation.is_some()
    }

    pub(super) fn project_click(&mut self, x: f32, y: f32) {
        let had_context = self.project_ui.context_project.take().is_some();
        if had_context {
            self.rebuild_scene();
        }
        if let Some(action) = self
            .project_ui
            .hits
            .iter()
            .rev()
            .find(|(bounds, _)| bounds.contains(x, y))
            .map(|(_, action)| action.clone())
        {
            self.apply_project_action(action);
        } else if !self.project_modal()
            && self.project_sidebar_width() > 0.0
            && (x - self.project_sidebar_width()).abs() <= 4.0
        {
            self.project_ui.resizing = true;
        } else {
            self.project_ui.focus = None;
            self.rebuild_scene();
        }
    }

    pub(super) fn project_context_at_cursor(&mut self) {
        if self.project_modal() || self.palette_visible || self.prompt.is_some() {
            return;
        }
        let (x, y) = self.cursor_position;
        self.project_ui.context_project =
            self.project_ui
                .hits
                .iter()
                .find_map(|(bounds, action)| match action {
                    Action::Select(id) if bounds.contains(x, y) => Some((id.clone(), x, y)),
                    _ => None,
                });
        self.rebuild_scene();
    }

    pub(super) fn project_cursor(&self, x: f32, y: f32) -> CursorIcon {
        if self.project_ui.resizing
            || (self.project_sidebar_width() > 0.0
                && (x - self.project_sidebar_width()).abs() <= 4.0
                && y >= 40.0)
        {
            CursorIcon::ColResize
        } else {
            match self
                .project_ui
                .hits
                .iter()
                .rev()
                .find(|(bounds, _)| bounds.contains(x, y))
            {
                Some((_, Action::Focus(_))) => CursorIcon::Text,
                Some(_) => CursorIcon::Pointer,
                None => CursorIcon::Default,
            }
        }
    }

    pub(super) fn project_scroll(&mut self, delta: isize) {
        if self.project_modal() {
            return;
        }
        let sidebar = self.project_sidebar_width();
        let p = &mut self.project_ui;
        let (position, max) = if self.cursor_position.0 < sidebar {
            (
                &mut p.catalog.scroll,
                p.catalog.items.len().saturating_sub(1),
            )
        } else {
            match p.page {
                Page::Execution
                    if p.execution_actions
                        || (self.window_size.width as f32 - sidebar >= 850.0
                            && self.cursor_position.0 >= self.window_size.width as f32 - 250.0) =>
                {
                    (&mut p.action_scroll, 250)
                }
                Page::Execution => (&mut p.legacy_scroll, 260),
                Page::Compatibility => (
                    &mut p.legacy_scroll,
                    self.orchestration_rows
                        .as_ref()
                        .and_then(|result| result.as_ref().ok())
                        .map_or(0, |projection| projection.rows.len().saturating_sub(1)),
                ),
                Page::Tasks | Page::Reviews => {
                    (&mut p.tasks.scroll, p.tasks.items.len().saturating_sub(1))
                }
                Page::Trees => (&mut p.trees.scroll, p.trees.items.len().saturating_sub(1)),
                Page::Workflows | Page::Runtime => (&mut p.management.scroll, 128),
                Page::Register if p.directory_picker.is_some() => (&mut p.scroll, 27),
                _ => (&mut p.scroll, 5),
            }
        };
        *position = position.saturating_add_signed(delta).min(max);
        self.rebuild_scene();
    }

    pub(super) fn project_key(&mut self, event: &KeyEvent) {
        use winit::keyboard::NamedKey;
        let state = &mut self.project_ui;
        if state.context_project.is_some() {
            if event.logical_key == Key::Named(NamedKey::Escape) {
                state.context_project = None;
                self.rebuild_scene();
            }
            return;
        }
        if state.page == Page::Execution && event.logical_key == Key::Named(NamedKey::Escape) {
            self.apply_project_action(Action::BrowserBack);
            return;
        }
        if state.confirmation.is_some() {
            if event.logical_key == Key::Named(NamedKey::Escape) {
                self.apply_project_action(Action::ClearConfirmation);
            }
            return;
        }
        if event.logical_key == Key::Named(NamedKey::Tab)
            && !self.modifiers.control_key()
            && !self.modifiers.alt_key()
        {
            let fields: &[Field] = match state.page {
                Page::Register if state.directory_picker.is_none() => &[Field::Path, Field::Name],
                Page::Settings => &[Field::Name, Field::Base, Field::Path],
                Page::Workflows if state.management.has_editor() => &[Field::Definition],
                Page::Runtime => &[Field::CodexExecutable, Field::CodexPort],
                Page::Tasks
                    if state.task_open
                        && (state.task.is_null() || state.task["state"] == "draft") =>
                {
                    &[Field::Title, Field::Priority, Field::Spec]
                }
                Page::Tasks | Page::Reviews => &[Field::ProjectSearch, Field::TaskSearch],
                _ if state.sidebar => &[Field::ProjectSearch],
                _ => &[],
            };
            if !fields.is_empty() {
                let current = state
                    .focus
                    .and_then(|field| fields.iter().position(|item| *item == field));
                let next = match (current, self.modifiers.shift_key()) {
                    (Some(index), true) => (index + fields.len() - 1) % fields.len(),
                    (Some(index), false) => (index + 1) % fields.len(),
                    (None, true) => fields.len() - 1,
                    (None, false) => 0,
                };
                if let Some(field) = state.focus {
                    state.editor_mut(field).clear_preedit();
                }
                state.focus = Some(fields[next]);
                self.rebuild_scene();
            }
            return;
        }
        if let Some(field) = state.focus {
            let source_before = matches!(
                field,
                Field::Definition | Field::CodexExecutable | Field::CodexPort
            )
            .then(|| state.editor(field).text().to_owned());
            if event.logical_key == Key::Named(NamedKey::Escape) {
                state.editor_mut(field).clear_preedit();
                state.focus = None;
            } else if let Some(shortcut) = text_edit_shortcut(event, self.modifiers) {
                if let Some(text) = apply_text_edit_shortcut(state.editor_mut(field), shortcut)
                    && let Some(clipboard) = &mut self.clipboard
                {
                    let _ = clipboard.set_text(text);
                }
                if source_before.as_deref() != Some(state.editor(field).text()) {
                    state.changed(field);
                }
            } else if matches!(&event.logical_key,Key::Character(key) if key.eq_ignore_ascii_case("v"))
                && (self.modifiers.control_key() || self.modifiers.super_key())
            {
                if let Some(text) = self
                    .clipboard
                    .as_mut()
                    .and_then(|clip| clip.get_text().ok())
                {
                    self.project_insert(&text);
                }
                return;
            } else {
                let editor = state.editor_mut(field);
                let shift = self.modifiers.shift_key();
                match &event.logical_key {
                    Key::Named(NamedKey::Backspace) => editor.backspace(),
                    Key::Named(NamedKey::Delete) => editor.delete(),
                    Key::Named(NamedKey::ArrowLeft) => editor.move_left_with_selection(shift),
                    Key::Named(NamedKey::ArrowRight) => editor.move_right_with_selection(shift),
                    Key::Named(NamedKey::ArrowUp) if field == Field::Definition => {
                        editor.move_definition_line(false, shift)
                    }
                    Key::Named(NamedKey::ArrowDown) if field == Field::Definition => {
                        editor.move_definition_line(true, shift)
                    }
                    Key::Named(NamedKey::Home) => editor.move_home_with_selection(shift),
                    Key::Named(NamedKey::End) => editor.move_end_with_selection(shift),
                    Key::Named(NamedKey::Enter) if field.multiline() => {
                        editor.insert_multiline("\n")
                    }
                    Key::Named(NamedKey::Space)
                        if !editor.has_preedit()
                            && !self.modifiers.control_key()
                            && !self.modifiers.super_key() =>
                    {
                        editor.insert(" ")
                    }
                    Key::Character(text)
                        if !self.modifiers.control_key()
                            && !self.modifiers.super_key()
                            && !editor.has_preedit() =>
                    {
                        editor.insert(text)
                    }
                    _ => return,
                }
                if !matches!(
                    event.logical_key,
                    Key::Named(
                        NamedKey::ArrowLeft | NamedKey::ArrowRight | NamedKey::Home | NamedKey::End
                    )
                ) && source_before.as_deref() != Some(state.editor(field).text())
                {
                    state.changed(field);
                }
            }
        } else if event.logical_key == Key::Named(NamedKey::Escape)
            && state.directory_picker.is_some()
        {
            self.apply_project_action(Action::CloseBrowse);
            return;
        } else if event.logical_key == Key::Named(NamedKey::Escape)
            && state.task_open
            && state.page == Page::Tasks
        {
            state.task_open = false;
        }
        self.rebuild_scene();
    }

    pub(super) fn project_insert(&mut self, text: &str) {
        if let Some(field) = self.project_ui.focus {
            let editor = self.project_ui.editor_mut(field);
            if field.multiline() {
                editor.insert_multiline(text);
            } else {
                editor.insert(text);
            }
            self.project_ui.changed(field);
            self.rebuild_scene();
        }
    }

    pub(super) fn project_preedit(&mut self, text: &str) {
        if let Some(field) = self.project_ui.focus {
            self.project_ui.editor_mut(field).set_preedit(text);
            self.rebuild_scene();
        }
    }

    pub(super) fn project_ime_bounds(&self) -> Option<ui::Bounds> {
        self.project_ui.editor_bounds
    }
}

fn paint_register(p: &mut Paint<'_>, lang: Language, x: f32, top: f32, width: f32) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    p.labeled_field(
        x,
        top,
        width - 105.0,
        29.0,
        t("Local checkout directory", "本机 Git 检出目录"),
        Field::Path,
    );
    p.button(
        rect(x + width - 97.0, top + 21.0, 97.0, 29.0),
        t("Browse", "选择目录"),
        Action::Browse(None),
        false,
    );
    p.button(
        rect(x, top + 58.0, 185.0, 28.0),
        t("Use workspace", "使用工作区目录"),
        Action::FromWorkspace,
        false,
    );
    p.button(
        rect(x + 195.0, top + 58.0, 104.0, 28.0),
        t("Preview Git", "预览 Git"),
        Action::Preview,
        false,
    );
    p.labeled_field(
        x,
        top + 100.0,
        width,
        29.0,
        t("Project name", "项目名称"),
        Field::Name,
    );
    if let Some((_, preview)) = &p.state.preview {
        for (idx, (label, key)) in [
            (t("Git root", "Git 根目录"), "checkout_path"),
            (t("Branch", "分支"), "branch"),
            ("HEAD", "base_oid"),
        ]
        .into_iter()
        .enumerate()
        {
            p.text(
                rect(x, top + 162.0 + idx as f32 * 21.0, width, 19.0),
                format!("{label}   {}", value(preview, key)),
                13.0,
                p.muted,
            );
        }
        if let Some(id) = string(preview, "existing_project_id") {
            p.button(
                rect(x, top + 231.0, 175.0, 29.0),
                t("Open existing project", "打开既有项目"),
                Action::Select(id.into()),
                true,
            );
        } else {
            p.button(
                rect(x, top + 231.0, 140.0, 29.0),
                t("Register", "确认注册"),
                Action::Register,
                true,
            );
        }
    }
}

fn paint_directory_picker(p: &mut Paint<'_>, lang: Language, data: &Value, area: ui::Bounds) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let path = std::path::Path::new(value(data, "directory"));
    p.text(
        rect(area.x, area.y, area.width, 22.0),
        path.to_string_lossy(),
        14.0,
        p.foreground,
    );
    p.button(
        rect(area.x, area.y + 28.0, 80.0, 27.0),
        t("Cancel", "返回"),
        Action::CloseBrowse,
        false,
    );
    if let Some(parent) = path.parent() {
        p.button(
            rect(area.x + 90.0, area.y + 28.0, 75.0, 27.0),
            t("Up", "上一级"),
            Action::Browse(Some(parent.into())),
            false,
        );
    }
    p.button(
        rect(area.x + 175.0, area.y + 28.0, 166.0, 27.0),
        t("Use this directory", "使用此目录"),
        Action::ChooseDirectory,
        true,
    );
    if let Some(entries) = data["entries"].as_array() {
        let capacity = ((area.height - 73.0) / ROW).max(0.0) as usize;
        let visible = ui::scrolled_range(entries.len(), p.state.scroll, capacity);
        for (index, entry) in entries[visible]
            .iter()
            .filter_map(Value::as_str)
            .enumerate()
        {
            let dir = PathBuf::from(entry);
            let label = dir
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            p.button(
                rect(
                    area.x,
                    area.y + 65.0 + index as f32 * ROW,
                    area.width,
                    ROW - 2.0,
                ),
                &label,
                Action::Browse(Some(dir)),
                false,
            );
        }
    }
}

fn paint_settings(p: &mut Paint<'_>, lang: Language, x: f32, top: f32, width: f32) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let first = (width - 12.0) * 0.65;
    p.labeled_field(
        x,
        top,
        first,
        29.0,
        t("Project name", "项目名称"),
        Field::Name,
    );
    p.labeled_field(
        x + first + 12.0,
        top,
        width - first - 12.0,
        29.0,
        t("Base ref", "基准引用"),
        Field::Base,
    );
    p.labeled_field(
        x,
        top + 62.0,
        width,
        29.0,
        t("Checkout directory", "检出目录"),
        Field::Path,
    );
    p.button(
        rect(x, top + 123.0, 120.0, 29.0),
        t("Preview path", "预览目录"),
        Action::Preview,
        false,
    );
    p.button(
        rect(x + 128.0, top + 123.0, 103.0, 29.0),
        t("Save settings", "保存设置"),
        Action::SaveSettings,
        true,
    );
    if p.state.detail["state"] != "archived" {
        let paused = p.state.detail["state"] == "paused";
        p.button(
            rect(x, top + 164.0, 122.0, 29.0),
            if paused {
                t("Resume project", "恢复项目")
            } else {
                t("Pause project", "暂停项目")
            },
            Action::ChangeState(if paused { "enabled" } else { "paused" }),
            false,
        );
        p.button(
            rect(x + 131.0, top + 164.0, 122.0, 29.0),
            t("Archive", "归档项目"),
            Action::ChangeState("archived"),
            false,
        );
    }
    if let Some((_, preview)) = &p.state.preview {
        p.text(
            rect(x, top + 202.0, width, 24.0),
            format!(
                "{} · {} · {}",
                value(preview, "checkout_path"),
                value(preview, "branch"),
                value(preview, "base_oid")
            ),
            13.0,
            p.muted,
        );
    }
}

fn pagination(p: &mut Paint<'_>, lang: Language, area: ui::Bounds, list: &Listing) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    if !list.previous.is_empty() {
        p.button(
            rect(area.x, area.y + area.height - 29.0, 93.0, 27.0),
            t("Previous", "上一页"),
            Action::Previous,
            false,
        );
    }
    if list.next.is_some() {
        p.button(
            rect(area.x + 101.0, area.y + area.height - 29.0, 93.0, 27.0),
            t("Next page", "下一页"),
            Action::Next,
            false,
        );
    }
}

fn paint_tasks(p: &mut Paint<'_>, lang: Language, area: ui::Bounds) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let split = p.state.task_open && area.width >= 800.0;
    let w = if split {
        (area.width - 22.0) * 0.55
    } else {
        area.width
    };
    let listing = rect(area.x, area.y, w, area.height);
    if p.state.task_open {
        let detail = if split {
            rect(
                area.x + w + 22.0,
                area.y,
                area.width - w - 22.0,
                area.height,
            )
        } else {
            area
        };
        paint_task_detail(p, lang, detail);
        if !split {
            return;
        }
    }
    let query = p.state.task_search.text().trim().to_lowercase();
    let selected_filter = STATES
        .get(p.state.filter.wrapping_sub(1))
        .map_or(t("All statuses", "全部状态"), |state| {
            state_text(lang, state)
        });
    p.button(
        rect(listing.x, listing.y, 123.0, 28.0),
        selected_filter,
        Action::Filter,
        false,
    );
    p.field(
        rect(listing.x + 131.0, listing.y, w - 248.0, 28.0),
        t("Search this page", "搜索本页"),
        Field::TaskSearch,
    );
    if p.state.page == Page::Tasks {
        p.button(
            rect(listing.x + w - 109.0, listing.y, 109.0, 28.0),
            t("New task", "新建任务"),
            Action::NewDraft,
            false,
        );
    }
    let y = listing.y + 43.0;
    p.fill(rect(listing.x, y, w, 27.0), p.chrome);
    p.columns(
        rect(listing.x, y, w, 27.0),
        &[
            (t("Name", "名称"), 0.34),
            (t("Status", "状态"), 0.20),
            (t("P", "优先"), 0.11),
            (t("Worktree", "工作树"), 0.17),
            (t("Execution", "执行批次"), 0.18),
        ],
        true,
    );
    let entries: Vec<_> = p
        .state
        .tasks
        .items
        .iter()
        .filter(|entry| query.is_empty() || value(entry, "title").to_lowercase().contains(&query))
        .collect();
    if entries.is_empty() && p.state.loading.is_empty() {
        p.text(
            rect(listing.x + 7.0, y + 32.0, w - 14.0, 22.0),
            t("No matching tasks", "没有匹配的任务"),
            13.0,
            p.muted,
        );
    }
    let capacity = ((listing.height - 104.0) / ROW).max(0.0) as usize;
    let visible = ui::scrolled_range(entries.len(), p.state.tasks.scroll, capacity);
    for (index, entry) in entries[visible].iter().enumerate() {
        let row = rect(listing.x, y + 27.0 + index as f32 * ROW, w, ROW);
        if entry["id"] == p.state.task["id"] {
            p.fill(row, p.selection);
        } else {
            p.fill(rect(row.x, row.y + ROW - 1.0, row.width, 1.0), p.line);
        }
        let priority = format!("P{}", entry["priority"].as_i64().unwrap_or(3));
        let execution = entry["execution_no"]
            .as_i64()
            .map_or("—".into(), |num| format!("#{num}"));
        let tree = value(entry, "worktree_id")
            .chars()
            .take(8)
            .collect::<String>();
        p.columns(
            row,
            &[
                (value(entry, "title"), 0.34),
                (state_text(lang, value(entry, "state")), 0.20),
                (&priority, 0.11),
                (&tree, 0.17),
                (&execution, 0.18),
            ],
            false,
        );
        let id = value(entry, "id").into();
        p.hits.push((
            row,
            if p.state.page == Page::Reviews {
                Action::Compatibility(orchestration_browser::Action::Show(
                    orchestration_browser::View::Task(id),
                ))
            } else {
                Action::SelectTask(id)
            },
        ));
    }
    pagination(p, lang, listing, &p.state.tasks);
    p.button(
        rect(
            listing.x + w - 91.0,
            listing.y + listing.height - 29.0,
            91.0,
            27.0,
        ),
        t("Refresh", "刷新"),
        Action::Refresh,
        false,
    );
}

fn paint_task_detail(p: &mut Paint<'_>, lang: Language, area: ui::Bounds) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    let (x, y, w) = (area.x, area.y, area.width);
    let draft = p.state.task.is_null() || p.state.task["state"] == "draft";
    let title = if p.state.task.is_null() {
        t("New task draft", "新建任务草稿")
    } else {
        value(&p.state.task, "title")
    };
    p.text(rect(x, y, w - 78.0, 28.0), title, 19.0, p.foreground);
    p.button(
        rect(x + w - 73.0, y, 73.0, 27.0),
        t("Back", "返回"),
        Action::BackToTasks,
        false,
    );
    if draft {
        p.labeled_field(
            x,
            y + 37.0,
            w - 90.0,
            28.0,
            t("Title", "标题"),
            Field::Title,
        );
        p.labeled_field(
            x + w - 79.0,
            y + 37.0,
            79.0,
            28.0,
            t("Priority", "优先级"),
            Field::Priority,
        );
        let instructions_height = (area.height - 145.0).clamp(47.0, 115.0);
        p.labeled_field(
            x,
            y + 91.0,
            w,
            instructions_height,
            t("Instructions", "任务说明"),
            Field::Spec,
        );
        let bar = y + 120.0 + instructions_height;
        p.button(
            rect(x, bar, 119.0, 28.0),
            t("Save draft", "保存草稿"),
            Action::SaveDraft,
            true,
        );
        if let Some(id) = string(&p.state.task, "id") {
            p.button(
                rect(x + 128.0, bar, w - 128.0, 28.0),
                t("Agent / Workflow", "选择 Agent / 工作流"),
                Action::Compatibility(orchestration_browser::Action::Show(
                    orchestration_browser::View::Task(id.into()),
                )),
                false,
            );
        }
    } else if let Some(id) = string(&p.state.task, "id") {
        p.text(
            rect(x, y + 38.0, w, 21.0),
            state_text(lang, value(&p.state.task, "state")),
            13.0,
            p.muted,
        );
        p.text(
            rect(x, y + 65.0, w, 82.0),
            value(&p.state.task, "spec"),
            13.0,
            p.foreground,
        );
        p.button(
            rect(x, y + 153.0, w.min(250.0), 29.0),
            t("Execution history", "执行批次历史"),
            Action::Compatibility(orchestration_browser::Action::Show(
                orchestration_browser::View::history(
                    value(&p.state.task, "project_id").into(),
                    id.into(),
                ),
            )),
            true,
        );
        if matches!(
            value(&p.state.task, "state"),
            "queued" | "running" | "awaiting_review" | "blocked"
        ) && let Some(execution) = string(&p.state.task, "execution_id")
        {
            p.button(rect(x,y+193.0,w.min(150.0),28.0),t("Cancel task","取消任务"),Action::Confirm(
                make_write("task.cancel",json!({"task_id":id,"execution_id":execution,"expected_revision":p.state.task["revision"]})),
                "Cancel the selected task execution?","取消选中的任务批次？"),false);
        }
    }
}

fn paint_trees(p: &mut Paint<'_>, lang: Language, area: ui::Bounds) {
    let t = |en, zh| orchestration_browser::label(lang, en, zh);
    if p.state.detail["state"] == "enabled" {
        p.button(
            rect(area.x, area.y, 174.0, 28.0),
            t("Create Worktree", "创建受管工作树"),
            Action::NewTree,
            false,
        );
    }
    p.button(
        rect(area.x + 184.0, area.y, 92.0, 28.0),
        t("Refresh", "刷新"),
        Action::Refresh,
        false,
    );
    if let Some(id) = &p.state.operation {
        p.button(
            rect(
                area.x + 283.0,
                area.y,
                (area.width - 283.0).min(145.0),
                28.0,
            ),
            t("Git operation", "查询 Git 操作"),
            Action::CheckOperation(id.clone()),
            false,
        );
    }
    let y = area.y + 40.0;
    let headings = [
        (t("Branch", "分支"), 0.19),
        (t("Path", "路径"), 0.30),
        ("Base OID", 0.17),
        (t("Status", "状态"), 0.13),
        (t("Tasks", "任务"), 0.10),
        (t("Action", "操作"), 0.11),
    ];
    p.fill(rect(area.x, y, area.width, 26.0), p.chrome);
    p.columns(rect(area.x, y, area.width, 26.0), &headings, true);
    let selected = p
        .state
        .selected_tree
        .as_deref()
        .and_then(|id| p.state.trees.items.iter().find(|tree| tree["id"] == id));
    let detail_height = if selected.is_some() && area.height >= 257.0 {
        107.0
    } else {
        0.0
    };
    let capacity = ((area.height - 113.0 - detail_height) / ROW).max(0.0) as usize;
    let visible = ui::scrolled_range(p.state.trees.items.len(), p.state.trees.scroll, capacity);
    for (index, entry) in p.state.trees.items[visible].iter().enumerate() {
        let row = rect(area.x, y + 26.0 + index as f32 * ROW, area.width, ROW);
        if p.state.selected_tree.as_deref() == string(entry, "id") {
            p.fill(row, p.selection);
        }
        if let Some(id) = string(entry, "id") {
            p.hits.push((row, Action::SelectTree(id.into())));
        }
        let oid: String = value(entry, "base_oid").chars().take(12).collect();
        let linked = p
            .state
            .tree_tasks
            .iter()
            .find(|task| task["worktree_id"] == entry["id"])
            .map_or("—", |task| value(task, "title"));
        p.columns(
            row,
            &[
                (
                    value(entry, "branch_ref").trim_start_matches("refs/heads/"),
                    0.19,
                ),
                (value(entry, "path_label"), 0.30),
                (&oid, 0.17),
                (state_text(lang, value(entry, "state")), 0.13),
                (linked, 0.10),
                ("", 0.11),
            ],
            false,
        );
        p.fill(rect(row.x, row.y + ROW - 1.0, row.width, 1.0), p.line);
        if entry["state"] == "ready" {
            p.button(
                rect(
                    row.x + row.width * 0.89,
                    row.y + 2.0,
                    row.width * 0.11,
                    25.0,
                ),
                t("Remove", "移除"),
                Action::RemoveTree(entry.clone()),
                false,
            );
        }
    }
    if p.state.trees.items.is_empty() && p.state.loading.is_empty() {
        p.text(
            rect(area.x + 7.0, y + 35.0, area.width - 14.0, 22.0),
            t("No managed Worktrees", "暂无受管工作树"),
            13.0,
            p.muted,
        );
    }
    if let Some(tree) = selected
        && detail_height > 0.0
    {
        let y = area.y + area.height - detail_height - 35.0;
        p.fill(rect(area.x, y, area.width, detail_height), p.chrome);
        p.text(
            rect(area.x + 8.0, y + 5.0, area.width - 16.0, 24.0),
            value(tree, "path_label"),
            13.0,
            p.foreground,
        );
        p.text(
            rect(area.x + 8.0, y + 28.0, area.width - 16.0, 27.0),
            format!("Base OID   {}", value(tree, "base_oid")),
            13.0,
            p.muted,
        );
        p.button(
            rect(area.x + 8.0, y + 62.0, 102.0, 27.0),
            t("Copy path", "复制路径"),
            Action::Copy(value(tree, "path_label").into()),
            false,
        );
        p.button(
            rect(area.x + 119.0, y + 62.0, 110.0, 27.0),
            t("Copy OID", "复制 OID"),
            Action::Copy(value(tree, "base_oid").into()),
            false,
        );
    }
    pagination(p, lang, area, &p.state.trees);
}

impl WmctermApplication {
    pub(super) fn remember_execution_location(&self, view: &orchestration_browser::View) {
        if self.project_ui.page == Page::Execution
            && let Some(project) = &self.project_ui.project
        {
            execution_location::save(project, view);
        }
    }

    pub(super) fn project_wants_compatibility(&self) -> bool {
        matches!(self.project_ui.page, Page::Compatibility | Page::Execution)
    }

    pub(super) fn project_reset_legacy_scroll(&mut self) {
        let state = &mut self.project_ui;
        let (scroll, actions) = state.restore_execution_scroll.take().unwrap_or((0, 0));
        state.legacy_scroll = scroll;
        state.action_scroll = actions;
    }
}

pub(super) fn ordinary_checkout(path: &std::path::Path) -> Option<PathBuf> {
    let path = path.canonicalize().ok()?;
    let data = wmcterm_orchestration::data_dir().ok()?;
    (path.is_dir()
        && ["worktrees", "integration-checkouts"]
            .into_iter()
            .all(|kind| {
                let root = data.join(kind);
                !path.starts_with(root.canonicalize().unwrap_or(root))
            }))
    .then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_project_response_never_replaces_a_new_selection() {
        let mut state = ProjectUi::default();
        state.request(Query::Project("first".into()));
        let first = Ticket {
            revision: state.ticket,
            query: state.requested.take().unwrap(),
        };
        state.request(Query::Project("second".into()));
        let second = Ticket {
            revision: state.ticket,
            query: state.requested.take().unwrap(),
        };
        state.loading.extend([first.clone(), second.clone()]);
        state.apply_read(second, Ok(json!({"name":"second"})));
        state.apply_read(first, Ok(json!({"name":"first"})));
        assert_eq!(state.detail["name"], "second");
        assert!(state.loading.is_empty());
        assert!(state.mode == MainMode::Workspace);
    }

    #[test]
    fn changing_preview_path_invalidates_a_pending_git_result() {
        let mut state = ProjectUi::default();
        state.form.path = TextEditor::new("/repo".into());
        state.request(Query::Preview("/repo".into()));
        let preview = Ticket {
            revision: state.ticket,
            query: state.requested.take().unwrap(),
        };
        state.form.path = TextEditor::new("/other".into());
        state.changed(Field::Path);
        state.apply_read(preview, Ok(json!({"checkout_path":"/repo"})));
        assert!(state.preview.is_none());
    }

    #[test]
    fn reconciling_an_unknown_write_preserves_the_current_draft() {
        let mut state = ProjectUi {
            task: json!({"id":"new-selection"}),
            form: Form {
                title: TextEditor::new("unsaved draft".into()),
                ..Form::default()
            },
            unknown: true,
            ..ProjectUi::default()
        };
        state.request(Query::Reconcile(Box::new(Query::Task(
            "original-selection".into(),
        ))));
        let read = Ticket {
            revision: state.ticket,
            query: state.requested.take().unwrap(),
        };
        state.apply_read(
            read,
            Ok(json!({"id":"original-selection","title":"old title"})),
        );
        assert_eq!(state.task["id"], "new-selection");
        assert_eq!(state.form.title.text(), "unsaved draft");
        assert!(state.reconciled);
    }
}
