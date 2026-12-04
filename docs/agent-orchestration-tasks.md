# wmcterm AI Agent 工程平台实施任务

配套文档为[架构设计](agent-orchestration-design.md)和[开发路线](agent-orchestration-roadmap.md)。任务项用 ID 表达依赖。验收应记录提交、工具/平台版本、复现命令与结果。首发定义为 Linux 的本地单用户平台，Windows、macOS 后台支持与 issue 导入按 P5 独立确认。专项契约和当前实测范围从[架构设计索引](agent-orchestration-design.md)进入。

## P0 源码分析、设计与实施探针

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P0-01 | 三库源码审计、设计、路线及任务清单 | — | 三库固定提交与本机工具版本可查；九份文档交叉审查，重大决策有备选和风险；本阶段十二项专题和原有十项能力均有任务覆盖 |
| P0-02 | Git/Codex 兼容性 fixture 与探针记录 | P0-01 | 记录 Git 普通和 NUL 列表各自适用版本；用 0.174.0 生成 schema 并完成 stdio initialize、非模型线程启动/恢复、回环模型 turn/继续/中断；反向请求与 review 逐版本给出支持证据 |
| P0-03 | Linux 生命周期与隔离验证方案、依赖构建记录 | P0-01 | 记录进程树与合成目录探针、真实后台隔离所需宿主能力；Rust 1.90 检查 SQLite/Tokio 方案，给出 Windows/macOS 验证矩阵 |

P0-01 交付九份文档。P0-02/03 当前证据覆盖生成 schema、真实 Codex 协议、Git Worktree 兼容性、合成进程树和目录隔离、设计 DDL 的事务与约束。命令审批拒绝及原连接确认已通过回环实测；真实 cgroup、网络隔离、其它审批类型与异常路径与 Windows/macOS 原生运行需另验。P1 允许先构建基本服务与 Git 模块，后台执行开放依赖 P2 实际隔离门。

P1 基础准入以 P0-01 和 Git/SQLite 可行性为准。P0-03 的执行隔离证据归 P2 Agent 执行准入。

## P1 域模型、存储、Project 与 Worktree

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P1-01 | 新域 crate。定义 UUID 类型、状态转换、命令、revision、事件和错误 | P0-01 | 表驱动覆盖合法/非法转换、取消优先、依赖失败及旧 generation 拒绝，域单测无需窗口、Git、Codex |
| P1-02 | SQLite migrations、串行事务 actor、事件序列和幂等记录 | P1-01 | 空库与上一版本快照可加载；并发同键成功一次，异参冲突；发送重放可幂等处理、event seq 单调；迁移失败、磁盘满与恢复备份均有可核实结果 |
| P1-03 | 独立 daemon 启停、锁、能力握手、local RPC、read model 游标 | P1-02 | 双启动保持一个实例；旧 socket 可安全接管；越权/超长/版本不兼容 frame 被拒；断线后续读或触发全量快照；独立编译无需 GPU |
| P1-04 | Git 命令执行器与路径、ref、超时/输出策略 | P0-02 | 临时仓库验证至少两种列表能力；空格/中文/引号/non-UTF-8 路径按平台测试；旧 Git 的原始换行造成歧义时 fail closed；超时回收子进程，拒绝未知路径和不可解析 Git 输出 |
| P1-05 | Project 注册、更新、归档、目录重联及可信策略 | P1-02、P1-04 | linked worktree 与主仓库去重；独立 clone 可区分；失联、替换和归档暂停派发；旧 `.wmcterm.toml` 行为可回归，后台注册不会触发旧启动命令 |
| P1-06 | Worktree 创建、列举、认领、移除与清理预检 | P1-05 | 基准 OID 固定；仓库级 Git 变更串行；路径碰撞/脏/未跟踪/忽略/锁定/活跃时准确报错；普通移除保留分支，主 checkout 状态不变 |
| P1-07 | 外部 Git 操作意图与重启对账 | P1-06、P1-03 | 在命令前、成功后未写库及部分成功时杀 daemon，重启后无重复对象或误删；孤立目录与冲突可追溯 |
| P1-08 | 项目/目录 CLI 与 GUI 项目导航 | P1-05、P1-06、P1-03 | CLI/GUI 展示同一版本；选择显式 Project/Worktree；非焦点操作校验原子生效；原生终端可脱离 daemon 使用 |

