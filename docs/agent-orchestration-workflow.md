# wmcterm Workflow DSL 与执行语义

版本 1 使用 TOML 与 Serde。P2 采用内置单节点模板验证完整后台执行闭环；P3 引入快照与人工代码审查；P4 开放用户 DSL、条件、并行和汇合。已有 `.wmcterm.toml` 工作区配置继续独立读取。以下字段及语义均为拟建契约。

Linux 目录层已实现 Workflow TOML 校验、发布、查询、撤销和 `agent_gate` 模板。校验以项目内健康的精确 Agent 版本和 Provider 能力为输入。Agent TOML 导入映射到已有 Agent Revision 及 Runtime 配额。`reasoning_effort` 和按定义设置日志容量当前返回字段诊断。受信检查配方目录和对应执行能力仍待集成。

## 1. 文件与版本

流程定义在 `.wmcterm/workflows/<key>.toml`。Agent 定义可在 `.wmcterm/agents/<key>.toml` 导入。用户通过 CLI/GUI 预览、校验与显式发布，仓库文件变更自动提示可更新版本。用源 UTF-8 字节计算摘要，保存来源 commit 或显式本地来源和编译器版本。实际执行锚定精确 workflow revision 与 Agent revision；执行快照包含有效策略及基准 OID。源文件可继续编辑，配置有效版本和已运行版本可追溯。权限撤销可冻结旧版本的新派发。

## 2. Agent TOML Schema

```toml
schema = 1
key = "implementer"
name = "实施"
provider = "codex"
role = "implementer"
instructions = "在已分配目录中实现需求，报告测试结果及需要人工确认的变更。"

[model]
name = "default"
reasoning_effort = "medium"

[permissions]
sandbox = "workspace"
approval = "operator"
network = "off"
tool_policy = "codex-standard"

[execution]
interaction = "operator"
max_turns = 3
completion = "operator_finish"
retry_class = "safe_preflight"

[limits]
wall_seconds = 1800
approval_seconds = 300
memory_mib = 2048
cpu_millicores = 2000
max_processes = 32
max_log_bytes = 8388608
```

根字段 `schema,key,name,provider,role,instructions` 必填。key 用 `[a-z][a-z0-9_-]{0,47}`，可见名称最多 120 字符，instructions 最多 64 KiB。可选 `model`、`permissions`、`execution`、`limits` 取严格默认值，未知字段拒绝。模型标识为 provider 支持值或 `default`，reasoning effort 由 provider 能力枚举；sandbox 为 `read_only|workspace`，approval 为 `operator|deny`，network 为 `off`（首发唯一工具网络模式）。未给定 permissions 时使用 `read_only/deny/off` 和服务配置的最小工具集。tool policy 为本机可信 profile key。execution 默认单 turn、有界时间、`interaction=none`、`completion=first_success`、`retry_class=safe_preflight`。`operator_finish` 需 interaction=operator 并保留运行至操作者确认结束。limits 输入正整数且受项目/服务上限约束，可选 `max_tokens`。与服务上限冲突时在发布/派发给出具体字段错误。权限意图在编译时验证，在派发时按当前强制约束再次验证。

## 3. Workflow TOML Schema

```toml
schema = 1
key = "implementation"
name = "实现与验收"
failure = "stop_dependents"

[inputs.spec]
type = "string"
required = true

[inputs.run_tests]
type = "bool"
default = true

[[nodes]]
id = "implement"
kind = "agent"
agent = "implementer@1"
workspace = "task_write"
prompt = "实现任务：{{ inputs.spec }}"
[nodes.outputs.summary]
type = "string"
source = "result.summary"
required = true
[nodes.outputs.snapshot]
type = "snapshot"
source = "managed.snapshot"
required = true

[[nodes]]
id = "test"
kind = "check"
needs = ["implement"]
when = { eq = [{ ref = "inputs.run_tests" }, { value = true }] }
workspace = "snapshot_read"
check = "project-tests"
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }

[[nodes]]
id = "review"
kind = "review"
needs = ["implement"]
agent = "reviewer@1"
workspace = "snapshot_read"
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }

[[nodes]]
id = "accept"
kind = "gate"
needs = ["implement", "test", "review"]
allow_skipped = ["test"]
workspace = "none"
gate = "review_approval"
[nodes.inputs]
snapshot = { ref = "nodes.implement.outputs.snapshot" }
```

