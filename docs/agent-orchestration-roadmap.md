# wmcterm AI Agent 工程平台开发路线

[架构设计](agent-orchestration-design.md)定义系统契约，[实施任务](agent-orchestration-tasks.md)定义交付件与验收用例。当前处于 P0 详细设计、交叉评审和隔离验证。九份设计文档已定义实现边界；探针结果和未验证门槛见[安全与验证](agent-orchestration-security.md#6-已执行的技术验证与剩余门槛)。P1～P5 为后续实施。

## 1. 交付阶段

| 阶段 | 主题 | 实施顺序 | 退出条件 |
| --- | --- | --- | --- |
| P0 | 设计基线与兼容性验证 | 固定三库版本，明确域/协议/状态契约，验证 Git、Codex、进程隔离与本机 IPC 的最小路径 | 设计中的十项能力都有任务与验收用例；实施前通过版本、进程归属及权限探针，关键取舍可由 fixture 重现 |
| P1 | 服务和 Git 基础 | 域模型 → SQLite/迁移 → `wmctermd` 与 IPC → Project/Worktree CLI → Git 与数据库对账 | Linux 上双启动只有一个所有者；进程重启后项目和 worktree 可查；故障不会误删除、误采用或重复创建目录 |
| P2 | 单 Agent 后台闭环 | Provider/Codex stdio 与 Agent Definition → runner 监督 → 审批与输入 → Task/单节点 Execution → 调度/恢复 → 原生任务面板 | 从 CLI 或 GUI 创建任务后，无 GUI 也能运行；重开 GUI 找回任务；审批、取消及服务崩溃都能落到可解释状态 |
| P3 | 版本化 Diff 与审查 | Git 对比及快照 → 原生 Diff → Codex 只读审查 → 人工验收门 | 从任务直接打开精确快照，审查及评论与内容版本一致；有变更时旧审查失效，主工作目录不被平台操作修改 |
| P4 | 多 Agent 与调度扩展 | DAG 编译与固定版本 → 串/并发、依赖及取消 → 人工 gate → 分支结果汇合 → 周期计划 | 实施、测试、审查以同一产物版本协作；并行写入隔离；崩溃后重建 DAG 进度，周期触发去重 |
| P5 | 发布和平台扩展 | 容量、异常、打包、诊断 → Linux 用户服务 → Windows/macOS 平台验证 → 可选 issue 导入 | Linux 发布门通过；Windows/macOS 原终端功能分别通过回归，独立服务达到对应门槛再标记受支持；issue 集成经独立验收 |

从 P1 起按可演示的纵向功能推进。P1 的域、存储和 CLI 应先形成可端到端操作的最小服务。通过 P2 后可在 Linux 上小范围试用后台执行，P3 后具备带人工验收的单 Agent 工作流，P4 后形成多 Agent 产品闭环。GUI、Git 和 provider 的单元可分别开展，实现集成时以 daemon 契约与共享 fixture 为准。以一名熟悉项目的 Rust 开发者为假设，P1–P4 初步为 8–13 工程周，范围与依赖验证后重新估算，P5 的 Windows 与 macOS 交付单列。

## 2. 各阶段验收样例

### P0 审查与探针

- 源码评审复核 `launch_codex_teams` 的进程所有权、GUI IPC 端点、Symphony 调度和 workspace、Codex 方法与连接级请求。分析证据记录固定提交、schema 生成方式与本机版本。
- 实施探针在临时目录执行。Git 用 2.34.1 和一个具备 `worktree list --porcelain -z` 的版本验证解析。Codex 用发布版 0.174.0 生成 schema、进行 stdio 握手、启动和跨进程恢复不调用模型的线程。已核实命名后的恢复与未持久化线程的错误，随后以本机 SSE fixture 核实真实 turn 的启动、终结、继续和中断，并核实原连接上的命令审批拒绝和确认。其它审批类型、重连异常、更多 Git 版本和相应发布门仍待完成。
- 合成进程与 mount 沙箱已有实测。发布后台功能前证明服务用可核验的进程 containment 结束进程树，以及后台权限隔绝服务端点、仓库外文件及凭据。若隔离不足，允许迭代 Git/协议/数据模块，暂停后台产品开放。
- 基础准入覆盖固定源码、版本契约、SQLite 构建、Git 与本机 IPC，可独立启动 P1。后台执行准入独立检查实际 provider 工具沙箱、凭据与控制端点隔离、Git 元数据保护、网络及进程范围回收。缺少任一证据保持后台执行关闭，P1 项目与 Worktree 基础能力可继续交付。

### P1 本机服务与仓库

- 空数据目录启动后，注册项目、重启、重新注册同一仓库 linked worktree，项目身份稳定。独立 clone 保持独立。创建任务分支和目录，核对 base OID、Git 列表与主 checkout 状态。
- 并发请求创建同一目标，结果为一个有效 worktree 或可诊断的冲突。模拟创建成功后持久化前崩溃，重启后由意图识别同一目录和分支。
- 在路径含空格、中文、引号及受支持平台的换行/非 UTF-8 场景验证解析、显示与 ID 路由。异常目录、脏目录、同名枝、外部目录及 symlink 测试均保留现场。

### P2 单 Agent 运行闭环

- P2 使用内置单节点 workflow revision 与一个已发布的 Agent revision。Task 可仅执行后台单节点并完成，人工代码验收在 P3 模板启用。
- 对同一任务提交两次幂等入队请求，生成一条有效队列记录。关闭所有 GUI，在 fixture provider 下完成运行，重新打开 GUI 从快照和游标获取准确状态。
- 用两个客户端回复同一审批，请求产生一个有效决定；重复同值可重读结果，过期、错 run、错连接、未知选项被拒。可见文本过载时 pending 请求仍可处理。
- 测试全局 4 个活动 Run、项目 2 个、worktree 单写者的默认上限，合成时钟验证退避、优先级老化、队列暂停与公平轮转。受保护的终端读写、焦点和现有 Codex/Claude 交互回归通过。
- 在认领、发送 turn、确认终态三处分别强制退出 daemon 并重启。验证确定性重试、终态补记和不确定状态，符合[恢复矩阵](agent-orchestration-design.md#72-启动和恢复矩阵)。

### P3 按快照审查

- 用含暂存、未暂存、重命名、未跟踪、Unicode、符号链接、二进制、超限文件的 fixture 核对每类呈现。校验审查快照完整性、截断提示与 UI 行号。
- 固定指定目标与建议结果，后台 reviewer 使用只读线程；用户通过快照 A 后修改源 worktree，结果显示过期，快照 B 重新经过验证后才能通过。人工保留审查意见与结论的证据。
- 采集过程中变更 index、HEAD 或文件内容，结果为可验证的完整版本或冲突；原 index 与分支相同。

P3 的快照和审查由用户在 Task 打开后显式触发。截断、分页和帧时间在固定负载下分别采集。Linux 专项在无头虚拟显示中使用物理 Vulkan 适配器。P3-05 按同版本、同环境和同 PTY 负载下的暖机持续输出终端 p95 × 1.20 验收，并对照固定 P2 终端基线防止持续输出退化。历史空载基准、2.496 ms 门槛及未通过的记录继续留存。实测结果见 [P3 任务矩阵](agent-orchestration-tasks.md#p3-diff-与代码审查)。

### P4 多 Agent 与计划

- 版本化工作流支持 plan → implement → 并行 test/review → human gate。非法依赖、环、自引用、超预算、非法产物和越权工作区策略在入队前被拒。
- 双并行实现节点得到不同 worktree，汇合节点遇到冲突时生成可处理状态；终止后的旁路 Agent 回调不复活节点。部分已完成流程在重启后按固定 revision 继续，成功节点保留工件。
- 周期规则调度跨重启和时钟调整验证每计划时刻唯一入队，离线合并一次补跑，暂停后不产生额外运行。

### P5 发布

- 在 Linux 宿主环境完成隔离 smoke、服务安装包验证、升级迁移、备份恢复、吞吐与内存验证。服务的安装/启用以显式用户动作触发并提供停止、诊断与卸载入口。初次安装与升级均验证旧 GUI 数据。
- Windows 先执行目标平台编译和现有终端兼容性；服务另行验证单实例、命名管道 ACL、Job Object、Windows 路径、SQLite 和退出清理。跨编译结果和真实 Windows 运行结果分别登记。
- macOS 先验证 launchd、Unix peer 校验、APFS 路径和终端兼容。后台写执行在真实沙箱及进程清理达标后开启。
- issue 导入在独立 feature gate 后实现。首个 provider 通过来源键去重、同步失败、源状态变化、不可用凭据与明确取消路径的验证。

## 3. 验证预算与分级

以下为首发目标，P0 固定基准环境与样本后保留测量结果。

| 测量项 | 初始标准 |
| --- | --- |
| 队列与接口 | 5000 条历史 Task、100 条就绪、4 条活动 run；本机分页列表 p95 ≤ 200 ms；有空闲槽时，从入队提交到认领 p95 ≤ 1 s，Git 与模型耗时另计 |
| 审批与重连 | 健康链路下，fixture 请求从落库到 GUI 可见 p95 ≤ 1 s；慢客户端后续重连可通过游标/快照补齐，终态与审批无丢失 |
| UI 主线程 | 同版本、同宿主及显示配置，以同一窗口、同一 PTY 输出速率和相同采样长度配对测量。持续输出及叠加 Diff 均预热，CPU 场景构建和渲染回调 p95 增长 ≤ 20%。持续终端 p95 同时须达到固定 P2 基线 `7148912` 的 7.421 ms 或更低。协议输出、输入回执、冷启动峰值和暖机 p99 各有独立记录，重 I/O 在 worker |
| 恢复时间 | 100 条未终结操作的健康本机 fixture，重启后 10 s 内状态接口可用；已核实对象在 30 s 内完成恢复或转为明确阻塞，未验证 worktree 保持隔离 |
| 数据增长 | 单 run 8 MiB 日志限额，P3 普通 Diff 预览单文件 96 KiB、快照 2 MiB；单页 ≤ 200；保留历史默认 30 天，起步总工件软配额 1 GiB，超额先回收无引用工件，再暂停新产出并报警 |
| 一致性 | 故障注入覆盖每个标记的事务/外部操作边界；同一节点零重复活动认领，同一 worktree 零重复平台写者，未确认操作无自动重放 |
| 兼容性 | Linux 本机 Git 2.34.1 与支持 `-z` 的版本；Codex 0.174.0 为首个 schema 基线，支持列表以发布二进制 smoke 实测为准 |

**执行层次**

1. PR 快速门覆盖状态机、虚拟时钟、Git 临时 fixture、JSON schema fixture、SQLite 迁移和幂等、IPC 及 stream parser。
2. Linux 集成门使用独立数据库、socket、Git 仓库和隔离 Codex home，完成真实 Git、mock provider、可控本机 Codex smoke 及反向请求测试。默认 fixture 不消耗模型 API 额度。
3. 发布门按仓库要求执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo build --release --bin wmcterm`，增加 `wmctermd` release 构建和相应 smoke，满足环境条件时运行现有 UI/runtime/window smoke、Windows 目标检查与打包。
4. 部署门在真实 Linux 用户会话、计划支持的 Windows/macOS 环境验证生命周期。受控真实模型测试作为兼容性补充，凭据、花费、运行目录与产物均可追踪。

## 4. 启用、迁移与回退

P1–P2 以显式入口开放服务。GUI 的 `state.json` 继续恢复现有布局、历史和交互 Agent；首次注册从磁盘探测仓库，用户主动绑定现有 Workspace。发布后在 Project 面板开放编排，禁用服务时保留数据库、worktree 与工件。已启用的任务按显式 stop 策略收尾。升级采用单实例、迁移前备份、迁移后校验；数据库回退按支持的 schema 或匹配备份办理。既有 GUI 启动和 IPC 路由独立验证。

跨阶段出现高风险时以对应功能门控制发布。Codex 协议漂移禁用不兼容 profile，孤儿进程无法核实则锁定该 worktree，Git 对账失败阻止目录变更，数据库不再可写则暂停派发。每个门均可由单独状态与诊断命令查询，整改完成后重新执行该阶段的异常验收。

### P2 Runtime 实施进度

Linux 临时隔离单元已证明共享 daemon 服务、Scheduler、Runner、Codex stdio 和持久状态可完成 CLI 单 Agent 流程。真实模型端由本机 SSE fixture 模拟，Codex 工具实际修改受管 Worktree。生产派发仍受安全门控制。下一验收边界是部署级模型网络与凭据、受限批准语义、生产异常协调、完整原生任务视图及在线最小任务。现有生产入口仍承载 P1 与任务目录功能。[任务与验证记录](agent-orchestration-tasks.md) · [Runtime 安全边界](agent-orchestration-security.md#8-daemon-管理的真实-codex-验收边界)

P2 收口已固定本地基线 `fba22f74f0e59e0bf633ab92a047c702a082d2a4`。当前补齐结构化输入、异常证据查询和可证明离线条件下的人工协调。正式上线门仍要求用户级 CPU 委托的活体验证、可验证的在线凭据与工具网络隔离、允许范围内的正向批准，以及独立原生 Task/Run 操作视图验收。派发能力维持关闭。[最新任务记录](agent-orchestration-tasks.md)

单用户方案保持当前 Linux UID 与现有 ChatGPT 账户。Agent Revision 已增加不可变资源上限，宿主检查支持对专用委托单元实际建立 cgroup。真实离线验收覆盖合成 provider 凭据和进程边界。现有用户管理器的活跃 CPU 委托、同账户专用登录、在线模型传输及正向批准仍是生产验收门。

2026-12-06 收口增加当前 Worktree 既有读权限的一次性正向审批，并将 Task/Run 投影移入独立 GPU 操作视图。离线发布证据继续与在线产品验收分开。前置条件为专用账户授权、有界模型通信路径和当前用户服务的持久 CPU 委托。

2026-12-07 在线前置检查发现固定 Codex 生成请求缺少事前 Token 硬限，线上未启动。独立用户临时服务、本机非转发端点及真实 App Server 用于验证该边界。生产路径还需要可核验的模型传输预算、专用账户授权和持久 CPU 委托。已完成的本地截止时间和 Token 统计参与 P2 回归。

通用发布门区分 cgroup 和运行实例数硬限制、Token 软预算、以及 Provider 自身的模型请求与传输重试能力。一次性线上路径可使用已有宿主 HTTPS 路由和同一账户的独立授权。真实在线验收、持久 CPU 委托和生产启用仍各自记录证据。

专用目录浏览器授权等待超时后，在线执行停在身份认证前置检查。已通过真实 Codex 本机 SSE、软预算和普通用户临时委托回归。在线试验和重启后的持久 CPU 委托验收仍在 P2 发布门内。

已通过专用账户的 `gpt-6.2-sol` 在线生成、工具写入和实际运行的八项隔离探针。该 Task 因 24,670 Token 超过约定软预算而失败。P2 仍待通过预算内在线任务和持久 CPU 委托复验。[实际验收记录](agent-orchestration-tasks.md#2026-12-07-codex-模型选择)

验收按功能、安全、统计及预算合规分别归档。自然完成与软预算结果现在分别记录，历史失败结论保留。下一发布边界为正式 Runner 启动与恢复、持久 CPU 委托及部署形态下的安全验收。生产后台派发继续关闭。

重启后的普通用户服务已通过 CPU、Memory、PIDs 的内核执行测试。发布版本 daemon 已接入共享 Launcher 的本机 SSE 模式。专用账号的生产在线入口仍受生产准入控制。

正式账户命令、受门禁的生产 Launcher、Release GUI 联合验收和 Transcript 容量及期限管理已就位。当前需在同一 Launcher 下验证专用账户及正式模型 HTTPS 路由，再复核生产准入。既有 24,670 Token 在线证据保留。[统一验收矩阵](agent-orchestration-tasks.md#正式账户发布启动与-transcript-生命周期)

Linux 单用户 P2 已完成。正式 Launcher 的专用 ChatGPT 账户单次在线验收通过，`gpt-6.2-sol` 实报 24,675 Token、预算 50,000。发布版普通用户服务已验证默认关闭与显式启用。旧 online Turn 的未知副作用保留写租约，存储故障与未核实的旧进程阻止新派发。本阶段停在 P2。[最终验收](agent-orchestration-tasks.md#p2-正式生产准入)

P4 已验收工作流目录、主 Worktree 串行 DAG、原生依赖视图和普通人工操作门；UTC 计划复用同一入队路径。冻结候选的完整角色流水线、并行分支汇合、容量与故障专项继续按 [P4 任务矩阵](agent-orchestration-tasks.md#p4-实施与验收矩阵) 跟踪。

### P4 并行实施进度

正式 Scheduler 已支持同一 Execution 的分支写节点同时认领独立 Worktree，并在单一事务中结算标量工件。Workflow 的 Token 软预算限制后续派发，保留既有 Run 结果。P4 结项仍以同候选测试和审查、受信 Git 汇合及冲突恢复、混合负载和完整故障验收为准，见[任务矩阵](agent-orchestration-tasks.md#p4-实施与验收矩阵)。

### P4 受控提交与汇合进度

已接入受控 Git 提交、双输入 Integration、节点暂停及资源预留。普通操作门记录固定候选 OID。五角色同候选验证、冲突人工续作、选择性重跑、专属物理 GPU 混合压力和完整故障矩阵继续纳入 P4 结项。

### Linux 单用户生产账户范围

生产每专用 ChatGPT 账户一个活动 App Server，经明确批准纳入本期范围。同账户同时启动多个生产 App Server 保留为后续增强。P4 结项仍以全部功能、恢复及性能验收矩阵为准。


### P4 项目配方、文件工件与重跑

项目测试配方以不可变修订发布，由可信 Worker 在冻结候选内执行。文件工件随测试结算事务写入 SQLite，消费校验同候选及声明的依赖。选择性重跑先预览依赖闭包，确认后创建新批次。真实本机 SSE、后台 Release GUI 和物理 GPU 输入回执专项的实际证据见 [P4 收口复验](agent-orchestration-tasks.md#p4-收口复验)。Linux 单用户 P4 已按批准范围结项。当前保留单账户单 App Server，未来增强和输入延迟观测作为后续事项。


### P5 Linux 发布候选

P5-01 与 P5-03 的 Linux 范围完成发布候选验收。交付用户级安装包、同源 Debian 包、systemd 用户服务、诊断和 SQLite 一致性备份。下一阶段由用户确定版本、发布及原生平台验收范围。Windows GNU 交叉检查通过，Windows 与 macOS 的原生运行和后台准入分别跟踪。Tracker 保留为可选事项。 [P5 实际验收矩阵](agent-orchestration-tasks.md#p5-linux-发布候选验收)