## P2 Task、Scheduler 与 Codex 后台

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P2-00 | Provider registry/port、能力协商数据结构、Agent Definition revision 与内置单节点模板 | P1-01、P1-02、P0-02 | Codex/Fake 注入同接口，预留其它 provider key；拒绝未知 profile、越权、非法模型或必需能力缺失；在 P2 直接实例化 Execution/Node |
| P2-01 | Codex stdio transport、版本配置、有限类型的请求与通知解析 | P2-00、P0-02 | 握手/分片/乱序/超限/未知反向请求 fixture 通过；区分数字和字符串 request ID；stderr 独立、有限 |
| P2-02 | Codex 线程读/启/续、turn 启/停、事件投影与生效权限验证 | P2-01 | profile、cwd、workspace root、sandbox、reviewer 不一致时拒绝启动；失败 turn 可区分于成功；旧通知与未注册子线程不推进任务 |
| P2-03 | Runner supervisor、进程 containment、启动/停止/等待处理 | P2-02、P0-03、P1-07 | 关闭 GUI 后运行继续；正常退出或超时终结整个受管进程树；无法核实旧进程归属时阻断第二写者；真实宿主验证工具对 credential、socket、Git 元数据和网络的隔离 |
| P2-04 | 后台审批、输入、请求账本及 GUI/CLI 回复 | P2-02、P1-03 | 并发重复、超时、断开、取消或 stale epoch 都不重复发送有效决策；回复从原连接回送；通知标记已读不改变请求 |
| P2-05 | Task 创建、冻结、入队、版本修改、取消、重试和依赖存储 | P1-07、P2-00 | 双客户端版本冲突可复现；重复入队同结果；成功记录不可改写；按显式 ID 查询，支持跨任务依赖校验、拓扑无环 |
| P2-06 | 授予运行槽与写租约，处理按时投递、优先级、退避和资源上限 | P2-05、P2-03 | 合成时钟验证公平顺序、暂停、not-before、取消与重试分类；突发入队中满足全局/项目/worktree 上限；未知效果无自动重发 |
| P2-07 | Codex 和任务恢复、对账指令、备份及磁盘失败路径 | P2-06、P2-04、P1-07 | 覆盖 claim 前后、turn 发送前后、审批决策发送前后和终态落库前后；可证实状态自动修复，未知结果标记 `uncertain`，现有文件保留 |
| P2-08 | 原生 Task/Run 面板、输入/审批、继续、取消及状态提示 | P2-04、P2-06、P1-08 | 中文英文、组合字符和已有焦点交互通过；打开/关闭/重启 GUI 不影响后台所有权；无服务时终端路径仍可用 |
| P2-10 | 服务观测、指标、Token 记账与有界输出 | P2-02、P2-06、P1-03 | 结构化日志脱敏；同一 turn 重复用量通知不会累计两次；失败、排队、资源来源和不支持能力有诊断；慢客户端可按游标同步 |
| P2-09 | 单 Agent 端到端及兼容性 smoke | P2-07、P2-08、P2-10 | 在隔离临时项目覆盖创建→队列→执行→人工交互→恢复→结束；既有 managed Codex、Claude、IPC、PTY/VT 基本行为通过仓库回归 |


