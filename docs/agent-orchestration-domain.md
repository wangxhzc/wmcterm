# wmcterm 编排领域模型与 Provider 接口

本文件定义领域名词、状态词汇和 Rust 接口。SQLite 映射见[数据库](agent-orchestration-database.md)，外部 DTO 见[API](agent-orchestration-api.md)。全部新接口为拟建。源码基线见[总设计](agent-orchestration-design.md#1-源码基线与复用结论)。

## 1. 聚合、关系与运行所有权

| 对象 | 内容与生命周期 | 拥有者和跨对象约束 |
| --- | --- | --- |
| Repository | 规范化 Git common-dir、操作系统路径身份、对象格式和路径编码。移动后需要复核 | Git 模块验证，Project 引用。同一已验证 common-dir 共用变更队列 |
| Project | Git checkout、名称、默认基准、可用策略、启用/暂停/归档 | daemon；归档保留历史。项目修订与仓库重联显式写入 |
| Worktree | 稳定 ID、仓库目录、分支、基准 OID、生命周期、来源 | 归属 Project，约束挂载路径唯一。受控写通过认领，Git 与 DB 通过意图对账 |
| Task | 要求、优先级、期望状态和可见状态、跨任务依赖 | 属于 Project。草稿可编辑，每次提交冻结输入。一个 Task 同时最多一个活动 Execution |
| Agent Definition / Revision | 稳定逻辑名称与不可变版本，描述角色、模型、权限及预算 | 项目作用域。执行冻结 revision 并持久化有效配置。Agent 在本系统中指由已解析定义启动的运行角色 |
| Workflow / Revision | 稳定逻辑名称与不可变 DSL、编译结果与发布版本 | 项目作用域。内置单节点工作流也持久化为 revision，P2 即采用相同模型 |
| Workflow Execution | 某个 Task 的一次执行批次，冻结输入、基准、图与策略上限 | 每次手动重跑生成新 Execution；取消、重跑与历史验证均在此边界处理 |
| Node | DSL 节点定义，以及 Execution 内的 Node Instance。后者拥有状态、有效配置和已发布结果 | Node Instance 按 Execution + key 唯一；DAG 边属于同一 Execution |
| Run | 一个 Node Instance 的一次尝试，保存 attempt、超时、scope、结果分类及退出证明 | 活动 Run 唯一。一次 Run 可以提交多个串行 Turn。某些平台动作或 gate 无需 provider Session |
| Session | Run 内的一条受管 provider 线程，主线程和观察到的原生子线程分别映射 | 平台 `SessionId` 和 provider 线程 ID 独立。冷进程恢复可以重新绑定同一 Session，产生新 connection epoch；历史 Run 的线程不能成为新 Run 的写者 |
| Turn | 线程内一次提交与结果，先有本地 ID 和发送意图，收到上游回复后关联 provider ID | 每 Session 最多一个未确认 Turn。provider 原生子线程的 turn 只读观察，不推进 Node |
| Artifact | 不可变、有类型、大小、内容哈希和存储定位的产物，例如计划 JSON、补丁、审查快照 | 基于 artifact link 授予下游读取。名称来自声明。发布要求内容校验和 ACL |
| Review / Review Comment | 针对一个 Git 快照的建议、人工决定与行级评论 | 审查 revision 随决策变动，评论使用同一快照；审批工具请求使用独立实体 Agent Request |
| Schedule / Occurrence | UTC 触发定义与唯一发生记录 | P4 启用。一次 occurrence 在同一事务建立自己的 Task |
| Operation / Event | 外部操作意图、结果与审计，以及客户端同步事件 | daemon 管理。事件 seq 是同步游标，业务 revision 用于 CAS，两者独立 |

UI 的 `WorkspaceId/PaneId/SurfaceId` 是展示及交互终端引用。关闭展示 Surface 不更改 Run。可写手工 shell 属于独立 Worktree 认领方，须有可证实的进程范围和释放路径。GUI `AgentSession` 是现有交互投影，后台 Session 由 daemon 管理并通过 DTO 投影。

### Worktree 绑定与重跑准入

Task 可声明一个同项目的 `requested_worktree_id`。Execution 入队冻结该选择；自动分配时填入自己的 `primary_worktree_id` 后再开放主目录节点。Node 实例写入自己的 `worktree_id`，`task_write` 使用该 Execution 主目录，`branch_write` 使用新隔离目录，纯审批和快照读取可为空。Run 复制节点绑定作为执行证据。每层事务检查项目、绑定、来源、Git 身份及可用状态，创建写认领后禁止换绑。现有 Worktree 变更不按焦点推断绑定。

`uncertain` 阻止自动重试及手工派发。协调记录须确认旧进程范围已退出或被验证隔离、旧审批/连接已失效，并按操作意图查证 Git、provider 和其他外部副作用。需要人工处理时保留处置依据与授权人。确认结果可接受或可安全重做，再以新执行批次入队；仅选新目录、换键、换 Execution 或操作员声明不足以放行。

## 2. 状态机

| 实体 | 可用状态和主要转移 |
| --- | --- |
| Task | `draft` → `queued` → `running`，按阻塞或审查进入 `blocked/awaiting_review`，恢复可回 `running`。取消经过 `cancelling`。终态 `succeeded/failed/cancelled`。失败或取消后显式重跑生成执行批次并重入 `queued`；历史 Execution 保持终态 |
| Execution | `queued/running/blocked/awaiting_review/cancelling/succeeded/failed/cancelled`，由 Node 状态和期望状态投影；终态固定 |
| Node Instance | `pending → ready → running`，可进 `waiting_input/retry_wait/blocked/cancelling`。终态为 `succeeded/failed/cancelled/skipped`。默认失败传播令依赖方 `blocked` 或依规则 `skipped`，整个 Execution 可结束为失败 |
| Run | `claimed → starting → running`，`running ↔ waiting_input`，`stopping` 后收尾。终态为 `completed/failed/interrupted/cancelled/uncertain`。uncertain 表示该次尝试结果未证实，保持历史终态；核验写入 operation 证据和上层决策。进程或写者未确认退出时仍保留 Worktree 认领 |
| Session | `created/attached/detached/closed/missing`。重连以新的 connection epoch 附着 |
| Turn | `prepared/dispatching/running/completed/failed/interrupted/uncertain`。发送前写 `dispatching`，一旦到达该状态且缺少外部证据便不自动重放 |
| Agent Request | `pending/decided/sent/resolved/expired/uncertain`。连接失效后待决请求过期，已开始送达但缺确认的请求进入 uncertain |
| Worktree | `planned/creating/ready/removing/removed/needs_attention`，变更前采用 revision 和互斥认领 |
| Review | `pending/in_progress/approved/changes_requested/rejected/stale`。人审记录和建议证据留存，stale 表示当前内容变化 |

Run 完成需匹配 Turn 终态、结束策略、产物验证及清理证明。`first_success` 在首个成功 Turn 后进入收尾；`operator_finish` 在成功 Turn 间保留活跃会话，供人工继续或确认结束，最长受 wall_seconds 限制。到达 max_turns 时只接受结束或取消。取消先冻结新派发并使相关请求失效。正常收尾后才释放并发槽及写认领；已有不确定写者的 worktree 需持久隔离。外部 fork/exec、Git 和 provider I/O 只能在事务提交后经 worker 进行。

## 3. Agent Definition 与有效配置

| 字段组 | 类型和约束 |
| --- | --- |
| 身份 | `provider`、项目内 `key`、显示名、`role`（例如 planner、implementer、reviewer）、schema version。role 是标签，实际授权来自策略 |
| 模型 | 可选 `model` 与 `reasoning_effort`。服务按 provider 能力和项目允许集合验证；`default` 由已钉定 profile 解释，运行记录实际返回的模型 |
| Prompt | UTF-8 `instructions` 与受限输入模板，内容、摘要和源 commit 一并存版本。不允许运行时读任意文件或执行模板表达式 |
| 权限 | sandbox profile、审批策略、网络策略与可写根策略；引用服务注册的列表。层级策略取交集/最严格约束，而非合并增加授权 |
| 工具 | `tool_policy` 引用服务允许的固定工具集。P2 Codex profile 校验能确证的工具范围，未知/不可见的插件、MCP、动态工具禁止后台启用。后续工具使用参数 schema、可信执行器和调用审计 |
| 执行 | `interaction`（`operator` 或 `none`）、`max_turns`、`completion`（`first_success` 或 `operator_finish`）、`retry_class`（`safe_preflight` 或 `declared_replayable`）。自动重放仍须有确定安全证据。需输入但禁止交互时结束或阻塞并给出原因 |
| 资源 | `wall_seconds`、`approval_seconds`、`memory_mib`、`cpu_millicores`、`max_processes`、`max_log_bytes`、可选 `max_tokens`。token 预算为事件到达后的软停机阈值，硬 CPU/内存/进程上限需 OS 适配器证明 |
| 版本 | 稳定 Definition ID，单调发布号、内容摘要、来源和验证结果。发布前校验策略，已启用版本可撤销新用；安全撤销使未启动和后续 Turn 重新核验，活动运行按安全停机流程处理 |

仓库中的定义可以先导入预览，然后明确发布。P2 可用内置模板与 CLI 校验/发布，P4 增加工作流内引用自定义定义。执行选择精确 Agent revision，模型/工具/超时等能力无法验证则返回清晰错误。凭据使用管理员配置的 opaque profile 标识，定义、Prompt 与工件不含凭据值。

## 4. Provider 接口和能力协商

以下 Rust 形状用于约束依赖与所有权，异步返回类型以 crate 的对象安全实现为准。

```rust
pub trait AgentProvider: Send + Sync {
    fn key(&self) -> ProviderKey;
    fn probe(&self, target: &ProviderTarget) -> ProviderFuture<CapabilityReport>;
    fn open(&self, endpoint: ContainedIo, plan: VerifiedLaunchPlan)
        -> ProviderFuture<Box<dyn ProviderConnection>>;
}

pub trait ProviderConnection: Send {
    fn execute(&mut self, op: ProviderOperation) -> ProviderFuture<'_, ProviderReply>;
    fn next_event(&mut self) -> ProviderFuture<'_, Option<ProviderEvent>>;
}
// ProviderOperation: OpenThread | ReadThread | ResumeThread | StartTurn |
//                    InterruptTurn | ReplyRequest | StartReview | Close
// ProviderEvent: TurnStarted | TurnEnded | Output | Usage | Request |
//                RequestResolved | ChildThreadObserved | Disconnected
```

具体实现用连接 actor 同时驱动读循环与命令队列。上述接口可由 cloneable command sender 与独占 receiver 实现，避免等待 `execute` 时阻塞 `next_event`。daemon 负责进程 containment、pipe 生命周期、审批规则、重试与落库；provider 负责 wire 编解码、请求映射、schema 校验和可追踪事件。(run、session、epoch) 绑定于启动上下文，由服务校验，不从 provider 自报字段重建。Exec 失败分类至少包含 `unsupported/invalid_policy/auth/transient/fatal/unknown_effect`，错误与可重放性分别报告。实现以同一个 registry 注入 Codex 和测试 Fake 两类 provider，首期只对外启用 Codex；新增 Claude Code 或 OpenCode 需要源码审计、固定版本适配与同套发布验收，并独立于现有交互 Claude Hook。避免动态插件 ABI、shell wrapper 以及根据 stdout 文本猜测运行终态。

| 能力组 | 兼容性策略 |
| --- | --- |
| `sessions.read/resume`、`turns.start/interrupt`、`events.lifecycle`、`permissions.verify` | P2 基线逐项验证。resume 还需要相应线程的持久化证据 |
| `requests.command/file/permissions/user_input/mcp_form` | 按反向请求与允许选项分别声明。未知或超范围进入可诊断拒绝/终止流程 |
| `review.inline`、`usage.tokens`、`outputs.schema` | 可选。工作流要求结构化结果时，未经验证的 provider 拒绝编译/派发。Token 能力缺失显示未知 |
| `children.observe`、`children.limit`、`turns.steer` | 首发关闭原生子 Agent 执行与中途 steer。扩展需要实际约束和归属证明 |
| `isolation.fs/network/resources` | 来源于本机平台验证与 effective provider 策略，作为独立约束与 provider 能力求交 |

探测依据为受信二进制标识与版本、生成 schema、启动握手、部署清单和本机环境证据。缓存键使用 provider、二进制身份/摘要、策略版本、OS 与适配器版本，发布前复测。任务有效能力记录在 Session/Run。可选能力缺失可降级为隐藏按钮或未知读数；权限、隔离及必需 API 缺失阻止派发。

## 5. 模块依赖与实现切面

| 包或模块 | 边界和调用方向 |
| --- | --- |
| `wmcterm-orchestration::{project, task, workflow, run, review, policy, events, provider}` | typed ID、domain command、纯转移、DSL 编译中立类型及 provider port。依赖序列化与基础库，状态测试无环境 |
| `wmcterm-git::{repository, worktree, diff, reconcile}` | Git 子进程、OS 路径、OID 和快照。对 daemon 返回值类型和可对账效果；接受经过限制的参数 |
| `wmcterm-codex::{headless, protocol, capability}` | 实现 provider port。复用交互代码中适用的纯权限及选择校验函数；保留 watcher、WebSocket proxy 与旧 CLI |
| `wmcterm-daemon::{store, command, scheduler, runner, request, recovery, platform, telemetry}` | DB migration、业务事务、supervisor、平台 adapter、RPC handler。依赖上述 domain、Git、Codex 和 IPC |
| `wmcterm-ipc` 编排 client/server 模块 | 帧、认证与 DTO。GUI 旧 endpoint 沿用原协议，使用独立 discovery |
| `wmcterm-app::orchestration` 与 CLI | View model、操作及本机客户端，依赖 DTO。更新快照经现有 winit event proxy，服务无需 GPU |

编排 crate 的 provider trait 无 SQLite/GUI 引用；持久化 codec 位于 store；可观察接口在 domain 事件之外保留 provider 原始 ID 用于诊断。验收覆盖每个状态转换、重放保护、能力缺失、编译时依赖图及现有 GUI/CLI 回归。[wmcterm 源码](https://github.com/wangxhzc/wmcterm/tree/f201ccc9c96efe2309fc616647e6e7aa72624afc/crates)

### P3 持久对象

Diff Snapshot 绑定 Project、Worktree 和 Execution。比较方式及未跟踪策略是内容身份的一部分。Review 对应同一 Execution 的独立 Review Node，调度生成独立 Run、Session 和 Turn。Execution 可重新进入排队状态执行审查，Agent Node 与历史 Run 保留。评审建议持有快照、文件和运行证据。人审决定以 Review revision 及 Execution revision 做条件写入。

### P4 串行 DAG

入队冻结输入、基准 OID、Workflow Revision、Agent Revision、节点配置及同批次边。当前允许主 Worktree 的串行 Agent 和普通操作门。调度在前序满足后计算条件和输入，输出 `result.status` 与 `result.succeeded` 由 Run 终态产生。审批拒绝或要求修改保留决定和历史批次，下游终止，显式重试创建新的 Execution。Execution 暂停影响新派发，正在运行的节点按原策略结算。

### P4 并行节点及工件领域约束

每个 `branch_write` Node 冻结独立 Worktree ID 与 Execution Base OID。每个运行同时受到项目、Execution 和 Worktree 准入约束。恢复协调逐一核实对应的 Run 与租约，其他旧 Run 仍待核实的 Execution 继续保持隔离。重试创建新的 Execution 并保留历史。

JSON 工件的关联身份由 Execution、Node 和声明别名组成。内容用 SHA-256 标识，实际生产 Run 单独记录。后续节点从平台验证的工件值解析输入。

### 私有提交及 Integration 状态

受控提交记录生产 Run、源 Worktree、Base、源分支、发布 ref、commit OID 和 tree OID。Integration Node 从冻结 DAG 的两路提交工件形成新候选。已确认冲突保留 checkout 并阻塞该节点；未验证的上次执行保留 Git ref、操作证据及历史。

### 候选证据与计划复用

候选快照关联 Git 提交及树身份。Tester 和 Reviewer 的证据均引用同一 Execution 的 Snapshot ID，分别保留生产操作和 Run。人工门保存通过核验的候选 OID 与 Review revision。选择性重跑创建带 parent Execution ID 的批次。复用节点通过 inherited_node_id 指向原 Planner，并以复用标记投影；新写节点和审查证据各自结算。

### 项目配方与选择性重跑

项目配方修订定义有序步骤、必需条件、资源限制和预分配文件。确定性 Tester 的证据由操作意图关联生产 Node 和 Snapshot。文件工件拥有独立内容摘要、类型、大小、候选和来源。

选择性重跑建立同一 Task 的新 Execution。选定节点、受影响的下游、经核验的来源及复用证据分别记录。复用节点的 `inherited_node_id` 指向实际生产节点，Run 历史仍保留在原批次。未满足复用约束的节点重新执行，未协调的外部副作用继续阻止重跑。