| 位置 | 类型、默认与验证 |
| --- | --- |
| 根 | `schema=1`、`key`、`name` 必填，`failure=stop_dependents` 默认或 `cancel_remaining`。可选 `max_parallel` 默认 2，受项目上限约束。根 `inputs` 与 `nodes` 是输入声明表和节点数组 |
| 根输入 | 类型为 `string\|bool\|int`，`required` 默认 false。非必需输入必须有同类型 default。字符串默认上限 64 KiB，整数为 i64。未知输入、类型不符、空必要值在提交时报错 |
| 节点公共字段 | `id,kind,workspace` 必填。可选 `needs,allow_skipped,when,timeout_seconds,retry,inputs,outputs`；默认无依赖、必需成功、条件 true。重复边、未知字段和未定义的 ID 均拒绝 |
| `agent` | `agent=<key>@<positive_version>`、`prompt` 必填。接受 `task_write\|branch_write\|snapshot_read`。template 允许 `{{ inputs.<key> }}` 引用声明的根值或 `{{ node_inputs.<key> }}` 引用绑定的标量；不做递归插值、shell 展开或路径解引用 |
| `check` | `check` 引用服务/项目已批准的固定 argv 配方。以 snapshot 为输入，在隔离复制目录或私有写 scratch 中运行；源快照只读。通过需进程退出码 0 及配方定义的产物约束，禁 DSL 内 shell 命令 |
| `review` | 需要 `agent`、名为 snapshot 的不可变输入及 `snapshot_read`，要求 provider `review.inline`。结果为建议；人审通过由 gate 处理 |
| `gate` | `gate=operator_approval\|review_approval`，必须 `workspace=none`，review gate 需要 snapshot 与成功 reviewer 前序；可设有界审批期限 `timeout_seconds`。gate 本身不占 provider 槽。超时进入 blocked，操作员可取消或重跑 |
| `integrate` | `workspace=branch_write`，输入为明确 `git_commit` 产物的 bindings，以声明字段顺序规则（按 key 排序）应用。冲突进入 blocked，下一次执行使用明确的新输入 |
| 绑定 | `{value=<scalar>}` 或 `{ref="inputs.x"}`、`{ref="nodes.X.outputs.Y"}` 二选一。后者必须是祖先声明输出。祖先可能 skip 或输出非必需时，消费方需声明同类型 scalar default，或保留必需成功/必需产出依赖；Artifact 类无法用字面值伪造 |
| 输出 | `{type,source,required}`。类型为 `string\|bool\|int\|artifact\|snapshot\|git_commit`，required 默认 true。source 支持 `result.<key>`、`file.<artifact_alias>`、`managed.snapshot`、`managed.commit`。后两者由平台生产并验证，指定 file 产物由受信配方绑定受限相对路径 |
| 重试 | 可选表 `retry={max_attempts=2, base_seconds=10, max_seconds=300}`；默认至多 3 次，需满足 replay 分类和证据。gate 不自动重试。墙钟期限、总节点数与并发数由服务硬限制 |
| 限制 | 建议初始最大定义 256 KiB、64 Nodes、256 Edges、每个表达式深度 8、每节点 16 产物。编译失败报告 path、行列、节点 ID 与错误类型 |

工作区模式 `task_write` 复用批次主 worktree，静态编译拒绝可能并行的两个 `task_write` 节点，运行时再依赖写认领；`branch_write` 每个此类节点分配独立目录，重试沿用已查证的现场。快照与下游 check/review 通过 immutable artifact 传值。该 DSL 的节点作用域不访问凭据、环境变量、任意文件或网络。

### 条件与传播

`when` 语法为内联 TOML 表。针对同类型标量支持 `eq/ne`，针对整数支持 `lt/le/gt/ge`，针对布尔支持 `all/any/not`；谓词只有一个运算符。二元比较接收两个绑定操作数，`all/any` 接收非空谓词数组，`not` 接收一个谓词。条件在所有前序兑现后求值，false → skipped，缺值/类型不匹配 → blocked 并记录表达式。编译器对跳过的依赖执行可达性及类型检查，运行时只有同时列入 needs 与 allow_skipped 的指定前序能以 skipped 满足依赖。失败或取消的前序不能作为成功依赖，执行历史中没有成功条件时 gate 按策略结束。

## 4. 编译及执行算法