## P3 Diff 与代码审查

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P3-01 | Git 变更模型、冻结快照、工件/ref 生命周期、分页 Diff | P1-07、P2-09 | 核对 staged/unstaged/untracked、rename、二进制、gitlink、symlink、截断与路径编码；并发修改可诊断；临时 index 不污染普通 index |
| P3-02 | 原生 Diff 视图、文件导航、hunk、审查评论 | P3-01、P2-08 | 大 patch 懒加载/有界，稳定行号与版本锚点；无可靠映射时保留过时评论，新增动作可配置，界面中英文一致 |
| P3-03 | Codex 只读 reviewer、结果与超时处理 | P3-01、P2-02、P2-04 | 以锁定的内容版本启动独立 thread 及 `review/start`，对 0.174.0 验证 inline；身份/策略不符拒绝，结果附快照、run、turn |
| P3-04 | 单 Agent 人工审查门、快照失效、冲突和复审 | P3-02、P3-03 | 新变更使旧通过失效；两个客户端的旧版本决策无法覆盖当前审查；审查通过时确认对应内容，push/merge 留给明确操作 |
| P3-05 | Diff/审查 E2E 和资源限制 | P3-04 | 大仓库或大文件 fixture 在路线图预算内；超限可见；服务在 checkpoint 或快照引用变更时崩溃可对账 |

## P4 多 Agent 工作流及周期计划

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P4-01 | TOML workflow schema、DAG 编译、版本快照与模板校验 | P2-00、P2-05、P3-05 | 重名、环、依赖缺失、非法资源与不支持版本有定位诊断；运行中定义修改不影响已冻结 revision |
| P4-02 | DAG 执行、角色约束、工件传播、失败及取消 | P4-01、P2-07、P3-01 | 用 fixture 证明隔离节点、依赖与并行边；部分节点完成后重启不重跑已成功节点；取消阻止下游越权继续 |
| P4-03 | plan/implement/test/review、人审模板与节点 UI | P4-02、P3-04 | 同一版本同时用于验证与审查，有一个必需失败时无通过状态；修订批次建立新的快照与待验证节点 |
| P4-04 | 并行写分支汇合与冲突恢复 | P4-02、P1-07 | 并行节点独立目录和分支；受控 integration 使用明确 OID；冲突阻塞后可审、可继续，保存原分支与工件 |
| P4-05 | 定时计划存储、UTC 周期、离线合并与控制入口 | P2-06、P1-03 | 重复 tick、并发唤醒、服务重启及 UTC 时间调整不重复入队；暂停与恢复可追溯；离线至多补跑一次 |
| P4-06 | 多节点故障注入和压力验收 | P4-03、P4-04、P4-05、P2-10 | 按路线图性能预算运行；100 条未终结操作恢复场景中零重复写者、零重复活跃节点，旧租约未查证时仍隔离 |

## P5 运维、发布与平台扩展

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P5-01 | Linux 服务管理模板、日志轮转、诊断、升级备份、发布包 | P3-05、P4-06 | 前台与用户服务可启动/停止；升级、回滚、迁移失败、日志限额和无 GUI 运行通过；安装脚本与文档一致 |
| P5-02 | Windows daemon 端点、ACL、Job Object、路径与进程收尾 | P2-09、P0-03 | Windows 原生运行测试同用户连接、拒绝其他用户、单实例、kill-on-close、Unicode 路径及 SQLite；附 Windows GNU 编译记录 |
| P5-03 | 文档、能力清单、CLI 帮助、集成 skill 和发布 smoke | P5-01 | README、架构文档、CLI/RPC、测试脚本、bundled skill 一致；仓库四项 Rust 验证、daemon release 构建及已支持平台 smoke 有报告 |
| P5-04 | 可选 Tracker 适配及同步诊断 | P2-07 | 外部键幂等、版本冲突、源状态失效、速率限制和读取失败均可复现；本地创建与外部导入共享同一调度规则 |
| P5-05 | macOS GUI/IPC 与后台能力验证 | P2-09、P0-03 | 真实 macOS 记录 launchd/peer UID/APFS/原生终端。仅在沙箱及写者清理门达标时开启对应后台能力 |


## 能力与验收索引

