//! Versioned workflow input, deterministic compilation, and pure data bindings.

use crate::provider::{AgentDefinition, Approval, ResourceLimits, Sandbox};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MAX_SOURCE: usize = 256 * 1024;
const MAX_TEXT: usize = 64 * 1024;

pub fn valid_key(value: &str) -> bool {
    let mut bytes = value.bytes();
    value.len() <= 48
        && bytes.next().is_some_and(|byte| byte.is_ascii_lowercase())
        && bytes
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

fn parse<T: serde::de::DeserializeOwned>(source: &str) -> Result<T> {
    ensure!(
        source.len() <= MAX_SOURCE,
        "invalid_params: TOML source exceeds 256 KiB"
    );
    toml::from_str(source).map_err(|error| anyhow::anyhow!("invalid_params: {error}"))
}

fn header(schema: u32, key: &str, name: &str) -> Result<()> {
    ensure!(schema == 1, "unsupported schema version {schema}");
    ensure!(valid_key(key), "invalid definition key");
    ensure!(
        !name.trim().is_empty() && name.chars().count() <= 120,
        "invalid definition name"
    );
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSource {
    schema: u32,
    pub key: String,
    pub name: String,
    provider: String,
    role: String,
    instructions: String,
    #[serde(default)]
    model: AgentModel,
    #[serde(default)]
    permissions: AgentPermissions,
    #[serde(default)]
    execution: AgentExecution,
    #[serde(default)]
    limits: AgentLimits,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentModel {
    name: String,
    reasoning_effort: Option<String>,
}

impl Default for AgentModel {
    fn default() -> Self {
        Self {
            name: "default".into(),
            reasoning_effort: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentPermissions {
    sandbox: Sandbox,
    approval: Approval,
    network: String,
    tool_policy: String,
}

impl Default for AgentPermissions {
    fn default() -> Self {
        Self {
            sandbox: Sandbox::ReadOnly,
            approval: Approval::Deny,
            network: "off".into(),
            tool_policy: "codex-standard".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentExecution {
    interaction: String,
    max_turns: u16,
    completion: String,
    retry_class: String,
}

impl Default for AgentExecution {
    fn default() -> Self {
        Self {
            interaction: "none".into(),
            max_turns: 1,
            completion: "first_success".into(),
            retry_class: "safe_preflight".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentLimits {
    wall_seconds: u32,
    approval_seconds: u32,
    memory_mib: u32,
    cpu_millicores: u32,
    max_processes: u32,
    max_log_bytes: Option<u64>,
    max_tokens: Option<u64>,
}

impl Default for AgentLimits {
    fn default() -> Self {
        let resources = ResourceLimits::default();
        Self {
            wall_seconds: 180,
            approval_seconds: 60,
            memory_mib: resources.memory_mib,
            cpu_millicores: resources.cpu_millicores,
            max_processes: resources.pids,
            max_log_bytes: None,
            max_tokens: None,
        }
    }
}

impl AgentSource {
    pub fn parse(source: &str) -> Result<Self> {
        let agent: Self = parse(source)?;
        header(agent.schema, &agent.key, &agent.name)?;
        Ok(agent)
    }

    pub fn definition(&self) -> Result<AgentDefinition> {
        let policy = &self.permissions;
        let execution = &self.execution;
        let limits = &self.limits;
        ensure!(
            policy.network == "off" && policy.tool_policy == "codex-standard",
            "permissions: unapproved network or tool policy"
        );
        ensure!(
            (execution.interaction == "none"
                && execution.completion == "first_success"
                && execution.max_turns == 1
                && policy.approval == Approval::Deny)
                || (execution.interaction == "operator"
                    && matches!(
                        execution.completion.as_str(),
                        "first_success" | "operator_finish"
                    )
                    && (execution.completion == "first_success") == (execution.max_turns == 1)),
            "execution: interaction and completion do not match the Runner turn policy"
        );
        ensure!(
            execution.retry_class == "safe_preflight",
            "execution.retry_class: unsupported"
        );
        // The Runner currently owns the logging cap and reasoning configuration.
        ensure!(
            self.model.reasoning_effort.is_none(),
            "model.reasoning_effort: unsupported by the current Runner"
        );
        ensure!(
            limits.max_log_bytes.is_none(),
            "limits.max_log_bytes: the service owns log retention"
        );
        Ok(AgentDefinition {
            provider: self.provider.clone(),
            role: self.role.clone(),
            model: self.model.name.clone(),
            instructions: self.instructions.clone(),
            sandbox: policy.sandbox,
            approval: policy.approval,
            max_turns: execution.max_turns,
            wall_seconds: limits.wall_seconds,
            approval_seconds: limits.approval_seconds,
            soft_token_budget: limits.max_tokens,
            resources: ResourceLimits {
                cpu_millicores: limits.cpu_millicores,
                memory_mib: limits.memory_mib,
                pids: limits.max_processes,
            },
            required: BTreeSet::new(),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Agent,
    Check,
    Review,
    Gate,
    Integrate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Workspace {
    None,
    TaskWrite,
    BranchWrite,
    SnapshotRead,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    #[default]
    StopDependents,
    CancelRemaining,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    OperatorApproval,
    ReviewApproval,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    String,
    Bool,
    Int,
    Artifact,
    Snapshot,
    GitCommit,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Scalar {
    Text(String),
    Bool(bool),
    Int(i64),
}

impl Scalar {
    pub fn kind(&self) -> ValueType {
        match self {
            Self::Text(_) => ValueType::String,
            Self::Bool(_) => ValueType::Bool,
            Self::Int(_) => ValueType::Int,
        }
    }

    fn bounded(&self) -> bool {
        !matches!(self, Self::Text(value) if value.len() > MAX_TEXT)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(rename = "type")]
    pub kind: ValueType,
    #[serde(default)]
    pub required: bool,
    pub default: Option<Scalar>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    #[serde(rename = "type")]
    pub kind: ValueType,
    pub source: String,
    #[serde(default = "required")]
    pub required: bool,
}

fn required() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub value: Option<Scalar>,
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    pub default: Option<Scalar>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Retry {
    pub max_attempts: u32,
    pub base_seconds: u32,
    pub max_seconds: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub kind: Kind,
    pub workspace: Workspace,
    pub agent: Option<String>,
    pub prompt: Option<String>,
    pub check: Option<String>,
    pub gate: Option<Gate>,
    pub timeout_seconds: Option<u32>,
    pub retry: Option<Retry>,
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub allow_skipped: Vec<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Binding>,
    #[serde(default)]
    pub outputs: BTreeMap<String, Output>,
    pub when: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowSource {
    schema: u32,
    key: String,
    name: String,
    #[serde(default)]
    failure: Failure,
    #[serde(default = "parallelism")]
    max_parallel: u32,
    soft_token_budget: Option<u64>,
    resources: Option<crate::provider::ResourceLimits>,
    #[serde(default)]
    inputs: BTreeMap<String, Input>,
    nodes: Vec<Node>,
}

fn parallelism() -> u32 {
    2
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PinnedAgent {
    pub revision_id: Uuid,
    pub definition: AgentDefinition,
    pub review_inline: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CompiledNode {
    pub node: Node,
    pub agent: Option<PinnedAgent>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Workflow {
    pub schema: u32,
    pub compiler_version: u32,
    pub key: String,
    pub name: String,
    pub failure: Failure,
    pub max_parallel: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft_token_budget: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<crate::provider::ResourceLimits>,
    pub inputs: BTreeMap<String, Input>,
    /// Deterministic topological order with ties sorted by node key.
    pub nodes: Vec<CompiledNode>,
}

fn scalar_type(kind: ValueType) -> bool {
    matches!(kind, ValueType::String | ValueType::Bool | ValueType::Int)
}

struct References<'a> {
    inputs: &'a BTreeMap<String, Input>,
    nodes: &'a BTreeMap<String, Node>,
    ancestors: &'a BTreeSet<String>,
    guaranteed: &'a BTreeSet<String>,
}

impl References<'_> {
    fn binding(&self, binding: &Binding) -> Result<ValueType> {
        let (kind, possibly_missing) = match (&binding.value, &binding.reference) {
            (Some(value), None) => {
                ensure!(
                    binding.default.is_none() && value.bounded(),
                    "invalid literal"
                );
                (value.kind(), false)
            }
            (None, Some(reference)) => match reference.split('.').collect::<Vec<_>>().as_slice() {
                ["inputs", key] => (
                    self.inputs
                        .get(*key)
                        .context("undeclared workflow input")?
                        .kind,
                    false,
                ),
                ["nodes", node, "outputs", name] => {
                    ensure!(
                        self.ancestors.contains(*node),
                        "output reference must name an ancestor"
                    );
                    let output = self.nodes[*node]
                        .outputs
                        .get(*name)
                        .context("undeclared ancestor output")?;
                    (
                        output.kind,
                        !output.required || !self.guaranteed.contains(*node),
                    )
                }
                _ => bail!("invalid binding reference"),
            },
            _ => bail!("binding requires exactly one ref or value"),
        };
        if let Some(value) = &binding.default {
            ensure!(
                value.kind() == kind && value.bounded(),
                "invalid binding default"
            );
        } else {
            ensure!(
                !possibly_missing,
                "possibly absent output requires a scalar default"
            );
        }
        Ok(kind)
    }

    fn predicate(&self, expression: &serde_json::Value, depth: u8) -> Result<()> {
        ensure!(depth <= 8, "condition too deeply nested");
        let object = expression
            .as_object()
            .context("condition must be a table")?;
        ensure!(object.len() == 1, "condition must contain one operator");
        let (operator, value) = object.iter().next().context("missing condition operator")?;
        if operator == "not" {
            return self.predicate(value, depth + 1);
        }
        let values = value
            .as_array()
            .context("condition operands must be an array")?;
        if matches!(operator.as_str(), "all" | "any") {
            ensure!(!values.is_empty(), "empty boolean expression");
            for value in values {
                self.predicate(value, depth + 1)?;
            }
            return Ok(());
        }
        ensure!(values.len() == 2, "comparison requires two operands");
        let left = self.binding(&serde_json::from_value(values[0].clone())?)?;
        let right = self.binding(&serde_json::from_value(values[1].clone())?)?;
        ensure!(
            left == right && scalar_type(left),
            "comparison requires matching scalar types"
        );
        match operator.as_str() {
            "eq" | "ne" => Ok(()),
            "lt" | "le" | "gt" | "ge" if left == ValueType::Int => Ok(()),
            _ => bail!("unsupported comparison operator or operand type"),
        }
    }
}

pub fn compile(
    source: &str,
    resolve_agent: impl Fn(&str, u32) -> Result<PinnedAgent>,
    trusted_check: impl Fn(&str) -> bool,
) -> Result<Workflow> {
    let raw: WorkflowSource = parse(source)?;
    header(raw.schema, &raw.key, &raw.name)?;
    ensure!(
        (1..=2).contains(&raw.max_parallel),
        "max_parallel exceeds project capacity"
    );
    ensure!(
        (1..=64).contains(&raw.nodes.len()),
        "workflow must contain 1–64 nodes"
    );
    ensure!(raw.inputs.len() <= 64, "at most 64 root inputs");
    for (key, input) in &raw.inputs {
        ensure!(
            valid_key(key) && scalar_type(input.kind),
            "inputs.{key}: invalid input"
        );
        ensure!(
            input.required || input.default.is_some(),
            "inputs.{key}: default required"
        );
        if let Some(value) = &input.default {
            ensure!(
                value.kind() == input.kind && value.bounded(),
                "inputs.{key}: invalid default"
            );
        }
    }
    let mut nodes = BTreeMap::new();
    for node in raw.nodes {
        ensure!(valid_key(&node.id), "invalid node id {}", node.id);
        ensure!(!nodes.contains_key(&node.id), "duplicate node {}", node.id);
        nodes.insert(node.id.clone(), node);
    }
    ensure!(
        nodes.values().map(|node| node.needs.len()).sum::<usize>() <= 256,
        "too many edges"
    );
    let mut pending = BTreeMap::new();
    for (id, node) in &nodes {
        let dependencies: BTreeSet<_> = node.needs.iter().cloned().collect();
        ensure!(
            dependencies.len() == node.needs.len(),
            "nodes.{id}.needs: duplicate dependency"
        );
        for parent in &dependencies {
            ensure!(
                nodes.contains_key(parent),
                "nodes.{id}.needs: unknown node {parent}"
            );
        }
        let allowed: BTreeSet<_> = node.allow_skipped.iter().cloned().collect();
        ensure!(
            allowed.len() == node.allow_skipped.len() && allowed.is_subset(&dependencies),
            "nodes.{id}.allow_skipped: must be unique immediate dependencies"
        );
        pending.insert(id.clone(), dependencies);
    }
    let mut ancestors: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut guaranteed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut ordered = Vec::with_capacity(nodes.len());
    let mut primary_writers = Vec::new();
    while !pending.is_empty() {
        let key = pending
            .iter()
            .find(|(_, deps)| deps.is_empty())
            .map(|(key, _)| key.clone())
            .with_context(|| {
                format!(
                    "dependency cycle involving {}",
                    pending.keys().cloned().collect::<Vec<_>>().join(", ")
                )
            })?;
        pending.remove(&key);
        for deps in pending.values_mut() {
            deps.remove(&key);
        }
        let node = &nodes[&key];
        let parents: BTreeSet<_> = node
            .needs
            .iter()
            .flat_map(|id| std::iter::once(id.clone()).chain(ancestors[id].iter().cloned()))
            .collect();
        let required_parents: BTreeSet<_> = node
            .needs
            .iter()
            .filter(|id| !node.allow_skipped.contains(id))
            .flat_map(|id| std::iter::once(id.clone()).chain(guaranteed[id].iter().cloned()))
            .collect();
        let refs = References {
            inputs: &raw.inputs,
            nodes: &nodes,
            ancestors: &parents,
            guaranteed: &required_parents,
        };
        let agent = validate_node(node, &refs, &resolve_agent, &trusted_check)
            .map_err(|error| anyhow::anyhow!("nodes.{key}: {error:#}"))?;
        if node.workspace == Workspace::TaskWrite {
            ensure!(
                primary_writers.iter().all(|id| parents.contains(id)),
                "nodes.{key}: independent task_write nodes share the primary worktree"
            );
            primary_writers.push(key.clone());
        }
        guaranteed.insert(key.clone(), required_parents);
        ancestors.insert(key, parents);
        ordered.push(CompiledNode {
            node: node.clone(),
            agent,
        });
    }
    ensure!(
        raw.soft_token_budget
            .is_none_or(|budget| (1..=100_000_000).contains(&budget)),
        "soft_token_budget must be between 1 and 100000000"
    );
    if let Some(resources) = &raw.resources {
        ensure!(
            (50..=1000 * raw.max_parallel).contains(&resources.cpu_millicores)
                && (128..=1024 * raw.max_parallel).contains(&resources.memory_mib)
                && (16..=128 * raw.max_parallel).contains(&resources.pids),
            "resources: Execution budget exceeds the allowed capacity"
        );
        for entry in &ordered {
            if let Some(agent) = &entry.agent {
                let needs = &agent.definition.resources;
                ensure!(
                    needs.cpu_millicores <= resources.cpu_millicores
                        && needs.memory_mib <= resources.memory_mib
                        && needs.pids <= resources.pids,
                    "nodes.{}: Agent resources cannot fit the Execution budget",
                    entry.node.id
                );
            }
        }
    }
    Ok(Workflow {
        schema: raw.schema,
        compiler_version: 1,
        key: raw.key,
        name: raw.name,
        failure: raw.failure,
        max_parallel: raw.max_parallel,
        soft_token_budget: raw.soft_token_budget,
        resources: raw.resources,
        inputs: raw.inputs,
        nodes: ordered,
    })
}

fn validate_node(
    node: &Node,
    refs: &References<'_>,
    resolve_agent: &impl Fn(&str, u32) -> Result<PinnedAgent>,
    trusted_check: &impl Fn(&str) -> bool,
) -> Result<Option<PinnedAgent>> {
    use Kind::*;
    ensure!(
        node.inputs.len() <= 64 && node.outputs.len() <= 16,
        "too many bindings or outputs"
    );
    ensure!(
        node.timeout_seconds
            .is_none_or(|seconds| (1..=1800).contains(&seconds)),
        "invalid timeout_seconds"
    );
    if let Some(retry) = &node.retry {
        ensure!(
            node.kind != Gate
                && (1..=3).contains(&retry.max_attempts)
                && retry.base_seconds > 0
                && retry.base_seconds <= retry.max_seconds
                && retry.max_seconds <= 1800,
            "invalid retry policy"
        );
    }
    ensure!(
        matches!(node.kind, Agent | Review) == node.agent.is_some()
            && (node.kind == Agent) == node.prompt.is_some()
            && (node.kind == Check) == node.check.is_some()
            && (node.kind == Gate) == node.gate.is_some(),
        "missing or unexpected kind-specific fields"
    );
    let mut inputs = BTreeMap::new();
    for (key, binding) in &node.inputs {
        ensure!(valid_key(key), "invalid input alias {key}");
        inputs.insert(
            key.as_str(),
            refs.binding(binding)
                .with_context(|| format!("inputs.{key}"))?,
        );
    }
    for (key, output) in &node.outputs {
        ensure!(valid_key(key), "invalid output alias {key}");
        let valid = match output.source.split('.').collect::<Vec<_>>().as_slice() {
            ["result", alias] => {
                valid_key(alias)
                    && scalar_type(output.kind)
                    && matches!(node.kind, Agent | Check | Review)
            }
            ["file", alias] => {
                valid_key(alias) && output.kind == ValueType::Artifact && node.kind == Check
            }
            ["managed", "snapshot"] => {
                output.kind == ValueType::Snapshot
                    && matches!(
                        node.workspace,
                        Workspace::TaskWrite | Workspace::BranchWrite
                    )
            }
            ["managed", "commit"] => {
                output.kind == ValueType::GitCommit && node.workspace == Workspace::BranchWrite
            }
            _ => false,
        };
        ensure!(valid, "outputs.{key}: unsupported output source or type");
    }
    if let Some(condition) = &node.when {
        refs.predicate(condition, 1).context("when")?;
    }
    match node.kind {
        Agent => {
            ensure!(
                node.workspace != Workspace::None,
                "agent requires a worktree policy"
            );
            render_template(node.prompt.as_deref().unwrap_or_default(), |key| {
                if let Some(key) = key.strip_prefix("inputs.") {
                    ensure!(
                        refs.inputs.contains_key(key),
                        "undeclared prompt input {key}"
                    );
                } else if let Some(key) = key.strip_prefix("node_inputs.") {
                    ensure!(
                        inputs.get(key).is_some_and(|kind| scalar_type(*kind)),
                        "invalid scalar prompt input {key}"
                    );
                } else {
                    bail!("invalid prompt reference {key}");
                }
                Ok(String::new())
            })?;
        }
        Check | Review => {
            ensure!(
                node.workspace == Workspace::SnapshotRead
                    && inputs.get("snapshot") == Some(&ValueType::Snapshot),
                "read-only snapshot input required"
            );
            if let Some(key) = &node.check {
                ensure!(
                    valid_key(key) && trusted_check(key),
                    "check recipe is not approved"
                );
            }
        }
        Integrate => ensure!(
            node.workspace == Workspace::BranchWrite
                && !inputs.is_empty()
                && inputs.values().all(|kind| *kind == ValueType::GitCommit),
            "integration requires pinned commit inputs"
        ),
        Gate => {
            ensure!(
                node.workspace == Workspace::None && node.outputs.is_empty(),
                "gate cannot own a workspace or outputs"
            );
            if node.gate == Some(self::Gate::ReviewApproval) {
                ensure!(
                    inputs.get("snapshot") == Some(&ValueType::Snapshot)
                        && node.needs.iter().any(|id| {
                            let reviewer = &refs.nodes[id];
                            reviewer.kind == Review
                                && !node.allow_skipped.contains(id)
                                && reviewer
                                    .inputs
                                    .get("snapshot")
                                    .and_then(|input| input.reference.as_ref())
                                    == node.inputs["snapshot"].reference.as_ref()
                        }),
                    "review gate requires a successful reviewer for the same snapshot"
                );
            }
        }
    }
    let Some(reference) = &node.agent else {
        return Ok(None);
    };
    let (key, version) = reference
        .split_once('@')
        .context("agent requires key@version")?;
    let version: u32 = version.parse().context("invalid Agent version")?;
    ensure!(valid_key(key) && version > 0, "invalid Agent reference");
    let pinned = resolve_agent(key, version)?;
    let definition = &pinned.definition;
    ensure!(
        !matches!(definition.role.as_str(), "planner" | "tester" | "reviewer")
            || definition.sandbox == Sandbox::ReadOnly,
        "reserved role requires read-only permissions"
    );
    ensure!(
        !pinned.revision_id.is_nil() && definition.resources.valid(),
        "invalid Agent resources"
    );
    ensure!(
        node.timeout_seconds
            .is_none_or(|seconds| seconds <= definition.wall_seconds),
        "timeout exceeds Agent policy"
    );
    let expected = if node.workspace == Workspace::SnapshotRead {
        Sandbox::ReadOnly
    } else {
        Sandbox::Workspace
    };
    ensure!(
        definition.sandbox == expected,
        "Agent sandbox does not match workspace policy"
    );
    if node.kind == Review {
        ensure!(
            pinned.review_inline
                && definition.max_turns == 1
                && definition.approval == Approval::Deny,
            "Agent lacks the required read-only inline review policy"
        );
    }
    Ok(Some(pinned))
}

pub fn render_template(
    template: &str,
    mut resolve: impl FnMut(&str) -> Result<String>,
) -> Result<String> {
    let mut remainder = template;
    let mut rendered = String::new();
    while let Some((prefix, expression)) = remainder.split_once("{{") {
        ensure!(
            !prefix.contains("}}"),
            "unmatched prompt template delimiter"
        );
        let (key, tail) = expression
            .split_once("}}")
            .context("unclosed prompt template")?;
        rendered.push_str(prefix);
        rendered.push_str(&resolve(key.trim())?);
        ensure!(rendered.len() <= MAX_TEXT, "rendered prompt too long");
        remainder = tail;
    }
    ensure!(
        !remainder.contains("}}"),
        "unmatched prompt template delimiter"
    );
    rendered.push_str(remainder);
    ensure!(
        !template.trim().is_empty() && rendered.len() <= MAX_TEXT,
        "empty or oversized prompt"
    );
    Ok(rendered)
}

impl Workflow {
    pub fn freeze_inputs(
        &self,
        supplied: BTreeMap<String, Scalar>,
    ) -> Result<BTreeMap<String, Scalar>> {
        for key in supplied.keys() {
            ensure!(self.inputs.contains_key(key), "inputs.{key}: undeclared");
        }
        self.inputs
            .iter()
            .map(|(key, input)| {
                let value = supplied
                    .get(key)
                    .or(input.default.as_ref())
                    .with_context(|| format!("inputs.{key}: required"))?;
                ensure!(
                    value.kind() == input.kind
                        && value.bounded()
                        && !(input.required
                            && matches!(value, Scalar::Text(value) if value.trim().is_empty())),
                    "inputs.{key}: invalid input value"
                );
                Ok((key.clone(), value.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAPH: &str = r#"
schema = 1
key = "review_flow"
name = "Review example"

[inputs.spec]
type = "string"
required = true
[inputs.run_tests]
type = "bool"
default = true

[[nodes]]
id = "accept"
kind = "gate"
needs = ["test", "review"]
allow_skipped = ["test"]
workspace = "none"
gate = "review_approval"
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }

[[nodes]]
id = "implement"
kind = "agent"
agent = "implementer@1"
workspace = "task_write"
timeout_seconds = 60
prompt = "Implement {{ inputs.spec }}"
[nodes.outputs.snapshot]
type = "snapshot"
source = "managed.snapshot"

[[nodes]]
id = "review"
kind = "review"
needs = ["implement"]
agent = "reviewer@1"
workspace = "snapshot_read"
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }

[[nodes]]
id = "test"
kind = "check"
needs = ["implement"]
workspace = "snapshot_read"
check = "project-tests"
when = { eq = [{ ref = "inputs.run_tests" }, { value = true }] }
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }
"#;

    fn graph(source: &str, review: bool) -> Result<Workflow> {
        compile(
            source,
            |key, version| {
                ensure!(version == 1, "unknown revision");
                let sandbox = if key == "reviewer" {
                    Sandbox::ReadOnly
                } else {
                    Sandbox::Workspace
                };
                Ok(PinnedAgent {
                    revision_id: Uuid::from_u128(if key == "reviewer" { 1 } else { 2 }),
                    definition: AgentDefinition {
                        provider: "codex".into(),
                        role: key.into(),
                        model: "default".into(),
                        instructions: String::new(),
                        sandbox,
                        approval: Approval::Deny,
                        max_turns: 1,
                        wall_seconds: 120,
                        approval_seconds: 30,
                        resources: ResourceLimits::default(),
                        required: BTreeSet::new(),
                        soft_token_budget: None,
                    },
                    review_inline: review,
                })
            },
            |key| key == "project-tests",
        )
    }

    #[test]
    fn deterministically_pins_roles_and_typed_inputs() {
        let compiled = graph(GRAPH, true).unwrap();
        let order: Vec<_> = compiled
            .nodes
            .iter()
            .map(|node| node.node.id.as_str())
            .collect();
        assert_eq!(order, ["implement", "review", "test", "accept"]);
        assert_eq!(
            compiled.nodes[1].agent.as_ref().unwrap().revision_id,
            Uuid::from_u128(1)
        );
        let inputs = compiled
            .freeze_inputs(BTreeMap::from([(
                "spec".into(),
                Scalar::Text("{{ inputs.secret }}".into()),
            )]))
            .unwrap();
        assert_eq!(inputs["run_tests"], Scalar::Bool(true));
        let representation = serde_json::to_string(&compiled).unwrap();
        assert_eq!(
            serde_json::to_string(&graph(GRAPH, true).unwrap()).unwrap(),
            representation
        );
        assert_eq!(
            render_template("{{ inputs.spec }}", |_| Ok("{{ caller }}".into())).unwrap(),
            "{{ caller }}"
        );
    }

    #[test]
    fn rejects_invalid_graphs_and_elevated_policy() {
        for (search, replacement, reason) in [
            ("schema = 1", "schema = 2", "unsupported schema"),
            ("id = \"test\"", "id = \"review\"", "duplicate node"),
            (
                "needs = [\"test\", \"review\"]",
                "needs = [\"missing\", \"review\"]",
                "unknown node",
            ),
            (
                "agent = \"implementer@1\"",
                "needs = [\"accept\"]\nagent = \"implementer@1\"",
                "dependency cycle",
            ),
            (
                "check = \"project-tests\"",
                "check = \"anything\"",
                "recipe is not approved",
            ),
            (
                "timeout_seconds = 60",
                "timeout_seconds = 121",
                "timeout exceeds",
            ),
            (
                "agent = \"reviewer@1\"",
                "agent = \"implementer@1\"",
                "sandbox does not match",
            ),
            ("managed.snapshot", "file./etc/shadow", "unsupported output"),
            (
                "{{ inputs.spec }}",
                "{{ inputs.credentials }}",
                "undeclared prompt input",
            ),
            ("kind = \"check\"", "kind = \"shell\"", "line"),
            (
                "ref = \"inputs.run_tests\"",
                "ref = \"nodes.accept.outputs.snapshot\"",
                "must name an ancestor",
            ),
        ] {
            let error = graph(&GRAPH.replacen(search, replacement, 1), true)
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{error}: expected {reason}");
        }
        assert!(
            graph(GRAPH, false)
                .unwrap_err()
                .to_string()
                .contains("inline review")
        );
    }
}