1. 解析 TOML 到 `RawWorkflow`，拒绝重复 key、未知字段及超过上限的输入，保留源位置。调用定义目录解析精确版本，并对照授权策略、工具 profile、provider 能力与平台能力。
2. 建完整节点表及入度表，稳定按 key 执行 Kahn 拓扑排序；有残留即报循环及路径。按拓扑计算祖先集合，验证条件与输入、输出可达和产物类型，检查读写域、审查与 gate。
3. 生成确定性 IR，包含 schema、拓扑顺序、静态策略、精确 Agent revision 和每节点输出契约。持久工作流发布版本，入队时实例化 Execution、Node 及 Edge，冻结输入和基准。
4. 依赖就绪后，域状态机计算条件与绑定，再在调度认领事务中复核现行策略。执行器按节点类型启动 provider 或受信 check/integration。完成状态与产物以同一数据库事务对下游可见。
5. `stop_dependents` 继续不相交的兄弟分支，依赖失败侧停止并记录原因。`cancel_remaining` 禁派新工作并按取消流程收尾其它节点。系统在活动运行收尾后得出全局终态。有明确人工动作可解除时使用 blocked，否则失败终结。未查证副作用始终优先进入协调路径。
6. 自动重试在同一 Node 上增加 attempt，旧 Run 与产物审计留存。手工全量重跑或选节点重跑都新建 Execution，以 `parent_execution_id` 关联历史。选择性重跑重建目标节点及其全部后继，复制其余可复用的成功节点的已校验输出引用。可复用要求相同基准、节点定义、冻结输入、有效策略、可访问且 digest 一致；人审 gate 和受影响的审查始终重新生成。若证明不足，提交前要求全量重跑。P2 只开放单节点全量重跑。

批准工具请求回复当前 provider 连接；Workflow gate 的人工决定写入持久 domain 状态，服务重启后仍可处理。review_approval 绑定 snapshot 和当前 review revision，内容变化使评审失效。任何 gate 默认拒绝隐式通过。

## 5. 可执行验收

- 把两个 TOML 示例交 Python 3.11 `tomllib` 或 Rust TOML 解析器，验证语法与构建拓扑。完整语义验收由将来编译器的 fixture 测试承担，增加未知字段、悬空引用、非祖先引用、环、失败传播与分支路径。
- Fake Provider 驱动示例至 gate，分别测试 `run_tests=true/false`、部署不支持只读审查、测试失效、快照变化以及期间重启。核对同一快照 ID 贯穿验收。
- 执行 P2 内置模板和 P4 通用 DSL 对应的单节点图使用同一状态机、SQLite 模型与 RPC。通过前不启用并行写、条件或周期调度。

### P3 单 Agent 人审

操作者从已结束的执行批次冻结 `base` 快照并为其选择只读 Reviewer。独立审查完成后，Execution 进入 `awaiting_review`。要求修改后，操作者显式重试任务，创建新的 Execution；历史节点、运行、Snapshot 和决定保留。审查步骤使用既有 Scheduler，无需配置 TOML 工作流。

后续工作流消费批准时，沿用 P3 的新鲜采集与条件提交边界，并在消费点同时核验 Snapshot、Execution、Worktree 身份、基准 OID 和批准 revision。历史 `approved` 查询仅提供绑定快照的审计证据。

### 当前可派发的 DSL 子集

串行主 Worktree Agent、普通操作门、标量输入和受控 Run 状态输出已接入 Scheduler。条件从冻结输入及成功祖先的结构化输出求值，插入文本按数据处理。尚无执行器的快照、文件、Git commit、独立分支和自动重试配置在入队时返回诊断。周期计划固定 Workflow Revision，使用非重叠执行和 UTC interval。错过多个时刻后合并为一次，向未来推进下一时刻。

### 并行实现节点和已验证的 JSON 工件

`max_parallel` 随 Execution 冻结。下例依赖已发布的 `implementer@1`，入队输入为 `{}`。同轮次中的两个实现节点各自使用从 Execution Base OID 创建的受管分支。普通操作门可记录人工决定，代码候选审查门由后续 P4-03、P4-04 验收覆盖。

```toml
schema = 1
key = "two_writers"
name = "Two writers and operator decision"
max_parallel = 2
soft_token_budget = 20000

[[nodes]]
id = "left"
kind = "agent"
agent = "implementer@1"
workspace = "branch_write"
prompt = "Implement the first change."
[nodes.outputs.status]
type = "string"
source = "result.status"

[[nodes]]
id = "right"
kind = "agent"
agent = "implementer@1"
workspace = "branch_write"
prompt = "Implement the second change."
[nodes.outputs.status]
type = "string"
source = "result.status"

[[nodes]]
id = "approve"
kind = "gate"
workspace = "none"
gate = "operator_approval"
needs = ["left", "right"]
[nodes.inputs]
left_status = { ref = "nodes.left.outputs.status" }
```

可选 `soft_token_budget` 按每个 Session 的已报告累计高水位求和。达到预算会中止后续 Agent 派发，已启动的 Run 保留自己的资源预算及真实终态。缺少用量报告时依赖 Provider 的实际能力。暂停 Execution 停止新派发，既有 Run 及其租约由正式 Runtime 正常结算。新 Execution 的声明式 `result.status`、`result.succeeded` 从持久化工件读取，经 SHA-256 和长度校验后进入绑定。旧 Execution 保留先前的内联输出读法。

