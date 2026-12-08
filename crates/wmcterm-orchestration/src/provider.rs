//! Protocol-independent commands and observations for a single provider connection.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{Read, Write};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    ThreadRead,
    ThreadResume,
    TurnStart,
    TurnInterrupt,
    ReviewStart,
    Lifecycle,
    PermissionsVerify,
    NamedPermissionProfile,
    CommandApproval,
    UserInput,
    Usage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityReport {
    pub version: String,
    pub capabilities: BTreeSet<Capability>,
}

impl CapabilityReport {
    pub fn require(&self, required: &BTreeSet<Capability>) -> Result<(), ProviderError> {
        if required.is_subset(&self.capabilities) {
            Ok(())
        } else {
            Err(ProviderError::Unsupported)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    Unsupported,
    InvalidPolicy,
    ModelUnavailable,
    Busy,
    Disconnected,
    Protocol(String),
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported => f.write_str("provider capability unavailable"),
            Self::InvalidPolicy => f.write_str("provider launch policy not verified"),
            Self::ModelUnavailable => {
                f.write_str("provider model unavailable for this configuration or account")
            }
            Self::Busy => f.write_str("provider request queue is busy"),
            Self::Disconnected => {
                f.write_str("provider disconnected; outstanding effects may be unknown")
            }
            Self::Protocol(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for ProviderError {}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sandbox {
    ReadOnly,
    Workspace,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    Deny,
    Operator,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceLimits {
    pub cpu_millicores: u32,
    pub memory_mib: u32,
    pub pids: u32,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            cpu_millicores: 500,
            memory_mib: 512,
            pids: 128,
        }
    }
}

impl ResourceLimits {
    pub fn valid(&self) -> bool {
        (50..=1000).contains(&self.cpu_millicores)
            && (128..=1024).contains(&self.memory_mib)
            && (16..=128).contains(&self.pids)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDefinition {
    pub provider: String,
    pub role: String,
    pub model: String,
    pub instructions: String,
    pub sandbox: Sandbox,
    pub approval: Approval,
    pub max_turns: u16,
    pub wall_seconds: u32,
    pub approval_seconds: u32,
    #[serde(default)]
    pub soft_token_budget: Option<u64>,
    #[serde(default)]
    pub resources: ResourceLimits,
    #[serde(default)]
    pub required: BTreeSet<Capability>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentRevision {
    definition_id: Uuid,
    revision: u32,
    definition: AgentDefinition,
}

impl AgentRevision {
    pub fn publish(
        definition_id: Uuid,
        revision: u32,
        definition: AgentDefinition,
        registry: &ProviderRegistry,
        version: &str,
    ) -> Result<Self, ProviderError> {
        let provider = registry.get(&definition.provider)?;
        let mut requirements = definition.required.clone();
        requirements.extend([
            Capability::Lifecycle,
            Capability::TurnStart,
            Capability::TurnInterrupt,
            Capability::PermissionsVerify,
        ]);
        if definition.approval == Approval::Operator {
            requirements.insert(Capability::CommandApproval);
        }
        if definition.soft_token_budget.is_some() {
            requirements.insert(Capability::Usage);
        }
        provider.probe(version)?.require(&requirements)?;
        if definition_id.is_nil()
            || revision == 0
            || definition.role.trim().is_empty()
            || definition.role.len() > 120
            || definition.instructions.len() > 64 * 1024
            || !valid_model_id(&definition.model)
            || (definition.provider != "codex" && definition.model != "default")
            || !(1..=32).contains(&definition.max_turns)
            || !(1..=1800).contains(&definition.wall_seconds)
            || !(1..=300).contains(&definition.approval_seconds)
            || definition.approval_seconds > definition.wall_seconds
            || definition
                .soft_token_budget
                .is_some_and(|budget| !(1..=1_000_000).contains(&budget))
            || !definition.resources.valid()
        {
            return Err(ProviderError::InvalidPolicy);
        }
        Ok(Self {
            definition_id,
            revision,
            definition,
        })
    }

    pub fn definition(&self) -> &AgentDefinition {
        &self.definition
    }
}

pub fn valid_model_id(model: &str) -> bool {
    let mut bytes = model.bytes();
    model.len() <= 128
        && bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"-_.:/".contains(&byte))
}

#[derive(Clone, Debug)]
pub struct LaunchPlan {
    /// A profile provisioned by the trusted launcher, never a project override.
    pub expected_permission_profile: Option<String>,
    /// The trusted launcher proved the bound workspace and outer isolation for this connection.
    pub allow_worktree_read_approval: bool,
    pub version: String,
    pub cwd: String,
    /// `None` delegates model selection to the provider.
    pub model: Option<String>,
    pub sandbox: Sandbox,
    pub approval: Approval,
}

pub struct ProviderIo {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WireId {
    Number(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    Initialize,
    AccountRead,
    ThreadStart,
    ThreadRead { thread: String },
    ThreadResume { thread: String },
    TurnStart { thread: String, text: String },
    ReviewStart { thread: String, commit: String },
    TurnInterrupt { thread: String, turn: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Reply {
        id: i64,
        result: Result<Value, Value>,
    },
    TurnStarted {
        thread: String,
        turn: String,
    },
    TurnEnded {
        thread: String,
        turn: String,
        status: TurnStatus,
    },
    Output {
        thread: String,
        turn: String,
        item: String,
        delta: String,
    },
    ReviewOutput {
        thread: String,
        turn: String,
        text: String,
    },
    ToolSummary {
        thread: String,
        turn: String,
        item: String,
        kind: String,
        status: Option<String>,
        exit_code: Option<i64>,
    },
    Usage {
        thread: String,
        turn: String,
        usage: Value,
    },
    Request {
        id: WireId,
        method: String,
        allow_once: bool,
        params: Value,
    },
    RequestResolved {
        id: WireId,
        thread: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnStatus {
    Completed,
    Failed,
    ModelUnavailable,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestDecision {
    Decline,
    AllowOnce,
    Answers(std::collections::BTreeMap<String, String>),
}

pub trait ProviderConnection: Send {
    fn reply(&mut self, _id: &WireId, _decision: RequestDecision) -> Result<(), ProviderError> {
        Err(ProviderError::Unsupported)
    }
    fn send(&mut self, operation: Operation) -> Result<i64, ProviderError>;
    fn receive(&mut self, timeout: Duration) -> Result<Option<Event>, ProviderError>;
}

pub trait AgentProvider: Send + Sync {
    fn key(&self) -> &'static str;
    fn probe(&self, version: &str) -> Result<CapabilityReport, ProviderError>;
    fn connect(
        &self,
        endpoint: ProviderIo,
        plan: LaunchPlan,
    ) -> Result<Box<dyn ProviderConnection>, ProviderError>;
}

#[derive(Default)]
pub struct ProviderRegistry(HashMap<&'static str, Box<dyn AgentProvider>>);

impl ProviderRegistry {
    pub fn register(
        &mut self,
        provider: impl AgentProvider + 'static,
    ) -> Result<(), ProviderError> {
        match self.0.entry(provider.key()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Box::new(provider));
                Ok(())
            }
            std::collections::hash_map::Entry::Occupied(_) => Err(ProviderError::InvalidPolicy),
        }
    }

    pub fn get(&self, key: &str) -> Result<&dyn AgentProvider, ProviderError> {
        self.0
            .get(key)
            .map(Box::as_ref)
            .ok_or(ProviderError::Unsupported)
    }
}

/// An explicitly injected script. The daemon never registers this provider in production.
#[derive(Clone, Default)]
pub struct FakeProvider {
    script: Vec<(Operation, Vec<Event>)>,
}

impl FakeProvider {
    pub fn scripted(script: Vec<(Operation, Vec<Event>)>) -> Self {
        Self { script }
    }
}

impl AgentProvider for FakeProvider {
    fn key(&self) -> &'static str {
        "fake"
    }

    fn probe(&self, version: &str) -> Result<CapabilityReport, ProviderError> {
        if version != "fixture-v1" {
            return Err(ProviderError::Unsupported);
        }
        Ok(CapabilityReport {
            version: version.into(),
            capabilities: [
                Capability::Lifecycle,
                Capability::PermissionsVerify,
                Capability::ThreadRead,
                Capability::ThreadResume,
                Capability::TurnStart,
                Capability::TurnInterrupt,
                Capability::ReviewStart,
                Capability::CommandApproval,
                Capability::UserInput,
            ]
            .into_iter()
            .collect(),
        })
    }

    fn connect(
        &self,
        _endpoint: ProviderIo,
        plan: LaunchPlan,
    ) -> Result<Box<dyn ProviderConnection>, ProviderError> {
        self.probe(&plan.version)?;
        Ok(Box::new(FakeConnection {
            script: self.script.clone().into(),
            next_id: 1,
            events: VecDeque::new(),
        }))
    }
}

struct FakeConnection {
    script: VecDeque<(Operation, Vec<Event>)>,
    next_id: i64,
    events: VecDeque<Event>,
}

impl ProviderConnection for FakeConnection {
    fn send(&mut self, operation: Operation) -> Result<i64, ProviderError> {
        if !self
            .script
            .front()
            .is_some_and(|(expected, _)| *expected == operation)
        {
            return Err(ProviderError::Protocol("unexpected fixture command".into()));
        }
        let (_, events) = self.script.pop_front().unwrap();
        let id = self.next_id;
        self.next_id += 1;
        self.events
            .extend(events.into_iter().map(|event| match event {
                Event::Reply { result, .. } => Event::Reply { id, result },
                other => other,
            }));
        Ok(id)
    }

    fn receive(&mut self, _timeout: Duration) -> Result<Option<Event>, ProviderError> {
        Ok(self.events.pop_front())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_revision_and_missing_capabilities() {
        let mut registry = ProviderRegistry::default();
        registry.register(FakeProvider::default()).unwrap();
        assert!(registry.register(FakeProvider::default()).is_err());
        assert!(registry.get("claude").is_err());
        let mut definition = AgentDefinition {
            provider: "fake".into(),
            role: "worker".into(),
            model: "default".into(),
            instructions: "fixture".into(),
            sandbox: Sandbox::ReadOnly,
            approval: Approval::Deny,
            max_turns: 2,
            wall_seconds: 60,
            approval_seconds: 30,
            soft_token_budget: None,
            resources: ResourceLimits::default(),
            required: BTreeSet::new(),
        };
        let published = AgentRevision::publish(
            Uuid::new_v4(),
            1,
            definition.clone(),
            &registry,
            "fixture-v1",
        )
        .unwrap();
        let mut invalid = definition.clone();
        invalid.resources.cpu_millicores = 0;
        assert!(
            AgentRevision::publish(Uuid::new_v4(), 1, invalid, &registry, "fixture-v1").is_err()
        );
        definition.required.insert(Capability::Usage);
        assert!(
            AgentRevision::publish(Uuid::new_v4(), 2, definition, &registry, "fixture-v1").is_err()
        );
        assert_eq!(published.definition().instructions, "fixture");
    }
}