| 需求 | 实现主任务 | 收口验收 |
| --- | --- | --- |
| Project 项目管理 | P1-05、P1-08 | P1 注册、目录重联与旧工作区回归 |
| Git Worktree 管理 | P1-04、P1-06、P1-07 | P1 Git 兼容与 crash 对账 |
| Codex App Server 深度集成 | P2-01、P2-02、P2-04、P3-03 | P2-09、P3-05 |
| Agent 后台运行 | P2-03、P2-08 | P2-09、P5-01 |
| Task 任务管理 | P2-05、P2-08 | P2-09 |
| Scheduler 任务调度 | P2-06、P4-05 | P4-06 |
| 多 Agent 工作流编排 | P4-01 至 P4-04 | P4-06 |
| Git Diff 与代码审查 | P3-01 至 P3-04 | P3-05 |
| 任务持久化与异常恢复 | P1-02、P1-07、P2-07 | P2-09、P4-06、P5-01 |
| 独立后台服务 | P1-03、P5-01、P5-02 | P5-03 及各平台实际验证 |


## 详细设计专题索引

| 专题 | 实现任务 | 验收依据 |
| --- | --- | --- |
| Provider 接口与扩展 | P2-00、P2-01 | 静态 registry、能力缺失、版本拒绝、Fake fixture |
| Agent Definition | P2-00、P4-01 | 发布/撤销、有效策略与冻结 revision |
| Workflow DSL | P2-00、P4-01～P4-06 | 单节点基线、示例拓扑、条件/产物/回放 |
| 数据库 | P1-02、P2-07、P3-01、P4-05 | DDL、唯一约束、故障注入、备份恢复 |
| 领域模型 | P1-01、P2-05、P4-02 | 转移、版本、跨对象约束 |
| IPC/RPC | P1-03、P2-10 | 握手、幂等、错误、事件游标 |
| Codex 协议 | P2-01～P2-04、P2-07、P3-03 | 真实 fixture、确认、取消、重连及冷恢复 |
| 隔离和进程 | P0-03、P2-03、P5-01 | 读写、网络、进程证据和 Git 保护 |
| GUI | P1-08、P2-08、P3-02、P4-03 | 中英文、快照、焦点、原生回归 |
| 平台 | P5-01、P5-02、P5-05 | 真实三系统与独立能力门 |
| 观测诊断 | P2-10、P5-01 | 日志与事件、Token、资源、故障定位 |
| 可行性验证 | P0-02、P0-03、P2-09、P4-06 | 固定版本、本机可重复探针和发布环境验收 |

## P1 实施与验收记录

实现基线为 Git `f201ccc`，版本 `0.1.1`，保留工作区已有的九份设计稿。构建与验收对象为 Linux。P1 已实现的任务边界如下。

| 任务 | 实际实现位置 | 验证与结果 |
| --- | --- | --- |
| P1-01 | `crates/wmcterm-orchestration`。域 ID、Worktree 状态、Project/Worktree DTO、本机客户端和帧上限 | `transitions_and_frame_bounds` 通过。Task/Execution/Node 与 Worktree 的绑定及取消/代际规则已收敛到设计，执行逻辑归 P2 |
| P1-02 | `crates/wmcterm-daemon/src/{0001.sql,store.rs}`。WAL、事务、迁移校验、事件、幂等 | `migration_reopen_and_rollback` 通过，覆盖持久重开、事务回滚、幂等重放、备份读取、页数限制导致的磁盘满及过新版本拒绝 |
| P1-03 | `crates/wmcterm-daemon/src/main.rs`、`wmcterm-orchestration`。独立 daemon、数据目录锁、Unix peer UID、握手、受限响应、事件续读 | 独立 Release 构建与 IPC 端到端通过；双实例拒绝，服务重启后可续读。daemon 依赖树无 GUI/GPU |
| P1-04 | `crates/wmcterm-git`。argv、超时与容量限制、配置检查、Git 目录身份与列表格式 | `list_formats` 通过，含 NUL 与旧格式歧义 fixture；Git 2.34.1 的真实非 NUL 路径由端到端通过 |
| P1-05 | `crates/wmcterm-daemon/src/service.rs`、`src/orchestration_cli.rs`。项目注册、查询、状态更新和身份核验 | CLI 注册与按 ID 查询通过，linked checkout 去重；暂停后拒绝创建，恢复后重新可用；旧 revision 被拒 |
| P1-06 | `wmcterm-git`、`service.rs`。固定 base、Worktree 创建/查询/删除预检、变更期间认领 | 真实 Git smoke 通过，验证重复提交仅一个对象、脏目录保留、清理保留分支、主 checkout 保持干净 |
| P1-07 | `service.rs`、`main.rs`。提交意图后外部执行、旧进程继承锁、启动对账 | 强制终止 daemon 的 smoke 覆盖已完成 Git 操作和冲突路径；重启还检查登记 Worktree 的目录与仓库身份 |
| P1-08 | `src/{main,orchestration_cli}.rs`、`wmcterm-app`、`wmcterm-core`。CLI、命令面板和原生 Workspace 路由 | Xvfb smoke 选择已注册项目后，原 GUI RPC 显示对应 Workspace 名称与 cwd；现有终端和窗口回归通过 |

