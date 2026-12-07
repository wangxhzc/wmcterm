# wmcterm AI Agent 工程平台架构设计

本阶段为详细设计与架构评审。既有源码、已执行探针与拟建控制分别见下文。保留 Rust 原生 GPU 终端、独立 `wmctermd`、SQLite、Git Worktree 与 Codex App Server。P2 先验收单 Agent 后台闭环，P3 引入代码审查，P4 再开放多节点编排。

当前 Linux 单用户 P2 已通过正式 Launcher 的认证、在线运行和安全验收。普通用户服务默认关闭后台派发，显式启用才进入生产模式。Windows、macOS 仍按原平台计划。正式安装、账户与运行方式见 [README](../README.md#linux-task-catalog-and-runtime-previews)，实际证据见 [P2 生产准入](agent-orchestration-tasks.md#p2-正式生产准入)。

| 契约 | 详细设计 |
| --- | --- |
| 领域术语、状态和 Provider | [领域模型](agent-orchestration-domain.md) |
| 定义、TOML 与 DAG | [Workflow DSL](agent-orchestration-workflow.md) |
| ER、DDL、事务与迁移 | [数据库](agent-orchestration-database.md) |
| 本机 RPC、事件、Codex 协议 | [API](agent-orchestration-api.md) |
| 原生布局及操作 | [GUI](agent-orchestration-ui.md) |
| 进程树、安全、观测和实测证据 | [安全与验证](agent-orchestration-security.md) |
| 阶段门与实现依赖 | [开发路线](agent-orchestration-roadmap.md) · [任务清单](agent-orchestration-tasks.md) |

## 1. 源码基线与复用结论

| 项目 | 核对基线 | 用途 |
| --- | --- | --- |
| wmcterm | 本地 `f201ccc9c96efe2309fc616647e6e7aa72624afc` | 核对生产入口、生命周期、UI/IPC、持久化及回归测试 |
| Symphony | `be10a1b79df723d6d7612b5651c8522704dafb2e` | 核对规范、Elixir 调度、工作目录、运行器、配置及适配器实现 |
| Codex | `592e0c28f25ad311d957f64cfcbec4a6ee73d44f` | 核对 App Server、协议、线程存储和请求路由 |
| 本机工具 | Codex CLI 0.174.0、Git 2.34.1 | 生成 Codex 发布版 JSON Schema，并在隔离 Codex home 验证 stdio 握手、只读线程启动和跨进程恢复。临时 Git 仓库验证 worktree 创建、普通 porcelain 列举、删除，并复现 `list --porcelain -z` 不受支持 |

Codex 上游源码和本机 CLI 是两份独立证据。协议字段以各受支持二进制的生成 schema 为验收依据，源码用于理解处理流程。本文追踪与十项能力相关的主链路及复用边界，覆盖 wmcterm 的各工作区 crate 和两上游的相关子系统。上游完整构建、真实模型执行及跨平台运行验证列入实施阶段。[wmcterm 固定提交](https://github.com/wangxhzc/wmcterm/tree/f201ccc9c96efe2309fc616647e6e7aa72624afc) · [Symphony 固定提交](https://github.com/openai/symphony/tree/be10a1b79df723d6d7612b5651c8522704dafb2e) · [Codex 固定提交](https://github.com/openai/codex/tree/592e0c28f25ad311d957f64cfcbec4a6ee73d44f) · [Codex 0.174.0](https://github.com/openai/codex/releases/tag/rust-v0.174.0)

### 1.1 wmcterm

现有 GUI 由 `wmcterm-app` 启动 winit 事件循环，持有 `AppState`。终端输入进入 `TerminalSession`，由 PTY 与 VT actor 处理，渲染线程消费 `ScreenSnapshot`。CLI 经 `wmcterm-ipc` 把请求投递为 `UserEvent::Rpc`，由 GUI 分派。托管 Agent 的控制路径要求显式 surface、terminal lifecycle 和匹配的外部会话。后台执行需要把任务权威状态、连接和进程迁出这条 GUI 生命周期。

| 现有模块与证据 | 现状 | 设计中的去向 |
| --- | --- | --- |
| `wmcterm-core/src/lib.rs`，`AppState`、`Workspace`、`PaneNode`、`Surface`、`ActionRegistry` | UI 布局、焦点、通知和 Agent 摘要 | 保留 Window → Workspace → Pane → Surface，使用独立域 ID 从 GUI 建立 Project/Task 导航关系 |
| `wmcterm-pty/src/lib.rs`、`wmcterm-terminal/src/lib.rs`、`wmcterm-terminal/src/ssh.rs` | portable-pty/ConPTY、VT actor、输入编码、滚动缓冲、SSH | 沿用交互终端与日志观测路径。后台 Codex 通过管道运行，其协议帧与 PTY 字节分离 |
| `wmcterm-renderer/src/lib.rs`、`wmcterm-app/src/ui.rs`、`i18n.rs`、`text_edit.rs` | wgpu/glyphon 原生渲染，现有列表、输入和中英文资源 | 项目树、任务卡片、审批、Diff 继续走原生渲染与输入路由 |
| `wmcterm-app/src/lib.rs`，`new_configured`、`refresh_workspace_metadata`，及 `wmcterm-config/src/lib.rs` 的 `load_project` | 启动读取 `.wmcterm.toml` 的工作区名称和启动命令。后台线程通过 `git branch --show-current` 补充分支名称 | 沿用配置、离线元数据加载和路径规范化经验。项目注册、仓库身份、worktree 和任务生命周期由服务管理，注册项目不执行旧启动命令 |
| `src/main.rs`、`wmcterm-app/src/rpc.rs`、`wmcterm-ipc/src/lib.rs` | CLI/RPC、Unix socket、Windows loopback TCP 实现、帧长和请求期限约束 | 沿用消息封装与有界处理；为服务增加独立端点、单实例保护和权限范围 |
| `wmcterm-core/src/lib.rs` 的 `AgentSession`、`wmcterm-agent/src/lib.rs`、`wmcterm-app/src/agent_coordinator.rs`、`codex_tool_hooks.rs` | 归一化 Hook/OSC、进程身份验证、会话归约和过期请求处理。现有 `PendingAgentRequests` 为 surface 作用域的有界内存结构 | 通用事件展示及校验原则可复用。后台用 run/connection 作用域与数据库请求账本，Hook/OSC 继续为交互会话提供遥测 |
| `wmcterm-codex/src/lib.rs` 的 `launch_codex_teams`、`CodexWatcher`，及 `permissions.rs`、`input.rs` | 根 TUI 走私有 WebSocket 代理，watcher 处理线程与 turn 事件，TUI 退出后 launcher 终止 App Server。代理验证生效权限和 cwd，审批与当前连接绑定 | 抽取协议解析、权限验证、选择映射及输入校验等纯逻辑；后台 runner 自建 stdio 传输和所有权。既有 TUI watcher 与路由继续服务交互启动 |
| `wmcterm-app/src/codex_restore.rs`、`session_persistence.rs`、`wmcterm-session/src/lib.rs` | `state.json` 原子写入，恢复布局、回滚缓冲及 `ManagedCodexResume`；新 App Server 恢复已保存线程，历史 prompt 不重发 | 原样兼容会话文件。后台数据库持有 run、操作意图、审批和调度状态，GUI 可选保存业务 ID 引用 |
| `wmcterm-claude/src/lib.rs`、`input.rs` | Claude Hook 桥实现拒绝优先、输入校验及 GUI 回应 | 保留交互适配器；后台 provider 接口先由 Codex 实现 |
| `wmcterm-surface/src/lib.rs`、`wmcterm-app/src/document_refresh.rs` | Markdown 与有界日志，后台刷新 worker；Browser 为占位 | 复用内容面板及有界刷新模式。Diff 增设结构化视图 |

相关实现入口。[wmcterm crate 源码](https://github.com/wangxhzc/wmcterm/tree/f201ccc9c96efe2309fc616647e6e7aa72624afc/crates) · [应用架构与版本回归记录](rust-libghostty-vt-winit-wgpu-terminal-design.md)

### 1.2 Symphony

| 源码 | 已核对的行为 | 采用方式 |
| --- | --- | --- |
| `elixir/lib/symphony_elixir/orchestrator.ex` | GenServer 持有 `running/claimed/blocked/retry_attempts`。轮询先协调在跑和阻塞 issue，再取候选，按优先级、创建时间、标识排序，检查槽位及 eligibility 后派发。重试 timer token 抑制旧计时器 | 采用单调度所有者、有界并发、派发前复核、指数退避和周期对账；认领及到期时间落库 |
| `agent_runtime_supervisor.ex`、`agent_runner.ex` | 监督任务，准备 issue 工作目录、执行 hook；每次执行能在同一 App Server 会话内完成多 turn，每轮复查 issue 可运行性 | 借鉴监督、预检和可中止的轮次。每个流程节点拥有独立尝试和预算 |
| `workspace.ex`、`path_safety.ex` | 根据 issue 派生目录名，校验路径边界，本地或 SSH 创建目录，按生命周期运行 hook | 借鉴确定性路径和范围校验。目录创建与清理由 Git worktree 接口管理，并与数据库对账 |
| `workflow.ex`、`workflow_store.ex`、`config/schema.ex`、`prompt_builder.ex` | 解析 `WORKFLOW.md` 的 YAML front matter 与 Liquid prompt，配置变更时保留最近有效值 | 采用仓库内版本化流程，沿用 Rust TOML/Serde。保存定义摘要与实际运行版本 |
| `tracker.ex`、各 provider 的 `adapter.ex` | 读取接口与 Agent 可选的 provider 工具分开，当前含 Linear、GitHub、GitLab、Jira、Asana 及内存适配器 | 本地 Task 为主，外部 issue 后续经适配器同步，导入键与调度键分离 |
| `codex/app_server.ex`、`codex/dynamic_tool.ex` | Elixir Port 处理逐行协议、超时和动态工具；按其策略自动审批或上报阻塞 | 采用连接处理与权限事件归类。后台 broker 的人工决策、超时和失联策略以 wmcterm 契约为准 |
| `status_dashboard.ex`、`http_server.ex`、`symphony_elixir_web` | 提供运行状态快照、日志与观测界面 | 服务提供结构化投影，由原生 UI/CLI 消费 |

Symphony 的运行中认领和重试表在内存，重启主要根据 tracker 和磁盘重建。wmcterm 的任务可完全来自本地，同时需要恢复依赖、审批结果和审查版本，因此数据库是权威来源。两者均按固定基线作行为参考，Rust 实现采用独立代码。[Symphony 规范](https://github.com/openai/symphony/blob/be10a1b79df723d6d7612b5651c8522704dafb2e/SPEC.md) · [Elixir 源码](https://github.com/openai/symphony/tree/be10a1b79df723d6d7612b5651c8522704dafb2e/elixir/lib/symphony_elixir)

### 1.3 Codex

| 源码 | 核对结论 |
| --- | --- |
| `codex-rs/app-server/src/lib.rs`、`app-server-transport` | App Server 支持 stdio 等传输。stdio 适合 daemon 与每个 runner 的专属连接 |
| `app-server-protocol/src/protocol/common.rs`、`protocol/v2/{thread,turn,item,permissions,mcp,review}.rs` | 方法与能力有版本差异，命令、反向请求、通知的类型与 ID 可分别建模 |
| `app-server/src/message_processor.rs`、`request_processors/{thread_processor,turn_processor}.rs` | 负责线程启动/读取/恢复、turn 调用与中断、review 启动。一次 RPC 响应与异步 turn 终结是两个边界 |
| `app-server/src/outgoing_message.rs`、`connection_cleanup.rs` | 请求及回调使用连接上下文。审批回包必须走原连接，重连后需要新的请求 |
| `thread-store`、`rollout`、`state`，及 `app-server/src/daemon_thread_recovery.rs` | 上游拥有线程历史、运行信息和自己的 daemon 恢复机制；本平台以读/恢复协议查证，业务重试与进程收尾由自身控制 |
| `app-server/tests/suite`、本机 schema | 优先验证线协议。0.174.0 的 `ReviewDelivery` 只接受 `inline`，独立审查使用新线程，且该版本 schema 中 `TurnStartParams` 含 `clientUserMessageId`，其存在不构成幂等承诺 |

在隔离环境启动本机 0.174.0 后，直接恢复一个尚未运行的线程返回 `no rollout found`。用 `thread/name/set` 命名新线程后，退出并重新启动 App Server，`thread/resume` 返回同一线程 ID。空线程冷恢复探针未发送 `turn/start`。另一回环模型探针已验证实际 turn 启动、完成、历史读取、同线程继续和中断。因此线程 ID 和 rollout 持久化分开记录，恢复依赖经过验证的 provider 行为。[Codex 本地线程存储](https://github.com/openai/codex/tree/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/thread-store/src/local)

选用安装的 Codex CLI 作为运行时，减少与 Codex Rust 内部 crate 同步发布的依赖。实现使用小范围类型适配器和按版本生成的测试 fixture。[App Server 源码](https://github.com/openai/codex/tree/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server) · [协议源码](https://github.com/openai/codex/tree/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server-protocol) · [App Server 接入文档](https://developers.openai.com/codex/app-server)

## 2. 目标架构与技术选型

```mermaid
flowchart LR
  GUI["wmcterm GUI / winit + wgpu"] --> PTY["交互终端 / PTY + VT actor"]
  GUI --> RPC["编排服务本机 RPC"]
  CLI["wmcterm CLI"] --> RPC
  RPC --> D["wmctermd"]
  D --> DB[("SQLite / 状态、事件、操作意图")]
  D --> G["Git worker / 项目、worktree、Diff"]
  D --> S["Scheduler / 工作流与资源认领"]
  S --> R["Runner supervisor"]
  R --> C["每次尝试的 Codex App Server / stdio"]
  C --> A["连接绑定的审批与输入"]
  A --> D
```

| 拟建模块 | 职责及依赖 |
| --- | --- |
| `wmcterm-orchestration` | 项目、任务、运行、流程定义、状态转换、命令和事件类型。依赖 Serde/UUID 等基础库，便于确定性测试 |
| `wmcterm-git` | Git 只读/变更命令、路径及引用验证、worktree 对账、快照与 Diff。独立 worker 接口 |
| `wmcterm-codex` 新后台模块 | stdio 客户端、握手、请求关联、runner 事件；继续容纳现有交互适配器。后台传入作用域，GUI 所有的 claim 不进入后台 |
| `wmcterm-daemon` + `wmctermd` | 调度器、数据库、进程监督、审批 broker、本机服务及运维入口。作为独立包构建，依赖域、Git、Codex 与 IPC |
| `wmcterm-ipc` | 有界帧收发和服务端能力协商；现有 GUI API 原样兼容，编排端点另行注册 |
| `wmcterm-app`、`src/main.rs` | 原生交互视图及 CLI。业务写操作调用同一 daemon API，GUI worker 异步读回快照和事件 |

服务选用 Rust 2024，保持工作区声明的 Rust 1.90。Tokio 用于管道、定时、任务监督和有界通道。SQLite 通过 `rusqlite` bundled 选项部署，由独立数据库线程串行执行事务。实现阶段以 MSRV、Windows GNU 构建和依赖审计确定版本。采用本机 SQLite WAL、`foreign_keys=ON`、`synchronous=FULL`；数据库及 WAL 放在本机文件系统。Git CLI 使用 argv 与 `OsStr`，对齐宿主 Git 与 worktree 扩展。TOML/Serde 复用工程配置方式。系统管理员可通过显式启动或以后支持的用户级服务管理器管理 daemon。首发选择 Linux，Windows、macOS 作为终端兼容回归目标，分别验证后台运行的宿主能力。[SQLite WAL](https://sqlite.org/wal.html) · [Git worktree](https://git-scm.com/docs/git-worktree)

## 3. Project 与 Git Worktree

### 3.1 Project

Project 表示注册的 Git 仓库与运行策略，Workspace 表示用户打开的 GUI 布局。Project 记录 `id, name, repository_id, checkout_path, base_ref, state, revision, created_ms`。Repository 记录经 OS 规范化的 `git-common-dir` 及可用时的文件身份；Git remote 作为展示或同步信息，同一 common-dir 下的仓库入口用于归一化去重，独立 clone 即使 remote 相同也可注册为独立仓库。Project 可关联多个 GUI Workspace，Task 创建时显式选 Project。项目迁移或换盘要求重新核对仓库身份，迁移审计保留旧路径；缺失、替换或权限变化时暂停派发。

注册链路为选择目录 → `rev-parse` 定位 top-level 与 common-dir → 校验非 bare、有可解析的提交及 Git 能力 → 预览基准 ref、策略与工作目录 → 写入项目。后台运行前再验证，历史 Task 保留提交 OID 和配置版本。项目归档暂停新派发，活动尝试由用户选择等待或取消，历史及 worktree 可独立查看。服务系统策略限定最大权限、资源、工具和路径，用户/项目设置在此范围内选择行为；仓库配置与任务文本提供工作流、角色和约束参数，权限不随仓库内容提升。Codex 自身项目 trust 与平台项目注册分别管理。

### 3.2 Worktree 生命周期

`planned → creating → ready → removing → removed`，另设 `needs_attention` 表示目录、Git 元数据与记录不一致。基线解析为可验证的 commit OID。目录采用 `<managed-root>/<project-id>/<worktree-id>`，分支采用 `wmcterm/task-<task-id>-<worktree-id>`，名称与任务标题无关。Task 级工作目录可跨安全重试保留，分支并行节点按工作流另建 worktree。

1. 服务事务先写 worktree 计划和 operation id，再经同一 common-dir 的 Git 变更队列执行 `worktree add -b <branch> <path> <base-oid>`。
2. 执行前验证管理根和父目录真实路径、symlink/reparse point、仓库身份、分支及目标占用。发现外部目录或同名分支即报告冲突。避免隐式网络访问及仓库 shell 命令。禁用平台 Git 调用中的 hooks 与外部 diff，检查可能执行外部程序的仓库配置（如 filter/FSMonitor）。任意外部 checkout 行为仍受进程隔离和项目执行策略约束。
3. 子进程退出后查询 Git 列表并核对 path、ref 和仓库身份，再落库。优先使用 `list --porcelain -z`；Git 2.34.1 使用普通 porcelain 的严格兼容子集。实测该版本会原样输出路径中的换行。以路径原始字节、记录结构、common-dir/工作目录身份及已知记录交叉核对；无法无歧义确认时停止该仓库 worktree 变更。路径保留平台原生表示，UI 使用显示值，RPC 变更按 ID 定位。
4. worktree 写租约覆盖后台写节点和 GUI 的显式可写认领。任务运行时 GUI 展示目录和 Diff；可写 shell 在 run 收尾并释放租约后打开，关闭或显式释放才允许再次调度。关闭窗口触发会话清理，服务需确认相应本机 shell 结束再释放租约。外部终端可绕开平台锁，因此派发、审查和移除时另做 Git 状态核对。
5. 移除前检查运行者、认领、未跟踪/忽略文件、暂存或未暂存改动、冲突、锁定状态、子模块以及分支提交保留位置。默认执行 Git 的普通 `worktree remove`，保留分支。清理须显式指定 worktree；失败保留现场并给出恢复路径。修复 Git 元数据或删除分支是单独操作。
6. 中断后以确定性 path/ref 查询实际结果。匹配预期可提交成功；目录或分支只完成一半时暴露待修复，保留用户改动；Git 返回确定的前置错误时解除认领。禁止以递归删除作为自动补偿。

worktree 隔离 checkout/index，Git refs、对象和部分配置仍共享。运行隔离由 Codex 沙箱和服务进程策略提供。后台默认写入单个任务目录，关闭工具网络及隐式提权。保护 shared common-dir 的 Git 元数据，尤其是配置、共享 refs 与 hooks；任务内普通文件变更由 Agent 完成，必要的暂存、提交与分支操作由受控 Git 路径完成。凭据与服务端点在工具沙箱内不可访问，Codex 进程访问模型的网络路径与工具网络分别校验。[Git worktree](https://git-scm.com/docs/git-worktree) · [Git status](https://git-scm.com/docs/git-status)

## 4. Task、Scheduler 与工作流

### 4.1 模型与状态

Task 记录项目、标题、要求、优先级及期望状态。Execution 冻结 `base_oid`、精确 workflow revision、输入与策略，并实例化 Node。P2 使用相同领域和关系模型实现内置单节点图；P4 增加通用 DSL。Task dependency 表达不同 Task 的先后，来源 Task 进入 `succeeded` 才满足。外部 issue 后续以 `(provider, scope, external_id)` 幂等导入。

| 层级 | 状态及转换 |
| --- | --- |
| Task | `draft → queued → running → awaiting_review → succeeded`。允许 `blocked`、`failed`、`cancelling → cancelled`。P2 内置单 Agent 模板成功后可结束；P3 代码修改验收模板默认有人审 |
| 节点 | `pending → ready → running → succeeded`。有 `waiting_input`、`retry_wait`、`blocked`、`failed`、`cancelling`、`cancelled`、`skipped`。跳过的必需前序不会满足依赖 |
| Run（一次尝试） | `claimed → starting → running ↔ waiting_input`，经 `stopping` 或直接进入 `completed/failed/interrupted/cancelled/uncertain`。Run 终态不可重写，重试创建新的 attempt |
| 审查 | `pending → in_progress → approved/changes_requested/rejected`，旧快照标记 `stale`。审批工具请求有独立状态及原连接信息 |

Task 投影由节点、运行、审查和用户意图在同一事务内更新。仍有活动节点时，界面可同时显示 `running` 与待审批数量。所有可推进节点均阻塞时，Task 进入 `blocked` 并附具体原因。主动取消先持久化意图并停止新派发，最后一个活动 run 完成收尾后才发布任务取消终态。若结果未知，展示待协调状态并保持工作目录隔离。

### 4.2 调度规则

- 首版支持手动入队、指定最早运行时间、依赖触发、失败退避、全局/项目/仓库并发和队列暂停。循环由状态写入唤醒，有到期定时与周期对账。P4 使用固定 UTC interval，数据库以 `(schedule_id, due_at_ms)` 去重。离线错过的触发合并为至多一次补跑，并将计划推进至未来。
- 默认建议全局 4 个活动 Run、项目 2 个、同一 worktree 1 个写者。审批等待占用运行槽和租约，直到处理或超时终止。就绪项目轮转，项目内按有效优先级、入队时间和 ID 排序。每等待 5 分钟提升一级，达到上限后按入队顺序，项目轮转顺序在单次调度内保持稳定。
- 在一个短事务里重查任务版本、依赖、`not_before`、暂停、取消、配额及租约，写入新 run、唯一活动认领、进程启动意图和事件。提交后交 worker 执行外部操作。重复 tick、双客户端提交及延迟 worker 回调通过幂等键、版本和 generation 收敛。
- 仅对确定未被接受的启动错误、明确的临时传输错误（且已证明未执行）或声明可重放的步骤自动重试。默认首次失败后 10 s 指数退避（上限 5 min，带抖动），总计最多 3 次尝试；供应商明确给出较晚的 retry-after 时据此延后。认证、项目缺失和策略不匹配需干预；无法确认副作用时进入 `uncertain`。超时分别计启动、运行、审批，持续运行以墙钟上限约束，等待审批期间不以输出停顿判定挂起。
- 记录排队时间、有效并发、拒绝派发原因、运行时长、心跳、失败分类、恢复结果。限制工作线程、日志和读模型积压。任务及交互状态优先于文本增量。

### 4.3 多 Agent 工作流

工作流定义放在仓库内 `.wmcterm/workflows/<name>.toml`，包括 schema version、节点 ID、角色、`needs`、工作区策略、模型/profile 引用、超时、尝试上限、输入模板、期望产物及审查门。服务在入队时编译为无环图，验证 ID 唯一、依赖存在、输入引用能从祖先产物解析、写节点隔离、总资源上限。审批通过后可读取版本化的新定义，已经入队的运行使用旧 revision。模板只插值已声明字段，Agent 输出以有界结构化结果和工件表达，调度器根据状态与验证结果推进。

P3 先建立单 Agent 执行后的审查门；P4 的典型流程为 `plan → implement → {test, review} → human_gate`。plan 输出实施计划；implement 产出固定审查快照；test 用相同内容的独立临时目录运行允许的测试，review 绑定同一快照并给出问题；两个节点成功且人工认可该版本后结束。并行改动节点各用独立 worktree，汇合时由独立 integration 节点在受控分支上应用已记录提交。冲突进入人工处理，原分支和工件可追溯。请求修改时创建新的流程执行批次，并以新快照重新执行受影响验证。失败传播按 DAG 标记依赖节点，保留已完成产物；有失败的兄弟节点时，已经独立运行的节点按流程的取消策略收尾，人工 gate 仍要求全部必需结果。

Codex 原生子线程通过 provider 事件进入 run 的子树与使用量投影，平台 DAG 节点由 Scheduler 分配资源并创建各自的 run。原生子 Agent 数量可在受验证的 provider 配置内设限；无可验证限制的版本对后台关闭该能力。初版模板覆盖串行、并行只读验证与人工 gate，后续开放分支并行实现。

## 5. Codex App Server 集成

### 5.1 连接与运行

独立 `wmctermd` 每次尝试启动一个 `codex app-server --listen stdio://`，固定 cwd 为 worktree，固定受信的 Codex 二进制与持久 session 存储 profile。明确限制子进程环境：只传所需 PATH、locale、已选凭据引用/供应商配置；服务身份、IPC 凭据与项目外的秘密不传给子进程。正常模式使用工作区沙箱、受支持的显式 approval policy 和人类审批。审查线程采用只读策略；测试节点使用独立受控目录。Codex 登录由用户授权完成，服务显示认证/兼容性缺口。配置安装、信任变化与凭据管理保留明确的控制入口。

| 阶段 | 协议及平台动作 |
| --- | --- |
| 握手 | stdio 每行一个 JSON 对象，stderr 独立有界读取。发送 `initialize`，校验响应后发 `initialized`。结合二进制版本探测、握手的 `userAgent` 与兼容性清单选择 profile；实验字段需明确开启并有测试 |
| 建立线程 | `thread/start` 或已知 ID 的 `thread/resume`；验证响应的 thread、cwd、sandbox、审批策略、审批 reviewer 及版本支持的额外写入根。记录 `provider_thread_id` 及有效策略再启动 turn。0.174.0 可给后台新线程设置基于 run ID 的名称，使空历史可恢复；持久化请求成功与首次 turn 发送意图分别记账 |
| 提交 | 事务记录 `turn/start` 意图、消息关联和输入摘要后发送。用响应/通知关联 turn id，允许二者乱序。忽略非本 run/thread/turn 的状态回调。后续对话由服务在授权下显式继续 |
| 流式事件 | 消费 `turn/started`、`item/started`、`item/completed`、文本 delta、`thread/tokenUsage/updated`、`turn/completed`。按 schema 检测方法，生命周期及终结持久化；文本增量合并并有大小上限；进程退出与工具成功不直接推进 Task |
| 中断 | 写入取消意图后对正确的 thread/turn 发送 `turn/interrupt`，等待匹配终态或超时收尾。取消发生在 turn id 未知时等待短关联窗口，之后终止受管进程树并进行对账 |
| 恢复 | 为确定已结束进程的已知 thread 建立新连接，用 `thread/read(includeTurns=true)` 查询已知 turn 或明确匹配记录。后续交互用 `thread/resume`，重新验证生效策略。服务读取结果来对账，续写需新意图和明确权限 |
| 审查 | 在隔离审查目录启动独立只读 thread，使用 `review/start` 的兼容 target 和 `inline`，记录 `reviewThreadId` 与 turn。固定提交或已冻结内容交给 reviewer，结果成为审查建议 |

上下行分开关联，JSON RPC id 保留数字/字符串类型。每连接设帧长、待处理请求数、握手期限、输出队列限额和独立读写；reader 可在等待人工决策时继续读取。未知通知可限量记录，未知反向请求返回协议错误或按安全策略中止。Codex 服务端内部协议和平台端点各自版本化。参考 [Codex 协议声明](https://github.com/openai/codex/blob/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server-protocol/src/protocol/common.rs) · [Turn/Review 处理](https://github.com/openai/codex/blob/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server/src/request_processors/turn_processor.rs)。

### 5.2 审批、输入和用户接管

对命令、文件修改、权限升级、结构化用户问答及支持的 MCP 表单按版本解析；以 `run_id + generation + connection_epoch + typed_request_id` 关联，校验 thread/turn、选项和期限。服务生成平台 UUID 给客户端，接受带版本和幂等键的回复。事务记录决策后，只有原连接可发送对应响应。状态为 `pending → decided → sent → resolved`；`sent` 表示已交给本机管道，`resolved` 需要上游确认或可验证的后续状态。断开或者超时后未确认的请求进入过期/结果未知，后续运行须重新申请。未知输入、URL/device 流程或秘密问答显示阻塞原因，可在授权的独立交互通道处理。到期按协议拒绝或结束 turn。log、OSC、通知已读与审批无关。

操作台允许查看事件、回答问题、提交下一轮和取消。普通打开终端与交互 Codex 继续使用既有路径。后台 stdio 并无可供原生 TUI 直接接管的连接，首发通过结构化 Run 面板操作。将来若支持原生 TUI 附着，要求复用单一控制者、可撤销连接和审批归属验证。

## 6. Git Diff 与代码审查

- 定义对比模式。变更工作区使用 index 对 HEAD、工作目录对 index，以及单列 untracked；任务审查使用 `base_oid` 到冻结快照，包含任务提交、可审查的本地内容和模式变化。与最新目标分支重新比较时创建新快照并记录新基准。
- 冻结时要求平台写者退出并持有审查读保护。使用仓库的安全 Git 执行策略，生成独立临时 index 并从当前快照路径列表采样，捕获内容/mode/blob 到明确关联的私有 Git ref 或等效工件。任务审查采用固定内容，首发选用临时 index 生成 tree、以 `base_oid` 为父的专用提交与 `refs/wmcterm/reviews/<snapshot-id>`，让 reviewer 的 commit target 对应整个任务 Diff。记录 base、HEAD、tree/commit、diff 参数、摘要、路径编码和采集时间。重复检查 HEAD、index 与内容摘要，期间变更则重做捕获或报冲突。普通 checkout 的 index 和分支不被修改。未跟踪文件先列出，由审查策略与操作者确认纳入，忽略文件与超限文件明确标识。子模块展示 gitlink，符号链接按链接对象处理，禁止跟随读取目标。
- 获取 NUL 分隔状态及 rename 信息和有界 patch，禁用外部 diff/textconv，读取分块。UI 保留原生文件树、暂存状态、行号、hunk、分页、二进制/超限状态及搜索。行级评论存 `snapshot_id, file_id, side, line, hunk_context_hash`；另一快照无法可靠定位时显示过时。审查时不把潜在秘密工件复制给额外 backend，超限与省略项对操作者可见。
- 建议由独立只读 reviewer 针对快照生成。平台以固定基线和工件校验审查输出，人工通过必须携带 `snapshot_id` 和 Task revision 并再次确认待评内容。后续变化使审查过期。通过代表该快照达到任务验收条件；合并、推送与外部 issue 写回各为显式动作，首发交由交互 Git 流程执行。
- 工件以临时文件写入、校验、同步、原子替换后再发布数据库引用。Git ref 的创建及保留清理走操作意图与对账。快照有活动审查或运行引用时保留，对孤立工件按保留策略回收。[Git diff](https://git-scm.com/docs/git-diff) · [Codex review 协议](https://github.com/openai/codex/blob/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server-protocol/src/protocol/v2/review.rs)

## 7. 持久化、异常恢复与服务运行

### 7.1 SQLite 与互斥

P1 建立服务、项目、worktree、意图和事件。P2 建立 Agent/Workflow revisions、Task/Execution/Node/Run、Session/Turn、请求、产物和统计。P3 加入快照及审查，P4 加入周期计划。DDL、主键关系、索引、迁移及备份见[数据库设计](agent-orchestration-database.md)。运行认领事务重新校验任务的期望状态、依赖、资源和 scope。仍可能写磁盘的旧运行，即使记录为 uncertain，认领也保留至核实清理。

服务用 OS 文件锁或等效本机互斥键确保数据目录单实例，持锁后才处置旧 IPC 和执行迁移。用事务 CAS 与 epoch 阻断迟到的旧回调。持续心跳服务于观测与诊断，过期租约不赋予启动新写者的权限。已完成历史的命令幂等记录、事件、日志与工件按明确保留期清理；进行中的引用永远参与可达性判断。在数据库写失败、磁盘满或迁移失败时停止派发并展示诊断。升级前使用 SQLite backup API 创建一致备份；备份数据库及其引用工件，校验 schema 版本和摘要，回滚必须确认模式兼容或从匹配备份恢复。

### 7.2 启动和恢复矩阵

启动顺序为单实例锁 → 检查/迁移数据库 → 生成新的 daemon epoch → 识别、回收或隔离旧进程 → 对账未被隔离的 Git/工件/未提交操作 → 重建运行投影 → 开放派发。进程由 OS containment 管理，Linux 原型验证专属进程组及父死/进程树收尾机制，生产路径优先使用可核验的用户服务 cgroup 或独立受控进程管理，Windows 阶段验证 Job Object 和 kill-on-close。pid 与创建身份、运行/服务标识需匹配；平台无法证明旧进程已清场时保持 worktree 隔离。实现不回放已接受或送达不明的 turn。

| 现场 | 恢复动作 |
| --- | --- |
| GUI 断开、daemon 仍活跃 | 继续 run，审批仍可由其他受信客户端查看。GUI 重连从快照与游标增量恢复 |
| claim 后、已证明尚未执行任何外部操作 | 归还认领或恢复准备阶段，按预算重试 |
| 创建/删除 worktree 已发出、写库前崩溃 | 查询 Git path/ref/状态，并匹配预期；验证后重建结果，冲突则保留目录待处理 |
| 已知 thread 与 turn，终态可由上游查证 | 匹配已记录 run、thread、turn 及策略，补写终态。可查到历史部分不足以确认副作用时保留不确定状态 |
| `turn/start` 已发送但未落 turn id、或审批响应部分送达 | 优先以唯一关联证据查证；无可靠关联时标记 `uncertain`，展示历史与 Diff，人工决定接受现状或开启新尝试 |
| daemon、App Server 或机器崩溃，运行或审批进程未能证明已退出 | 停止该 worktree 派发，撤销旧连接的可回复性，查证进程、线程和工件；恢复需满足旧进程终结或可靠隔离 |
| 数据库损坏/版本过新，Git 元数据被移动，凭据失效 | 阻止相关派发并报告可操作原因。通过一致性备份、显式重新关联或重新登录恢复，保留诊断和用户文件 |

数据库事务内部提供原子语义，Git/子进程等外部操作采用意图、幂等操作和恢复时对账。已保存的 Codex 历史可以继续，活跃 turn 在服务崩溃后的现场不能作为承诺。平台支持无 GUI 执行与可验证的恢复，不以自动重发输入换取表面连续性。

### 7.3 服务 API、展示和运行

入口 `wmctermd run` 用前台方式交给用户或服务管理器监督。建议 CLI 提供 `wmcterm service start/status/stop`，并以 `wmcterm project/worktree/task/run/review ...` 路由到 daemon。UI 只在明确动作时调用服务启动。正常停机先禁派、持久化意图，按 drain 或 cancel 策略有界收尾并回收子进程，超时保留诊断。Linux 先用当前用户私有 runtime 目录和 socket，Windows 方向为同用户 ACL 的命名管道；GUI RPC 仍使用现有传输。端点与数据库分离，避免从现有 Unix IPC 的无条件 unlink 路径直接启动 daemon。服务正常停止或被杀后启用新的 epoch。

[API](agent-orchestration-api.md)定义 JSON-RPC 帧、方法、错误码、版本协商与事件契约。写入通过幂等键和 revision，外部操作通过 operation id 追踪。P1/P2 先使用 snapshot 与 events.list 续读，按负载需求开放基于同一游标的 push。持久业务事件与模型输出分别限制，原始凭据和秘密回答保护方案见[安全设计](agent-orchestration-security.md)。

项目列表呈现工作目录和分支；Task 面板呈现 DAG、运行时序、阻塞/重试原因、审批和审查；现有通知可跳转到对象，读状态原样保持。UI RPC 批次经 worker 拉取并利用事件代理，任何 Git、数据库和 App Server I/O 均离开 winit 事件循环。新增动作进入动作注册表和中英文 i18n，兼容旧会话文件。服务故障时 GUI 的终端可继续使用，编排面板标记数据时间和连接状态。

### 7.4 建议的首发预算与验证边界

首发默认值为设计参数，P0 用基准机与 fixture 校准。建议默认 4 个活动 Run、每项目 2 个；启动握手 15 s、运行 30 min、审批 5 min、取消收尾 10 s；本机业务帧 1 MiB、单页 200 条；文本日志每 run 8 MiB、Diff 普通预览每文件 512 KiB，并提供截断指示。事件高负载时可合并显示增量，保留状态和审计。默认活动任务上限、保留期和内存预算见[开发路线](agent-orchestration-roadmap.md)的验证条件。

发布风险集中在权限绕过、旧写者并发、重复 turn、worktree 元数据不一致和供审内容变化。对应测试需跨数据库提交、外部 Git 操作、pipe 发送、审批回包和终止窗口注入故障。已有 Rust 验证、PTY/VT 兼容测试及隔离 GUI smoke 作为发布门。详细实现依赖与逐项判据见[任务清单](agent-orchestration-tasks.md)。


## 8. 架构决策与交叉评审

| 决策 | 已选方案及依据 | 备选与风险 |
| --- | --- | --- |
| D1 daemon 生命周期 | 独立单用户进程持有 Task、进程与审批。现有 app RPC 和 Codex TUI 都受窗体或根进程生命周期约束 | GUI 内线程改动较小，但断窗会失去所有权。独立服务增加端点发现、启停及版本协商，使用本机 RPC 解决 |
| D2 Provider 边界 | Rust 静态 registry + 小范围类型适配器，首期只交付 Codex；通过发行二进制、生成 schema 与真实 fixture 验证 | 直接嵌入 Codex crate 会耦合其内部发布；通用启动脚本难以保证可能的 turn 与审批状态。静态接入的维护成本由每个 provider 的版本门承担 |
| D3 持久化 | SQLite WAL 单写者、状态与事件同事务、操作意图独立对账 | JSON 文件适合现有 UI 快照，无法自然表达跨对象写原子性。外部数据库和队列增加部署对象。SQLite 容量与备份风险由实测及一致性恢复处理 |
| D4 Git 隔离 | 本机 Git CLI + Worktree，受控 Git worker 专管元数据 | 独立 clone 可强化 Git 元数据隔离但带来磁盘和同步开销；libgit2 增加宿主兼容差异。Worktree 的共享区必须通过运行时验证保护 |
| D5 流程与阶段 | 内置单节点和 TOML DAG 共用一个 Execution 状态机 | 独立单 Agent 状态库有重复迁移风险；采用脚本 DSL 更灵活但扩大执行面。P2 暂不开放条件、并行及周期 |
| D6 交互和审查 | 原生视图、安全的本机快照/事件同步、独立只读 reviewer 与固定 Git 快照 | TUI 直连会改变审批归属，Web 前端增加运行与安全边界，动态分支审查存在内容漂移。固定快照增加保留和清理成本 |
| D7 恢复 | 按外部证据兑现；未确认发送不重放。认领退出按 OS scope 核验 | 激进超时重试提高吞吐但可能重复副作用。保守模式会引入待协调任务，须在 UI/CLI 可定位 |
| D8 平台适配 | Linux 先验收；Windows/macOS 使用各自能力验证结果启用 | 强行定义跨平台最低安全能力会弱化后台准入。平台能力缺失时保留终端及可用读接口 |

交叉评审已明确 Task 与 Execution 分工、P2 与 P3 审查边界、旧 Git 路径歧义、关窗与后台进程所有权、重启清场顺序和事件 cursor 兼容约定。以本表所链接的专项契约、迁移顺序和路线阶段做后续实现。可完成性证据和当前宿主限制见[验证矩阵](agent-orchestration-security.md#6-已执行的技术验证与剩余门槛)。


### P1 实现约束

Task、Execution、Node 和具体 Worktree 的后续绑定及 uncertain 准入以[领域模型](agent-orchestration-domain.md#worktree-绑定与重跑准入)为准。P1 交付项目级暂停和 Git 操作意图；全局调度开关、Task 派发和 transcript 存储按 P2 的独立安全准入启用。P1 进程不接收后台 Agent 执行请求。

P1 实现将 SQLite 控制和 Git 意图处理串行化，采用有界的本机连接线程。Git 变更在操作意图提交后执行。用于预检的 Git 探测有超时和输出上限，当前部分探测运行在串行命令的事务内。Tokio、运行器进程范围以及后台执行控制留在后续阶段。锁由 Linux daemon 打开并由 Git 继承；崩溃后尚在执行的旧 Git 持锁时，新 daemon 不能开始对账。重启会核对未完成意图与已登记的 ready Worktree。外部移动或身份变化保留记录并标记 `needs_attention`。