### 独立分支提交与双输入汇合

在上一节的左右写节点中分别追加如下声明。Git Worker 在对应 App Server 退出后捕获受管 Worktree，父提交固定为 Execution Base OID。工件值含源分支、私有 ref、提交和树身份。

```toml
[nodes.outputs.commit]
type = "git_commit"
source = "managed.commit"
```

在操作门前增加 Integration 节点，并将操作门的 `needs` 改为 `["integrate"]`。

```toml
[[nodes]]
id = "integrate"
kind = "integrate"
workspace = "branch_write"
needs = ["left", "right"]
[nodes.inputs]
left = { ref = "nodes.left.outputs.commit" }
right = { ref = "nodes.right.outputs.commit" }
```

Worker 在隔离 checkout 按固定 OID 汇合并发布私有候选 ref。操作门同意时重新验证候选身份并记录 OID 和 ref。用于同一候选的测试报告、P3 Snapshot 与 Reviewer Gate 待接合。

可选的顶层 `[resources]` 接受 `cpu_millicores`、`memory_mib`、`pids`。1000 mCPU、1024 MiB、256 PIDs 允许两个默认资源 Run 同时派发。单节点无法满足预算时发布失败；容量不足时后续派发等待预留释放。各 Runner 的 cgroup 继续执行独立硬限制。汇总 Token 使用各 Session 的累计高水位，已发出的并行请求可能造成软预算超额。

### 五角色模板与选择性重跑

生产执行由已发布的 `planner@1`、`implementer@1`、`reviewer@1` 提供。Planner 以只读、单 Turn 在干净的基准 Worktree 生成含 1 至 8 个步骤的 JSON 计划。计划只提供文本建议。Implementer 从受控分支提交产物，串行模板生成单输入候选，并行模板合并两个固定源 OID。

Tester 执行服务允许的固定 `git-diff-check` 配方。记录 argv、退出码、十秒时限、输出上限、Base、候选 OID 和 Snapshot ID。本配方覆盖 Git 差异的空白和冲突标记检查；项目级构建和测试配方待独立准入。Reviewer 使用同一 P3 快照的只读 review/start 路径。人工门校验候选 ref、快照、测试报告、审查结果及 Review revision。

`workflow retry-select` 首批支持显式选中全部 Implementer。新 Execution 只有在工作流 revision、基准、主 Worktree、冻结输入及 Planner revision 相同且源工件摘要通过时才复用原计划。新节点标有原 Node ID，且无新 Run。所有写节点、Integration、Tester、Reviewer 和人工门重新运行。未知写者或 Git 意图继续阻断重跑。

### 项目测试配方与文件工件

操作员用 `wmcterm test-recipe publish PROJECT_UUID recipe.json` 发布项目级不可变修订。示例配方在冻结源码目录运行一个明确的工程测试，并将报告写入独立文件槽位：

```json
{
  "key": "project-tests",
  "name": "Project tests",
  "version": 1,
  "files": {"report": "text/plain"},
  "steps": [
    {
      "argv": ["/usr/bin/python3", "/src/tests/run.py", "--report", "/outputs/report"],
      "cwd": ".",
      "required": true,
      "timeout_seconds": 60,
      "resources": {"cpu_millicores": 500, "memory_mib": 512, "pids": 64}
    }
  ]
}
```

在五角色模板的 `test` 节点改用以下配方和输出，保留汇合节点及人工门的现有依赖：

```toml
[[nodes]]
id = "test"
kind = "check"
workspace = "snapshot_read"
check = "project-tests@1"
needs = ["integrate"]
[nodes.inputs]
snapshot = { ref = "nodes.integrate.outputs.snapshot" }
[nodes.outputs.report]
type = "artifact"
source = "file.report"
```

下游配方通过直接依赖中的 `{ ref = "nodes.test.outputs.report" }` 绑定，按输入别名从 `/artifacts` 读取。工件必须属于同一 Execution 和同一 Snapshot。每个步骤有独立的临时 `/scratch` 和 `/tmp`，需要跨步保留的数据通过已授权的输出槽位传递。人工门检查直属测试节点的所有必需步骤及同一候选的 Reviewer 证据。

选择性重跑支持显式选择一个或多个节点。预览给出下游闭包和拟复用的源节点。平台复用通过策略及哈希核验的只读 Agent 输出和仍有效的固定提交，重新执行其余节点。测试、审查和人工门为新批次重新结算。并行分支的原始 Worktree 由 Integration 在汇合时重新核实。