共用验证命令为 `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo test --offline --workspace`、`cargo build --offline --release --bin wmcterm`、`cargo build --offline --release -p wmcterm-daemon`、`xvfb-run -a python3 scripts/orchestration-p1-smoke.py --gui`。终端回归执行 `scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh target/debug/wmcterm` 和 `scripts/window-state-smoke.sh`。格式、源码、文档迁移 DDL 和工作树 diff 均有独立检查。

实现取舍与剩余风险：

- 连接一次握手、一次业务请求，读模型通过短轮询及 ID 游标。push 订阅、事件裁剪、自动备份恢复命令与历史迁移版本留给后续阶段，P1 只带首版迁移。
- Git 模块实测 Linux Git 2.34.1；新版 NUL 列举走解析 fixture。本地其他工具同时直接改变 Git 工作目录的风险由预检、普通 Git 删除、安全校验与重启对账缩小。未核实的状态保留目录，等待人工处理。
- 安全准入与基础开发分开。P1 不注册后台 Agent、全局 Scheduler 或 Task 运行方法。项目暂停已持久化。执行绑定、进程/副作用协调、transcript 恢复边界在设计中定义，后台准入仍待真实隔离验证。
- 平台验收为 Linux，未运行 Windows、macOS 及跨平台打包检查。Unix peer UID 已实现，当前 smoke 同用户运行，未实测跨用户拒绝。依赖检查保留了仓库已有的 manifest 警告。

### P1 收口复核

复核了 P1-01～P1-08 的源码入口、迁移和上述验收。版本仍为 `0.1.1`，基线 `f201ccc`，构建环境 Linux 6.8.0-151-generic、Rust 1.100.1。P1 改动限于三个新 crate、CLI、原生项目导航、构建清单、文档及隔离 smoke。原 P1 格式、Clippy、477 项工作区测试、双 Release 构建、UI/runtime/window-state smoke 的结果继续保留。

- `xvfb-run -a python3 scripts/orchestration-p1-smoke.py --gui` 使用 Git 2.34.1，通过三阶段恢复测试。持久的无冲突 planned 意图在重启时执行。dispatching 阶段杀 daemon 且旧 Git 仍持锁时拒绝新实例，旧进程退出后接管并保留 uncertain。Git 已成功但未入库时，通过实际路径、ref 和 HEAD 核实并补记完成。
- 在临时目录用 Git 2.47.3 源码构建真实 Git，`python3 scripts/orchestration-p1-smoke.py --require-nul` 通过。断言 NUL 列表保留含空格、中文、引号与换行的外部 Worktree 路径，随后在同库运行 daemon 操作及恢复。
- 跨用户 IPC 未通过实测。当前 UID 为 1000，默认沙箱禁止提权，宿主 `sudo -n -u nobody id` 需要密码，`newuidmap/newgidmap` 缺失，宿主 `unshare` 不支持 `--map-auto`。源码复核确认实际采用私有路径权限和 `SO_PEERCRED`。这项缺口不阻塞 P2-A 的协议和 Fake 验证，仍是生产后台启用前的验收项。
