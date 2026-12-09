//! Codable stdio client over supervisor-owned pipes. This module starts no process.
use crate::{ApprovalDecision, ApprovalRequest, CodexPermissions, InputRequest};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::time::{Duration, Instant};
use wmcterm_orchestration::provider::{
    AgentProvider, Approval, Capability, CapabilityReport, Event, LaunchPlan, Operation,
    ProviderConnection, ProviderError, ProviderIo, RequestDecision, Sandbox, TurnStatus, WireId,
};
use wmcterm_orchestration::{provider::valid_model_id, read_frame, write_frame};

pub const PREFERRED_VERSION: &str = "0.175.0";
pub const SUPPORTED_VERSIONS: &[&str] = &["0.174.0", PREFERRED_VERSION];
const MAX_PENDING: usize = 32;
const MAX_REQUEST_IDS: usize = 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

fn model_unavailable(error: &Value) -> bool {
    error["codexErrorInfo"] == "modelNotFound"
        || error
            .pointer("/data/codexErrorInfo")
            .and_then(Value::as_str)
            == Some("modelNotFound")
        || error["message"].as_str().is_some_and(|message| {
            message.contains("model is not supported when using Codex with a ChatGPT account")
        })
}

pub struct CodexProvider;

impl AgentProvider for CodexProvider {
    fn key(&self) -> &'static str {
        "codex"
    }

    fn probe(&self, version: &str) -> Result<CapabilityReport, ProviderError> {
        if !SUPPORTED_VERSIONS.contains(&version) {
            return Err(ProviderError::Unsupported);
        }
        Ok(CapabilityReport {
            version: version.into(),
            capabilities: [
                Capability::ThreadRead,
                Capability::ThreadResume,
                Capability::TurnStart,
                Capability::TurnInterrupt,
                Capability::ReviewStart,
                Capability::Lifecycle,
                Capability::PermissionsVerify,
                Capability::NamedPermissionProfile,
                Capability::CommandApproval,
                Capability::UserInput,
                Capability::Usage,
            ]
            .into_iter()
            .collect(),
        })
    }

    fn connect(
        &self,
        endpoint: ProviderIo,
        plan: LaunchPlan,
    ) -> Result<Box<dyn ProviderConnection>, ProviderError> {
        self.probe(&plan.version)?;
        if !std::path::Path::new(&plan.cwd).is_absolute() || plan.cwd.contains('\0') {
            return Err(ProviderError::InvalidPolicy);
        }
        if plan.expected_permission_profile.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }) {
            return Err(ProviderError::InvalidPolicy);
        }
        Ok(Box::new(StdioConnection::new(endpoint, plan)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Initializing,
    Ready,
    Opening,
    Verified,
    Closed,
}

enum RequestKind {
    Approval(ApprovalRequest),
    Input(InputRequest),
}

struct PendingRequest {
    turn: String,
    kind: RequestKind,
    expires: Instant,
}

enum RequestState {
    Pending(Box<PendingRequest>),
    Queued,
    Resolved,
}

struct Turn {
    id: String,
    finished: bool,
}

pub struct StdioConnection {
    plan: LaunchPlan,
    phase: Phase,
    commands: SyncSender<Value>,
    messages: Receiver<Result<Value, ProviderError>>,
    next_id: i64,
    pending: HashMap<i64, Operation>,
    thread: Option<String>,
    turn: Option<Turn>,
    review_thread: bool,
    early: VecDeque<Value>,
    requests: HashMap<WireId, RequestState>,
}

impl StdioConnection {
    fn new(io: ProviderIo, plan: LaunchPlan) -> Self {
        let ProviderIo { reader, mut writer } = io;
        let (commands, queued) = mpsc::sync_channel::<Value>(MAX_PENDING);
        let (upstream, messages) = mpsc::sync_channel(MAX_PENDING);
        let on_write = upstream.clone();
        std::thread::spawn(move || {
            for value in queued {
                if write_frame(&mut writer, &value).is_err() {
                    let _ = on_write.send(Err(ProviderError::Disconnected));
                    break;
                }
            }
            let _ = writer.flush();
        });
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            loop {
                let result = match reader.fill_buf() {
                    Ok([]) => Err(ProviderError::Disconnected),
                    Ok(_) => match read_frame(&mut reader) {
                        Ok(frame) => serde_json::from_slice::<Value>(&frame)
                            .map_err(|_| protocol("invalid provider JSON frame")),
                        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                            Err(protocol("oversized or truncated provider frame"))
                        }
                        Err(_) => Err(ProviderError::Disconnected),
                    },
                    Err(_) => Err(ProviderError::Disconnected),
                };
                let terminal = result.is_err();
                if upstream.send(result).is_err() || terminal {
                    break;
                }
            }
        });
        Self {
            plan,
            phase: Phase::New,
            commands,
            messages,
            next_id: 1,
            pending: HashMap::new(),
            thread: None,
            turn: None,
            review_thread: false,
            early: VecDeque::new(),
            requests: HashMap::new(),
        }
    }

    fn write(&self, value: Value) -> Result<(), ProviderError> {
        self.commands.try_send(value).map_err(|error| match error {
            TrySendError::Full(_) => ProviderError::Busy,
            TrySendError::Disconnected(_) => ProviderError::Disconnected,
        })
    }

    fn has_start(&self) -> bool {
        self.pending.values().any(|op| {
            matches!(
                op,
                Operation::TurnStart { .. } | Operation::ReviewStart { .. }
            )
        })
    }

    fn active_thread(&self, thread: &str) -> bool {
        self.phase == Phase::Verified && self.thread.as_deref() == Some(thread)
    }

    fn params(&self, op: &Operation) -> Result<(&'static str, Value), ProviderError> {
        match op {
            Operation::Initialize if self.phase == Phase::New => {
                let mut params =
                    json!({"clientInfo":{"name":"wmctermd","version":env!("CARGO_PKG_VERSION")}});
                if self.plan.expected_permission_profile.is_some() {
                    params["capabilities"] = json!({"experimentalApi":true});
                }
                Ok(("initialize", params))
            }
            Operation::AccountRead if self.phase == Phase::Ready => {
                Ok(("account/read", json!({"refreshToken":false})))
            }
            Operation::ThreadStart | Operation::ThreadResume { .. }
                if self.phase == Phase::Ready =>
            {
                let profile = self.permissions();
                let mut params = json!({"cwd":self.plan.cwd,"approvalPolicy":profile.approval_policy,
                    "approvalsReviewer":profile.approvals_reviewer});
                if let Some(id) = &self.plan.expected_permission_profile {
                    params["permissions"] = json!(id);
                } else {
                    params["sandbox"] = json!(profile.sandbox);
                    params["config"] = json!({"sandbox_workspace_write":{"network_access":false,
                        "exclude_tmpdir_env_var":true,"exclude_slash_tmp":true}});
                }
                if let Operation::ThreadResume { thread } = op {
                    if thread.is_empty() {
                        return Err(ProviderError::InvalidPolicy);
                    }
                    params["threadId"] = json!(thread);
                    Ok(("thread/resume", params))
                } else {
                    if let Some(model) = &self.plan.model {
                        if !valid_model_id(model) {
                            return Err(ProviderError::InvalidPolicy);
                        }
                        params["model"] = json!(model);
                    }
                    Ok(("thread/start", params))
                }
            }
            Operation::ThreadRead { thread }
                if matches!(self.phase, Phase::Ready | Phase::Verified) && !thread.is_empty() =>
            {
                Ok((
                    "thread/read",
                    json!({"threadId":thread,"includeTurns":true}),
                ))
            }
            Operation::TurnStart { thread, text }
                if self.active_thread(thread)
                    && !self.has_start()
                    && !self.review_thread
                    && self.turn.as_ref().is_none_or(|turn| turn.finished)
                    && !text.is_empty()
                    && text.len() <= 64 * 1024 =>
            {
                Ok((
                    "turn/start",
                    json!({"threadId":thread,"input":[{"type":"text","text":text}]}),
                ))
            }
            Operation::ReviewStart { thread, commit }
                if self.active_thread(thread)
                    && !self.has_start()
                    && self.turn.is_none()
                    && !self.review_thread
                    && self.plan.sandbox == Sandbox::ReadOnly
                    && self.plan.approval == Approval::Deny
                    && self.plan.expected_permission_profile.is_some()
                    && matches!(commit.len(), 40 | 64)
                    && commit.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                Ok((
                    "review/start",
                    json!({"threadId":thread,"delivery":"inline","target":{"type":"commit","sha":commit}}),
                ))
            }
            Operation::TurnInterrupt { thread, turn }
                if self.active_thread(thread) && self.active_turn(turn) =>
            {
                Ok(("turn/interrupt", json!({"threadId":thread,"turnId":turn})))
            }
            _ => Err(ProviderError::InvalidPolicy),
        }
    }

    fn permissions(&self) -> CodexPermissions {
        CodexPermissions {
            approval_policy: json!(match self.plan.approval {
                Approval::Deny => "never",
                Approval::Operator => "on-request",
            }),
            approvals_reviewer: "user".into(),
            sandbox: match self.plan.sandbox {
                Sandbox::ReadOnly => "read-only",
                Sandbox::Workspace => "workspace-write",
            }
            .into(),
        }
    }

    fn verify_thread(&self, message: &Value, op: &Operation) -> Result<String, ProviderError> {
        let result = &message["result"];
        let policy = &result["sandbox"];
        if CodexPermissions::from_thread_response(message) != Some(self.permissions())
            || result["cwd"].as_str() != Some(&self.plan.cwd)
            || self
                .plan
                .expected_permission_profile
                .as_deref()
                .is_some_and(|expected| {
                    result
                        .pointer("/activePermissionProfile/id")
                        .and_then(Value::as_str)
                        != Some(expected)
                })
            || !absent_or_equal(&policy["networkAccess"], &json!(false))
            || !roots_within_policy(&result["runtimeWorkspaceRoots"], &self.plan.cwd)
            || !roots_within_policy(&policy["writableRoots"], &self.plan.cwd)
            || (self.plan.sandbox == Sandbox::Workspace
                && (policy["excludeTmpdirEnvVar"] != true || policy["excludeSlashTmp"] != true))
        {
            return Err(ProviderError::InvalidPolicy);
        }
        let id = required(result, "/thread/id")?;
        if let Operation::ThreadResume { thread } = op
            && *thread != id
        {
            return Err(ProviderError::InvalidPolicy);
        }
        Ok(id)
    }

    fn active_turn(&self, id: &str) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|turn| turn.id == id && !turn.finished)
    }

    fn bind_turn(&mut self, id: String) -> Result<(), ProviderError> {
        match &self.turn {
            Some(turn) if turn.id != id => Err(protocol("provider returned inconsistent turn IDs")),
            Some(_) => Ok(()),
            None => {
                self.turn = Some(Turn {
                    id,
                    finished: false,
                });
                Ok(())
            }
        }
    }

    fn receive_reply(&mut self, frame: Value) -> Result<Event, ProviderError> {
        let id = frame["id"]
            .as_i64()
            .ok_or_else(|| protocol("invalid reply ID"))?;
        let op = self
            .pending
            .remove(&id)
            .ok_or_else(|| protocol("unmatched reply ID"))?;
        let ((Some(result), None) | (None, Some(result))) =
            (frame.get("result"), frame.get("error"))
        else {
            return Err(protocol("reply must contain exactly one result or error"));
        };
        if frame.get("error").is_some() {
            match op {
                Operation::Initialize => self.phase = Phase::Closed,
                Operation::ThreadStart | Operation::ThreadResume { .. } => {
                    self.phase = Phase::Ready
                }
                Operation::TurnStart { .. } | Operation::ReviewStart { .. } => self.early.clear(),
                _ => {}
            }
            if matches!(
                op,
                Operation::ThreadStart
                    | Operation::TurnStart { .. }
                    | Operation::ReviewStart { .. }
            ) && model_unavailable(result)
            {
                return Err(ProviderError::ModelUnavailable);
            }
            return Ok(Event::Reply {
                id,
                result: Err(result.clone()),
            });
        }
        match op {
            Operation::Initialize => {
                let ua = required(result, "/userAgent")?;
                if !ua.split_ascii_whitespace().next().is_some_and(|product| {
                    product
                        .split_once('/')
                        .is_some_and(|(_, v)| v == self.plan.version)
                }) {
                    return Err(ProviderError::Unsupported);
                }
                self.write(json!({"method":"initialized"}))?;
                self.phase = Phase::Ready;
            }
            Operation::AccountRead => {
                return Ok(Event::Reply {
                    id,
                    result: Ok(json!({"chatgpt_authenticated":
                    result.pointer("/account/type").and_then(Value::as_str)==Some("chatgpt")})),
                });
            }
            Operation::ThreadStart | Operation::ThreadResume { .. } => {
                let thread = self.verify_thread(&frame, &op)?;
                if matches!(op, Operation::ThreadStart)
                    && let Some(model) = &self.plan.model
                    && result["model"].as_str() != Some(model)
                {
                    return Err(ProviderError::ModelUnavailable);
                }
                self.thread = Some(thread);
                self.phase = Phase::Verified;
            }
            Operation::ThreadRead { thread } => {
                if required(result, "/thread/id")? != thread {
                    return Err(protocol("thread/read returned a different thread"));
                }
            }
            Operation::TurnStart { .. } => self.bind_turn(required(result, "/turn/id")?)?,
            Operation::ReviewStart { thread, .. } => {
                if required(result, "/reviewThreadId")? != thread {
                    self.phase = Phase::Closed;
                    return Err(protocol("inline review returned a different thread"));
                }
                self.bind_turn(required(result, "/turn/id")?)?;
            }
            Operation::TurnInterrupt { .. } => {}
        }
        Ok(Event::Reply {
            id,
            result: Ok(result.clone()),
        })
    }

    fn receive_message(&mut self, frame: Value) -> Result<Option<Event>, ProviderError> {
        if !frame.is_object() {
            return Err(protocol("expected provider object"));
        }
        let Some(method) = frame["method"].as_str() else {
            return self.receive_reply(frame).map(Some);
        };
        let params = &frame["params"];
        if self.turn.is_none()
            && self.has_start()
            && params["threadId"]
                .as_str()
                .is_some_and(|thread| self.active_thread(thread))
        {
            if self.early.len() >= MAX_PENDING {
                return Err(protocol("too many provider events before the turn reply"));
            }
            self.early.push_back(frame);
            return Ok(None);
        }
        if let Some(id) = frame.get("id") {
            let id: WireId = serde_json::from_value(id.clone())
                .map_err(|_| protocol("invalid server request ID"))?;
            let thread = params["threadId"].as_str().unwrap_or_default();
            let turn = params["turnId"].as_str().unwrap_or_default();
            if self.requests.contains_key(&id) || self.requests.len() >= MAX_REQUEST_IDS {
                return Err(protocol(
                    "reused provider request ID or ledger limit reached",
                ));
            }
            if self.plan.approval == Approval::Operator
                && self.active_thread(thread)
                && self.active_turn(turn)
                && frame.to_string().len() <= 64 * 1024
            {
                let kind = match method {
                    "item/commandExecution/requestApproval"
                    | "item/fileChange/requestApproval"
                    | "item/permissions/requestApproval" => {
                        ApprovalRequest::parse(&frame).map(RequestKind::Approval)
                    }
                    "item/tool/requestUserInput" => {
                        InputRequest::parse(&frame).map(RequestKind::Input)
                    }
                    _ => None,
                };
                if let Some(kind) = kind {
                    let allow_once = matches!(&kind, RequestKind::Approval(request)
                        if can_grant_workspace_read(&self.plan,request));
                    let inflight = self
                        .requests
                        .values()
                        .filter(|request| matches!(request, RequestState::Pending(_)))
                        .count();
                    if inflight >= MAX_PENDING {
                        return Err(protocol("provider request ledger is full"));
                    }
                    self.requests.insert(
                        id.clone(),
                        RequestState::Pending(Box::new(PendingRequest {
                            turn: turn.into(),
                            kind,
                            expires: Instant::now() + REQUEST_TIMEOUT,
                        })),
                    );
                    return Ok(Some(Event::Request {
                        id,
                        method: method.into(),
                        allow_once,
                        params: params.clone(),
                    }));
                }
            }
            self.requests.insert(id.clone(), RequestState::Queued);
            self.write(json!({"id":id,"error":{"code":-32601,"message":"Request unavailable in this connection scope"}}))?;
            return Ok(None);
        }
        let thread = params["threadId"].as_str().unwrap_or_default();
        if !self.active_thread(thread) {
            return Ok(None);
        }
        let thread = thread.to_owned();
        match method {
            "turn/started" | "turn/completed" => {
                let turn = required(params, "/turn/id")?;
                if !self.active_turn(&turn) {
                    return Ok(None);
                }
                if method == "turn/started" {
                    return Ok(Some(Event::TurnStarted { thread, turn }));
                }
                let status = match params.pointer("/turn/status").and_then(Value::as_str) {
                    Some("completed") => TurnStatus::Completed,
                    Some("failed") if model_unavailable(&params["turn"]["error"]) => {
                        TurnStatus::ModelUnavailable
                    }
                    Some("failed") => TurnStatus::Failed,
                    Some("interrupted") => TurnStatus::Interrupted,
                    _ => return Err(protocol("unknown terminal turn status")),
                };
                self.turn.as_mut().unwrap().finished = true;
                for state in self.requests.values_mut() {
                    if matches!(state, RequestState::Pending(request) if request.turn == turn) {
                        *state = RequestState::Resolved;
                    }
                }
                Ok(Some(Event::TurnEnded {
                    thread,
                    turn,
                    status,
                }))
            }
            "item/agentMessage/delta" | "thread/tokenUsage/updated" => {
                let turn = required(params, "/turnId")?;
                if !self.active_turn(&turn) {
                    return Ok(None);
                }
                if method == "thread/tokenUsage/updated" {
                    Ok(Some(Event::Usage {
                        thread,
                        turn,
                        usage: params["tokenUsage"].clone(),
                    }))
                } else {
                    Ok(Some(Event::Output {
                        thread,
                        turn,
                        item: required(params, "/itemId")?,
                        delta: params["delta"]
                            .as_str()
                            .ok_or_else(|| protocol("missing message delta"))?
                            .into(),
                    }))
                }
            }
            "item/completed" => {
                let item = &params["item"];
                if self.review_thread && item["type"] == "exitedReviewMode" {
                    let turn = required(params, "/turnId")?;
                    let text = required(item, "/review")?;
                    if self.active_turn(&turn) && text.len() <= 64 * 1024 {
                        return Ok(Some(Event::ReviewOutput { thread, turn, text }));
                    }
                    return Ok(None);
                }
                let Some(
                    kind @ ("commandExecution" | "fileChange" | "mcpToolCall" | "dynamicToolCall"),
                ) = item["type"].as_str()
                else {
                    return Ok(None);
                };
                let turn = required(params, "/turnId")?;
                if !self.active_turn(&turn) {
                    return Ok(None);
                }
                Ok(Some(Event::ToolSummary {
                    thread,
                    turn,
                    item: required(item, "/id")?,
                    kind: kind.into(),
                    status: item["status"]
                        .as_str()
                        .filter(|status| {
                            matches!(*status, "completed" | "failed" | "declined" | "interrupted")
                        })
                        .map(str::to_owned),
                    exit_code: item["exitCode"].as_i64(),
                }))
            }
            "serverRequest/resolved" => {
                let id = serde_json::from_value(params["requestId"].clone())
                    .map_err(|_| protocol("invalid resolved request ID"))?;
                if self.requests.contains_key(&id) {
                    self.requests.insert(id.clone(), RequestState::Resolved);
                    Ok(Some(Event::RequestResolved { id, thread }))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }
}

impl ProviderConnection for StdioConnection {
    fn reply(&mut self, id: &WireId, decision: RequestDecision) -> Result<(), ProviderError> {
        if self.phase != Phase::Verified {
            return Err(ProviderError::Disconnected);
        }
        let Some(RequestState::Pending(request)) = self.requests.get(id) else {
            return Err(ProviderError::InvalidPolicy);
        };
        if Instant::now() >= request.expires || !self.active_turn(&request.turn) {
            return Err(ProviderError::InvalidPolicy);
        }
        let frame = match (&request.kind, decision) {
            (RequestKind::Approval(request), RequestDecision::Decline) => {
                request.response(ApprovalDecision::Deny)
            }
            (RequestKind::Approval(request), RequestDecision::AllowOnce)
                if can_grant_workspace_read(&self.plan, request) =>
            {
                json!({"id":id,"result":{"permissions":{"fileSystem":{"read":["/workspace"]}},"scope":"turn"}})
            }
            // The effective profile identifies normal sandboxed execution.
            // A positive approval can let a command out of that profile. Only
            // a separately verified outer confinement can make that safe.
            (RequestKind::Approval(_), RequestDecision::AllowOnce) => {
                return Err(ProviderError::InvalidPolicy);
            }
            (RequestKind::Input(request), RequestDecision::Decline) => request
                .response(None)
                .map_err(|_| ProviderError::InvalidPolicy)?,
            (RequestKind::Input(request), RequestDecision::Answers(values)) => request
                .response(Some(
                    &serde_json::to_string(&values).map_err(|_| ProviderError::InvalidPolicy)?,
                ))
                .map_err(|_| ProviderError::InvalidPolicy)?,
            _ => return Err(ProviderError::InvalidPolicy),
        };
        self.write(frame)?;
        self.requests.insert(id.clone(), RequestState::Queued);
        Ok(())
    }

    fn send(&mut self, op: Operation) -> Result<i64, ProviderError> {
        if self.phase == Phase::Closed {
            return Err(ProviderError::Disconnected);
        }
        if self.pending.len() >= MAX_PENDING {
            return Err(ProviderError::Busy);
        }
        let (method, params) = self.params(&op)?;
        let id = self.next_id;
        self.write(json!({"id":id,"method":method,"params":params}))?;
        self.next_id += 1;
        match op {
            Operation::Initialize => self.phase = Phase::Initializing,
            Operation::ThreadStart | Operation::ThreadResume { .. } => self.phase = Phase::Opening,
            Operation::TurnStart { .. } => {
                self.turn = None;
                self.early.clear();
            }
            Operation::ReviewStart { .. } => {
                self.review_thread = true;
                self.early.clear();
            }
            _ => {}
        }
        self.pending.insert(id, op);
        Ok(id)
    }

    fn receive(&mut self, timeout: Duration) -> Result<Option<Event>, ProviderError> {
        if self.phase == Phase::Closed {
            return Err(ProviderError::Disconnected);
        }
        let start = Instant::now();
        loop {
            let current = Instant::now();
            let expires = self
                .requests
                .values()
                .filter_map(|state| match state {
                    RequestState::Pending(request) => Some(request.expires),
                    _ => None,
                })
                .min();
            if expires.is_some_and(|deadline| current >= deadline) {
                self.phase = Phase::Closed;
                self.requests.clear();
                return Err(protocol(
                    "provider approval expired; stop and reconcile its turn",
                ));
            }
            let duration = timeout.saturating_sub(current.duration_since(start));
            let duration = expires.map_or(duration, |deadline| {
                duration.min(deadline.saturating_duration_since(current))
            });
            let next = if self.turn.is_some()
                && let Some(frame) = self.early.pop_front()
            {
                self.receive_message(frame)
            } else {
                match self.messages.recv_timeout(duration) {
                    Ok(frame) => frame.and_then(|frame| self.receive_message(frame)),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if expires.is_some_and(|deadline| Instant::now() >= deadline) {
                            continue;
                        }
                        return Ok(None);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => Err(ProviderError::Disconnected),
                }
            };
            match next {
                Ok(None) if start.elapsed() < timeout => {}
                Err(error) => {
                    self.phase = Phase::Closed;
                    self.requests.clear();
                    return Err(error);
                }
                other => return other,
            }
        }
    }
}

// Permit one redundant read grant of the exact bound workspace in the
// launcher-owned mount layout. No command, network, session or write grant.
fn can_grant_workspace_read(plan: &LaunchPlan, request: &ApprovalRequest) -> bool {
    if !plan.allow_worktree_read_approval
        || request.method != "item/permissions/requestApproval"
        || plan.expected_permission_profile.as_deref() != Some("wmcterm-runtime")
        || plan.cwd != "/workspace"
        || request.params["cwd"] != "/workspace"
    {
        return false;
    }
    let permissions = &request.params["permissions"];
    let Some(profile) = permissions.as_object() else {
        return false;
    };
    let fs = &permissions["fileSystem"];
    let Some(fields) = fs.as_object() else {
        return false;
    };
    if !profile
        .keys()
        .all(|key| matches!(key.as_str(), "fileSystem" | "network"))
        || !permissions["network"].is_null()
        || !fields
            .keys()
            .all(|key| matches!(key.as_str(), "read" | "write" | "entries"))
        || (!fs["write"].is_null() && fs["write"] != json!([]))
    {
        return false;
    }
    let read = json!(["/workspace"]);
    let entries = json!([{"path":{"type":"path","path":"/workspace"},"access":"read"}]);
    (fs["read"] == read || fs["entries"] == entries)
        && (fs["read"].is_null() || fs["read"] == read)
        && (fs["entries"].is_null() || fs["entries"] == entries)
}

fn protocol(message: &str) -> ProviderError {
    ProviderError::Protocol(message.into())
}

fn required(value: &Value, pointer: &str) -> Result<String, ProviderError> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| protocol("missing provider identifier or version"))
}

fn absent_or_equal(value: &Value, expected: &Value) -> bool {
    value.is_null() || value == expected
}

fn roots_within_policy(value: &Value, cwd: &str) -> bool {
    value.is_null()
        || value
            .as_array()
            .is_some_and(|roots| roots.iter().all(|root| root.as_str() == Some(cwd)))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{PipeReader, PipeWriter, Read};

    const WAIT: Duration = Duration::from_secs(3);

    fn plan(cwd: &str) -> LaunchPlan {
        LaunchPlan {
            expected_permission_profile: None,
            allow_worktree_read_approval: false,
            version: "0.174.0".into(),
            cwd: cwd.into(),
            model: None,
            sandbox: Sandbox::ReadOnly,
            approval: Approval::Operator,
        }
    }

    fn pair() -> (
        Box<dyn ProviderConnection>,
        PipeWriter,
        BufReader<PipeReader>,
    ) {
        pair_for(plan("/fixture"))
    }

    fn pair_for(
        plan: LaunchPlan,
    ) -> (
        Box<dyn ProviderConnection>,
        PipeWriter,
        BufReader<PipeReader>,
    ) {
        let (from_peer, peer) = std::io::pipe().unwrap();
        let (to_peer, writer) = std::io::pipe().unwrap();
        let reader = BufReader::new(to_peer);
        let client = CodexProvider
            .connect(
                ProviderIo {
                    reader: Box::new(from_peer),
                    writer: Box::new(writer),
                },
                plan,
            )
            .unwrap();
        (client, peer, reader)
    }

    fn next(reader: &mut impl BufRead) -> Value {
        serde_json::from_slice(&read_frame(reader).unwrap()).unwrap()
    }

    fn init(
        client: &mut dyn ProviderConnection,
        peer: &mut PipeWriter,
        reader: &mut BufReader<PipeReader>,
    ) {
        let id = client.send(Operation::Initialize).unwrap();
        assert_eq!(next(reader)["method"], "initialize");
        write_frame(
            peer,
            &json!({"id":id,"result":{"userAgent":"wmctermd/0.174.0 (Linux)"}}),
        )
        .unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Reply { result: Ok(_), .. })
        ));
        assert_eq!(next(reader)["method"], "initialized");
    }

    fn thread_result(network: bool) -> Value {
        json!({"thread":{"id":"root"},"cwd":"/fixture","sandbox":{"type":"readOnly","networkAccess":network},
            "approvalPolicy":"on-request","approvalsReviewer":"user"})
    }

    #[test]
    fn supported_version_must_match_the_app_server_handshake() {
        for (configured, actual, accepted) in [
            ("0.174.0", "0.174.0", true),
            ("0.175.0", "0.175.0", true),
            ("0.174.0", "0.175.0", false),
            ("0.175.0", "0.176.0", false),
        ] {
            let mut config = plan("/fixture");
            config.version = configured.into();
            let (mut client, mut peer, mut wire) = pair_for(config);
            let id = client.send(Operation::Initialize).unwrap();
            assert_eq!(next(&mut wire)["method"], "initialize");
            write_frame(
                &mut peer,
                &json!({"id":id,"result":{"userAgent":format!("wmctermd/{actual}")}}),
            )
            .unwrap();
            let reply = client.receive(WAIT);
            if accepted {
                assert!(matches!(
                    reply,
                    Ok(Some(Event::Reply { result: Ok(_), .. }))
                ));
                assert_eq!(next(&mut wire)["method"], "initialized");
            } else {
                assert!(matches!(reply, Err(ProviderError::Unsupported)));
            }
        }
        assert!(matches!(
            CodexProvider.probe("0.176.0"),
            Err(ProviderError::Unsupported)
        ));
    }

    #[test]
    fn model_selection_omits_default_and_rejects_explicit_substitution() {
        for model in [None, Some("provider/model-v1")] {
            let mut launch = plan("/fixture");
            launch.model = model.map(str::to_owned);
            let (mut client, mut peer, mut reader) = pair_for(launch);
            init(&mut *client, &mut peer, &mut reader);
            let id = client.send(Operation::ThreadStart).unwrap();
            let start = next(&mut reader);
            assert_eq!(start["params"]["model"].as_str(), model);
            assert_eq!(start["params"].get("model").is_some(), model.is_some());
            let mut result = thread_result(false);
            result["model"] = json!("provider-default");
            write_frame(&mut peer, &json!({"id": id, "result": result})).unwrap();
            let reply = client.receive(WAIT);
            if model.is_some() {
                assert!(matches!(reply, Err(ProviderError::ModelUnavailable)));
            } else {
                assert!(matches!(
                    reply,
                    Ok(Some(Event::Reply { result: Ok(_), .. }))
                ));
            }
        }
    }

    #[test]
    fn model_error_recognizes_the_pinned_wire_code_and_observed_account_error() {
        assert!(model_unavailable(
            &json!({"codexErrorInfo":"modelNotFound"})
        ));
        assert!(model_unavailable(
            &json!({"message":"The 'fixture' model is not supported when using Codex with a ChatGPT account."})
        ));
        assert!(!model_unavailable(
            &json!({"codexErrorInfo":"unauthorized"})
        ));
    }

    #[test]
    fn scoped_approval_rejects_extra_access_and_other_launch_profiles() {
        let mut plan = plan("/workspace");
        plan.expected_permission_profile = Some("wmcterm-runtime".into());
        let parse = |method: &str, permissions: Value| {
            ApprovalRequest::parse(&json!({"id":1,"method":method,
            "params":{"threadId":"thread","turnId":"turn","cwd":"/workspace","permissions":permissions}})).unwrap()
        };
        let method = "item/permissions/requestApproval";
        let allowed = parse(
            method,
            json!({"network":null,"fileSystem":{"read":["/workspace"],"write":null}}),
        );
        assert!(!can_grant_workspace_read(&plan, &allowed));
        plan.allow_worktree_read_approval = true;
        assert!(can_grant_workspace_read(&plan, &allowed));
        for payload in [
            json!({"network":{"enabled":true},"fileSystem":{"read":["/workspace"]}}),
            json!({"fileSystem":{"read":["/workspace"],"write":["/workspace"]}}),
            json!({"fileSystem":{"read":["/workspace","/home/runner"]}}),
            json!({"fileSystem":{"read":["/workspace/../"]}}),
            json!({"fileSystem":{"read":["/workspace"],"entries":[
                {"access":"read","path":{"type":"path","path":"/home/runner"}}]}}),
            json!({"fileSystem":{"read":["/workspace"],"globScanMaxDepth":1}}),
        ] {
            assert!(!can_grant_workspace_read(&plan, &parse(method, payload)));
        }
        assert!(!can_grant_workspace_read(
            &plan,
            &parse("item/commandExecution/requestApproval", json!({}))
        ));
        plan.expected_permission_profile = None;
        assert!(!can_grant_workspace_read(&plan, &allowed));
    }

    #[test]
    fn replies_are_correlated_and_turn_notifications_wait_for_matching_id() {
        let (mut client, mut peer, mut wire) = pair();
        init(&mut *client, &mut peer, &mut wire);
        let a = client
            .send(Operation::ThreadRead {
                thread: "one".into(),
            })
            .unwrap();
        let b = client
            .send(Operation::ThreadRead {
                thread: "two".into(),
            })
            .unwrap();
        assert_eq!(next(&mut wire)["id"], a);
        assert_eq!(next(&mut wire)["id"], b);
        for (id, thread) in [(b, "two"), (a, "one")] {
            write_frame(
                &mut peer,
                &json!({"id":id,"result":{"thread":{"id":thread,"turns":[]}}}),
            )
            .unwrap();
            assert!(
                matches!(client.receive(WAIT).unwrap(),Some(Event::Reply{id:reply,result:Ok(_),..}) if reply==id)
            );
        }
        let open = client.send(Operation::ThreadStart).unwrap();
        assert_eq!(next(&mut wire)["params"]["sandbox"], "read-only");
        write_frame(&mut peer, &json!({"id":open,"result":thread_result(false)})).unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Reply { result: Ok(_), .. })
        ));
        let turn = client
            .send(Operation::TurnStart {
                thread: "root".into(),
                text: "fixture".into(),
            })
            .unwrap();
        assert_eq!(next(&mut wire)["method"], "turn/start");
        for (id, method, status) in [
            ("old", "turn/completed", "completed"),
            ("current", "turn/started", "inProgress"),
        ] {
            write_frame(&mut peer,&json!({"method":method,"params":{"threadId":"root","turn":{"id":id,"status":status}}})).unwrap();
        }
        write_frame(
            &mut peer,
            &json!({"id":turn,"result":{"turn":{"id":"current"}}}),
        )
        .unwrap();
        assert!(matches!(client.receive(WAIT).unwrap(),Some(Event::Reply{id,..}) if id==turn));
        assert!(
            matches!(client.receive(WAIT).unwrap(),Some(Event::TurnStarted{turn,..}) if turn=="current")
        );
        write_frame(
            &mut peer,
            &json!({"id":"8","method":"unsupported/tool","params":{}}),
        )
        .unwrap();
        write_frame(
            &mut peer,
            &json!({"id":8,"method":"item/commandExecution/requestApproval",
            "params":{"threadId":"root","turnId":"current"}}),
        )
        .unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Request {
                id: WireId::Number(8),
                ..
            })
        ));
        let rejected = next(&mut wire);
        assert_eq!(rejected["id"], "8");
        assert_eq!(rejected["error"]["code"], -32601);
        assert_eq!(
            client.reply(&WireId::Text("8".into()), RequestDecision::Decline),
            Err(ProviderError::InvalidPolicy)
        );
        assert_eq!(
            client.reply(&WireId::Number(8), RequestDecision::AllowOnce),
            Err(ProviderError::InvalidPolicy)
        );
        client
            .reply(&WireId::Number(8), RequestDecision::Decline)
            .unwrap();
        assert_eq!(
            next(&mut wire),
            json!({"id":8,"result":{"decision":"decline"}})
        );
        assert_eq!(
            client.reply(&WireId::Number(8), RequestDecision::Decline),
            Err(ProviderError::InvalidPolicy)
        );
        write_frame(
            &mut peer,
            &json!({"id":9,"method":"item/tool/requestUserInput",
            "params":{"threadId":"root","turnId":"current","itemId":"question","questions":[
                {"id":"choice","question":"Choose","isSecret":false}
            ]}}),
        )
        .unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Request {
                id: WireId::Number(9),
                ..
            })
        ));
        assert_eq!(
            client.reply(
                &WireId::Number(9),
                RequestDecision::Answers([("foreign".into(), "no".into())].into())
            ),
            Err(ProviderError::InvalidPolicy)
        );
        client
            .reply(
                &WireId::Number(9),
                RequestDecision::Answers([("choice".into(), "accept".into())].into()),
            )
            .unwrap();
        assert_eq!(
            next(&mut wire),
            json!({"id":9,"result":{"answers":{"choice":{"answers":["accept"]}}}})
        );
        let interrupt = client
            .send(Operation::TurnInterrupt {
                thread: "root".into(),
                turn: "current".into(),
            })
            .unwrap();
        assert_eq!(next(&mut wire)["method"], "turn/interrupt");
        write_frame(&mut peer, &json!({"id":interrupt,"result":{}})).unwrap();
        write_frame(&mut peer,&json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"current","status":"failed"}}})).unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Reply { result: Ok(_), .. })
        ));
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::TurnEnded {
                status: TurnStatus::Failed,
                ..
            })
        ));
    }

    #[test]
    fn named_profile_must_be_confirmed_before_starting_turns() {
        let mut target = plan("/fixture");
        target.expected_permission_profile = Some("fixture-policy".into());
        let (mut client, mut peer, mut reader) = pair_for(target);
        let request = client.send(Operation::Initialize).unwrap();
        assert_eq!(
            next(&mut reader)["params"]["capabilities"]["experimentalApi"],
            true
        );
        write_frame(
            &mut peer,
            &json!({"id":request,"result":{"userAgent":"wmctermd/0.174.0"}}),
        )
        .unwrap();
        assert!(matches!(
            client.receive(WAIT).unwrap(),
            Some(Event::Reply { result: Ok(_), .. })
        ));
        assert_eq!(next(&mut reader)["method"], "initialized");

        let id = client.send(Operation::ThreadStart).unwrap();
        let request = next(&mut reader);
        assert_eq!(request["params"]["permissions"], "fixture-policy");
        assert!(request["params"].get("sandbox").is_none());

        write_frame(&mut peer, &json!({"id":id,"result":thread_result(false)})).unwrap();
        assert_eq!(client.receive(WAIT), Err(ProviderError::InvalidPolicy));
        assert_eq!(
            client.send(Operation::TurnStart {
                thread: "root".into(),
                text: "no".into()
            }),
            Err(ProviderError::Disconnected)
        );
    }

    #[test]
    fn closes_on_bad_effective_policy_transport_limit_and_eof() {
        let (mut client, mut peer, mut wire) = pair();
        init(&mut *client, &mut peer, &mut wire);
        let id = client.send(Operation::ThreadStart).unwrap();
        assert_eq!(next(&mut wire)["id"], id);
        write_frame(&mut peer, &json!({"id":id,"result":thread_result(true)})).unwrap();
        assert_eq!(client.receive(WAIT), Err(ProviderError::InvalidPolicy));
        assert_eq!(
            client.send(Operation::TurnStart {
                thread: "root".into(),
                text: "no".into()
            }),
            Err(ProviderError::Disconnected)
        );

        let (mut client, mut peer, _wire) = pair();
        let mut invalid = vec![b'a'; wmcterm_orchestration::MAX_FRAME];
        invalid.push(b'\n');
        let _ = peer.write_all(&invalid);
        assert!(matches!(
            client.receive(WAIT),
            Err(ProviderError::Protocol(_))
        ));

        let (mut client, peer, wire) = pair();
        drop(peer);
        drop(wire);
        assert_eq!(client.receive(WAIT), Err(ProviderError::Disconnected));
    }

    #[test]
    #[ignore = "requires pinned Codex CLI, isolated home and a local SSE fixture"]
    fn actual_codex_stdio_loopback() {
        actual_codex_loopback(false);
    }

    #[test]
    #[ignore = "requires pinned Codex CLI, isolated home and a local SSE fixture"]
    fn actual_codex_inline_review() {
        actual_codex_loopback(true);
    }

    fn actual_codex_loopback(review: bool) {
        use std::net::TcpListener;
        use std::process::{Child, Command, Stdio};

        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        struct Server(Child);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let temp =
            Temp(std::env::temp_dir().join(format!("wmcterm-p2-codex-{}", uuid::Uuid::new_v4())));
        let work = temp.0.join("work");
        let home = temp.0.join("codex");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir(&home).unwrap();
        let commit = review.then(|| {
            let git = |args: &[&str]| {
                let result = Command::new("git")
                    .env_clear()
                    .env("PATH", "/usr/bin:/bin")
                    .env("HOME", &temp.0)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .current_dir(&work)
                    .args([
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=review@example.invalid",
                    ])
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{}",
                    String::from_utf8_lossy(&result.stderr)
                );
                String::from_utf8(result.stdout).unwrap().trim().to_owned()
            };
            git(&["init", "-q"]);
            git(&["commit", "--allow-empty", "-qm", "fixture parent"]);
            std::fs::write(work.join("sample.txt"), "review fixture\n").unwrap();
            git(&["add", "sample.txt"]);
            git(&["commit", "-qm", "fixture commit"]);
            git(&["rev-parse", "HEAD"])
        });
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        std::fs::write(home.join("config.toml"),format!(
            "model=\"mock-model\"\nmodel_provider=\"local\"\ncheck_for_update_on_startup=false\ndefault_permissions=\"fixture-policy\"\n[permissions.fixture-policy.filesystem]\n\":root\"=\"read\"\n[permissions.fixture-policy.network]\nenabled=false\n[model_providers.local]\nname=\"fixture\"\nbase_url=\"http://{addr}/v1\"\nwire_api=\"responses\"\nrequires_openai_auth=false\nrequest_max_retries=0\nstream_max_retries=0\n")).unwrap();
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(WAIT)).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert!(request.starts_with("POST /v1/responses "));
            let mut len = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    len = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; len]).unwrap();
            let message = if review {
                json!({"findings":[],"overall_correctness":"patch is correct","overall_explanation":"Fixture review.","overall_confidence_score":0.99}).to_string()
            } else {
                "Completed fixture.".to_owned()
            };
            let events = [
                json!({"type":"response.created","response":{"id":"fixture"}}),
                json!({"type":"response.output_item.done","item":{"type":"message","role":"assistant",
                    "id":"fixture-item","content":[{"type":"output_text","text":message}]}}),
                json!({"type":"response.completed","response":{"id":"fixture","usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}}}),
            ];
            let body = events
                .iter()
                .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
                .collect::<String>();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        let start = || {
            let mut process = Server(
                Command::new("codex")
                    .args(["app-server", "--listen", "stdio://"])
                    .env_clear()
                    .env("PATH", std::env::var_os("PATH").unwrap())
                    .env("HOME", &temp.0)
                    .env("CODEX_HOME", &home)
                    .env("OTEL_SDK_DISABLED", "true")
                    .current_dir(&work)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let endpoint = ProviderIo {
                reader: Box::new(process.0.stdout.take().unwrap()),
                writer: Box::new(process.0.stdin.take().unwrap()),
            };
            let output = Command::new("codex").arg("--version").output().unwrap();
            assert!(output.status.success());
            let detected = String::from_utf8(output.stdout).unwrap();
            let mut launch = plan(work.to_str().unwrap());
            launch.version = detected.trim().strip_prefix("codex-cli ").unwrap().into();
            launch.expected_permission_profile = Some("fixture-policy".into());
            if review {
                launch.approval = Approval::Deny;
            }
            (process, CodexProvider.connect(endpoint, launch).unwrap())
        };
        fn call(client: &mut dyn ProviderConnection, command: Operation) -> Value {
            let id = client.send(command).unwrap();
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                match client
                    .receive(deadline.saturating_duration_since(Instant::now()))
                    .unwrap()
                {
                    Some(Event::Reply { id: found, result }) if found == id => {
                        return result.unwrap();
                    }
                    Some(_) if Instant::now() < deadline => {}
                    _ => panic!("adapter timed out waiting for {id}"),
                }
            }
        }
        let (process, mut client) = start();
        call(&mut *client, Operation::Initialize);
        let opened = call(&mut *client, Operation::ThreadStart);
        let thread = required(&opened, "/thread/id").unwrap();
        let operation = if let Some(commit) = commit {
            Operation::ReviewStart {
                thread: thread.clone(),
                commit,
            }
        } else {
            Operation::TurnStart {
                thread: thread.clone(),
                text: "Use the local fixture.".into(),
            }
        };
        let result = call(&mut *client, operation);
        if review {
            assert_eq!(result["reviewThreadId"], thread);
        }
        let turn = required(&result, "/turn/id").unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut inline_result = false;
        loop {
            match client
                .receive(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                Some(Event::TurnEnded {
                    turn: found,
                    status,
                    ..
                }) => {
                    assert_eq!(found, turn);
                    assert_eq!(status, TurnStatus::Completed);
                    break;
                }
                Some(Event::ReviewOutput {
                    thread: owner,
                    turn: found,
                    text,
                }) => {
                    assert_eq!(owner, thread);
                    assert_eq!(found, turn);
                    assert!(text.contains("Fixture review."), "{text}");
                    inline_result = true;
                }
                Some(_) if Instant::now() < deadline => {}
                _ => panic!("missing completion"),
            }
        }
        assert_eq!(inline_result, review);
        let stored = call(
            &mut *client,
            Operation::ThreadRead {
                thread: thread.clone(),
            },
        );
        assert!(
            stored["thread"]["turns"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["id"] == turn)
        );
        drop(client);
        drop(process);
        fixture.join().unwrap();
        let (_process, mut fresh) = start();
        call(&mut *fresh, Operation::Initialize);
        let resumed = call(
            &mut *fresh,
            Operation::ThreadResume {
                thread: thread.clone(),
            },
        );
        assert_eq!(resumed["thread"]["id"], thread);
    }
}
