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
| P3-05 | Diff/审查 E2E 和资源限制 | P3-04 | 大仓库或大文件 fixture 在路线图预算内；修订后的暖机配对性能标准及固定 P2 对照通过；超限可见；服务在 checkpoint 或快照引用变更时崩溃可对账 |

### Linux 实施与验收矩阵

基线为 `7148912`，实现与截图提交为 `2993a5e`。使用 Ubuntu、Git 2.34.1、Codex App Server 0.174.0 和发布版原生界面。Codex 测试连接本机 SSE，测试工作目录、SQLite、Socket 及用户服务单元均与实际项目分开。

| ID | 实施范围 | 实测结论 |
| --- | --- | --- |
| P3-01 | 受控 Git、三种比较模式、不可变快照、采集意图、容量与保留 | 通过固定版本、暂存与未暂存、重命名、删除、二进制、gitlink、symlink、特殊路径和分块读取。复核普通 index 和分支。并发采集保留完整版本或报冲突，SIGKILL 后恢复失败意图并可重新采集。 |
| P3-02 | 原生目录浏览、统一及并排 Diff、配置快捷键、hunk、分页、行及文件评论 | Release Xvfb 验证页面、稳定行号、导航和布局切换。Release GUI 提交文件级及新侧行评论，daemon 验证版本编辑、解决及固定锚点。原快照保留历史位置。 |
| P3-03 | 正式 Scheduler 与 Runner、只读 Reviewer、固定版本 inline review、结构化 Findings | 通过真实 App Server 本机 SSE。分别验证冷启动的独立运行、冻结文件可读、写操作被拒，且无效文件及行号停留在不可信原文。专项实测 8 秒时限，部分响应后在 8.07 秒进入 uncertain，旧写租约保留。 |
| P3-04 | 人审决定、旧版本保护、重新验证、请求修改和复审 | Fake E2E 通过并发决定冲突、修改后新批次和复审，以及后续采集使旧批准过时。真实 Reviewer 在 Release GUI 通过人工批准、内容复核和关窗重开。外部工作目录变化由下一次采集观察。使用仍有效的旧 revision 提交决定时，独立复采拒绝已经变化的内容。批准绑定原快照。 |
| P3-05 | Git 到人审闭环、容量、恢复、客户端与既有终端回归 | 通过。Fake 和真实 Codex 本机 SSE 覆盖约 14.5 MB 改动文件、257 个额外文件触发容量限制、36 次并发不可变读（最慢 0.030 s）、慢客户端和 SIGKILL。修订后的物理 GPU 配对复验增长 8.191%，固定 P2 对照通过。历史 2.496 ms 门槛未通过的记录保留。 |

#### 实际验证命令和结果

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过；保留工作区已有的未使用依赖 manifest 提示 |
| `cargo clippy -p wmcterm-daemon --all-targets --features runtime-fixture -- -D warnings` | 通过 |
| `cargo test --workspace` | 宿主执行通过，492 通过、0 失败、4 忽略。默认执行沙箱下 Claude 的 Unix Socket 用例曾返回 `EPERM`，宿主重跑通过 |
| `cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd` | 两个发布版构建通过 |
| `cargo build -p wmcterm-daemon --features runtime-fixture --example wmctermd-runtime-fixture` | 通过 |
| `python3 -B scripts/orchestration-p1-smoke.py target/release/wmctermd target/release/wmcterm` | 通过 |
| `scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh`、`scripts/window-state-smoke.sh` | 通过 |
| `scripts/orchestration-diff-smoke.py --cli target/release/wmcterm --fixture target/debug/examples/wmctermd-runtime-fixture --screenshots docs/screenshots/p3` | Fake 审查、不可变读取、评论、并发决定、复审、保留、容量与采集恢复通过 |
| `scripts/orchestration-runtime-smoke.py --unit UNIT --cli target/release/wmcterm --daemon target/release/wmctermd --codex CODEX --review-only --review-screenshot docs/screenshots/p3/review.png` | 在委托 cpu、memory、pids 的用户单元和私有网络中通过，使用真实 0.174.0 App Server、正式 daemon/Runner、Release GUI 与本机 SSE |
| 同一 Runtime smoke 使用 `--gui` | P2 正式 Runner、资源及网络隔离、审批及继续、超时、取消、不确定状态、跨单元恢复和原生 GUI 回归通过 |

运行 P3 Release Codex 验收时提供唯一 `UNIT` 名称及已验证的 Codex 绝对路径，在 `systemd-run --user --slice=-.slice --wait --pipe --collect` 下启用 `Delegate=cpu memory pids`、`KillMode=control-group`、`PrivateUsers=yes`、`PrivateNetwork=yes` 和 `RuntimeMaxSec=95s`。P2 回归使用 175s。

主要源码位于 [Git 冻结](../crates/wmcterm-git/src/diff.rs)、[快照服务](../crates/wmcterm-daemon/src/diff.rs)、[Reviewer](../crates/wmcterm-daemon/src/review.rs)、[Codex 适配](../crates/wmcterm-codex/src/headless.rs)、[原生视图](../crates/wmcterm-app/src/orchestration_browser.rs) 和 [CLI](../src/orchestration_cli.rs)。兼容升级由 [迁移 0004](../crates/wmcterm-daemon/src/0004.sql) 完成，测试从真实 P2 schema 升级并校验旧 migration checksum 和已持久化 Task。截图来自 Release wgpu 原生 GUI 的 Xvfb 软件 GL 会话。[统一 Diff](screenshots/p3/diff.png) · [并排 Diff](screenshots/p3/diff-side-by-side.png) · [真实 Codex 审查](screenshots/p3/review.png)

P3 沿用 P2 的默认关闭及用户显式启用，并采用临时私有 Git pack 代替在用户仓库落审查 ref。受限快照可显示 patch 而缺少 Reviewer 工件。Linux 本机通过协议、工具和产品功能闭环。阶段验收保留表中的物理 GPU 帧时间门槛。本轮未消耗在线模型额度，也未开展 P4。

### P3 专项复核

专项基线为 `2993a5e` 和 `c1a11bb`，专项源码和测试提交为 `2e3d21b`。保持 Linux 单用户部署、现有 P2 生产 opt-in 和只读 Reviewer 边界。验收使用独立 Git 仓库、SQLite、账户目录、Socket 及本机 SSE，沿用原有三张 Release GUI 截图。

| 复核 | 实测结果 |
| --- | --- |
| Reviewer 挂起 | Codex 0.174.0 App Server 接收冻结 commit，工具启动子进程后，SSE 发送部分输出并挂起。8.07 秒进入 `uncertain`；当时观测到 cgroup 内有 3 个进程，结束后 scope 清空。Diff patch 与原 Agent Run 保持一致。未产生完整结果或决定，Task 与 Execution 保持 blocked。写租约保留，脏证据下的 `run.reconcile` 被拒，Reviewer Node 仅包含一次 Run |
| 决定绑定 | 两客户端并发决定只接受一次。外部写入发生在当前 approval 请求之前，未先刷新快照。daemon 用新鲜冻结内容拒绝旧批准，原 Review 进入 stale。应用决定事务核对 Review/Execution revision、Project、Worktree、Execution、base OID、快照策略及内容指纹 |
| 默认忽略的四个测试 | `actual_codex_stdio_loopback` 与本轮识别的第四个 `actual_codex_inline_review` 使用固定 Codex 和本机 SSE，均通过。`fixture_process_tree_is_reaped`、`fixture_resource_limits_are_enforced` 在隔离 UID 命名空间及用户委托单元通过。先将测试驱动移到叶 cgroup，再在父单元启用 cpu、memory、pids |
| 最终构建及回归 | `cargo fmt --all -- --check`、workspace 和 fixture Clippy、`cargo test --workspace`（493 通过、0 失败、4 默认忽略，全部专项补跑通过）、两个 Release 构建、P1 CLI、P2 Release Runtime + GUI、P3 Fake、Release 真 Codex 审查与原生人审、UI、Runtime Control、Window State 通过。Window State 在整组运行中曾未给出断言便退出，隔离单独复跑通过 |

使用上节临时单元命令执行 `--review-timeout` 与 `--gpu-report /tmp/wmcterm-p3-virtual-gpu.json`。GPU 单元使用最长 205 秒，保持私有网络与用户身份。GPU harness 在独立 D-Bus、临时 HOME 和私有 Xauthority 下启动 Mutter 42 无头虚拟屏幕及独立 Xwayland；通过 WGPU AdapterInfo 和 DRM 计数核对物理硬件。无头会话的输入与桌面彼此隔离。

#### 物理 GPU 结果

Ubuntu 22.04.5 LTS、Linux 6.8.0-151-generic、Intel Core i5-13400。Release 客户端选择 Intel UHD Graphics 730，PCI `8086:4682`，i915、Mesa 23.2.1、Vulkan。Mutter 虚拟显示 1680×1050@60，应用窗口 900×620。终端持续输出 180 行/秒，每行 148 字节。Diff 为 40 个各 3,200 行的文件加一个 Runner 文件，合成源文本 8,192,000 字节，服务按既有容量截断和分页。Transcript 以 30 个 SSE 增量/秒完成 1,500 条持久事件，原生 Run 面板与尾页 RPC 保留最近 25 条及历史分页。持续终端输出下，从发送回车到收到本机 Shell 回执耗时 20.8 ms。

帧时间包括场景构建与渲染提交。CPU 为该场景 GUI 进程计数之和相对一个 CPU 核心的百分比，GPU 为相同进程的 DRM engine 时间比例。RSS 为该场景采样期间的 GUI 进程总峰值。四视图由四个独立原生窗口打开。机器可读样本包含采样时长和 GPU 提交 p95。[物理 GPU 原始样本](benchmarks/p3-physical-gpu.json)

| 场景 | 帧数 | p50 ms | p95 ms | p99 ms | CPU % | GPU % | RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 空载终端，输入驱动 | 82 | 1.466 | 2.080 | 24.882 | 7.9 | 0.79 | 106.9 |
| 终端持续输出 | 207 | 2.252 | 3.121 | 3.315 | 18.2 | 2.62 | 108.2 |
| 大型 Unified Diff | 84 | 2.057 | 3.161 | 3.513 | 4.8 | 1.38 | 107.6 |
| 大型 Side-by-side Diff | 83 | 2.274 | 3.403 | 3.976 | 5.7 | 1.39 | 107.9 |
| 终端高频输出与大 Diff | 285 | 2.549 | 3.817 | 4.327 | 23.1 | 4.96 | 113.4 |
| Agent Transcript | 83 | 2.086 | 4.066 | 6.486 | 6.2 | 1.42 | 107.2 |
| Task、Run、Diff、Review 同开 | 76 | 2.748 | 4.086 | 4.523 | 10.2 | 1.34 | 429.7 |
| 大 Diff 分页、滚动和文件切换 | 114 | 2.005 | 3.779 | 4.947 | 8.4 | 1.24 | 429.9 |

原预算为空载 p95 × 1.20，本次上限 2.496 ms，终端和大 Diff 并行实测 3.817 ms，较空载增加 83.5%。文本布局热点已收敛到可见终端行更新及叠加面板工作。先前纯终端高频输出 p95 为 7.720 ms，复用相同内容和样式的布局后为 3.121 ms。滚动时复用已成形的面板行，Run 面板改为跟随最新 25 条记录并保留历史分页。P3-01 至 P3-04 通过。P3-05 的功能、恢复、资源和回归验证通过，原性能门仍开放，Linux 单用户 P3 暂未结项。

#### P3-05 固定负载优化复测

以 `2e3d21b`、`e8da1b1` 为基线，保留历史 3.817 ms 样本及 **2.496 ms** 固定上限。三轮未优化的并行 p95 为 **3.956、3.970、3.788 ms**，中位数 3.956 ms，范围 3.788–3.970 ms。所有轮次沿用同一 Release 驱动、Intel UHD 730 Vulkan、1680×1050@60 的后台 Mutter/Xwayland、900×620 窗口、41 个文件、180 行/秒的 PTY 和 30 条/秒的 SSE。每轮保留原采样窗口、加载动作和全部正常帧。

独立分段诊断的并行场景采集了 287 帧，共 789.253 ms 帧内耗时。场景布局和上传占 27.6%，底层 glyphon 准备占 20.5%，叠加层准备占 8.8%，面板行模型和布局占 5.8%。绘制编码、队列提交、CPU 端呈现和取帧分别占 6.4%、8.7%、4.9%、3.0%。PTY 事件分派另有 208 次，p95 为 0.268 ms，包含取队列锁和快照分派。静态 Diff 滚动阶段无需再次调用 RPC。分页和切换的 9 次 RPC worker 调用 p95 为 38.76 ms，主线程通过现有事件投递取得结果。GPU 执行用 DRM 引擎累计计数衡量，提交与呈现数值是 CPU 侧调用时间，二者不作同一指标使用。宿主 `perf_event_paranoid=4` 使普通用户调用栈采样不可用，分段证据来自应用计时和 DRM；系统策略保持原样。

第一组优化将底层和叠加层的布局、字形顶点和 atlas 分开失效。并行场景叠加层准备从 287 次降至 83 次（282 帧），面板构造总时间从 46.156 降至 5.212 ms；独立诊断中的并行 p95 为 3.347 ms。随后对 ASCII 分行和不透明覆盖区裁剪分别做了试验，诊断并行 p95 为 3.666 和 3.718 ms。这两项未显示稳定收益，最终实现移除了这两个试验分支。最终保留可见行投影、独立 atlas 顶点缓存和有界选中态行布局缓存。重绘节奏、终端快照、呈现模式及可见内容沿用原契约。

正式采样使用上节 `systemd-run` 与 `--gpu-report` 命令。每轮用新的临时用户单元和不同 JSON 路径，串行运行 Release 客户端和 daemon。诊断单元额外传入 `--setenv=WMCTERM_FRAME_PROFILE=1`，其时间不纳入三轮正式统计。后处理对各轮的场景 p95 取中位及最小、最大值，并独立用固定上限比较，不采纳单轮最优结果。

最终实现提交为 `33f047b`。关闭诊断的三轮正式并行 p95 分别为 **3.215、3.272、3.354 ms**，中位 **3.272 ms**，范围 **3.215–3.354 ms**。中位 p95 降低 **17.3%**，仍高于原上限 **0.776 ms**。Linux 单用户 P3-05 维持性能未通过，P3 暂未结项。

以下为各组三轮指标的中位值，单位及统计方法沿用物理 GPU 原始验收。

| 场景 | p50 ms | p95 ms | p99 ms | CPU % | GPU % | RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 空载终端 | 1.455 → 0.985 | 2.032 → 1.410 | 22.753 → 21.327 | 7.8 → 7.1 | 0.79 → 0.88 | 106.6 → 106.6 |
| 终端持续输出 | 2.298 → 2.293 | 3.254 → 3.142 | 3.620 → 3.334 | 18.4 → 17.7 | 2.57 → 2.60 | 108.0 → 107.9 |
| 大型 Unified Diff | 2.327 → 1.504 | 3.400 → 2.713 | 4.349 → 10.699 | 6.1 → 4.8 | 1.40 → 1.63 | 107.7 → 108.0 |
| 大型 Side-by-side Diff | 2.353 → 1.224 | 3.414 → 1.669 | 3.584 → 1.856 | 6.0 → 4.2 | 1.39 → 1.30 | 108.0 → 108.6 |
| 终端与大 Diff | 2.669 → 2.263 | 3.956 → 3.272 | 4.184 → 4.229 | 24.8 → 21.6 | 5.35 → 5.54 | 113.7 → 113.5 |
| Agent Transcript | 2.287 → 1.353 | 3.365 → 2.130 | 12.861 → 3.303 | 6.4 → 4.6 | 1.36 → 1.26 | 107.1 → 107.8 |
| Task、Run、Diff、Review | 2.936 → 1.381 | 4.017 → 2.075 | 4.260 → 2.478 | 10.2 → 7.0 | 1.26 → 1.22 | 429.5 → 431.6 |
| 分页、滚动和切换 | 2.241 → 1.686 | 4.737 → 3.986 | 6.177 → 5.276 | 9.7 → 8.3 | 1.32 → 1.26 | 429.8 → 432.4 |

三轮终端输入回执从 19.1、19.9、21.1 ms 变为 20.9、14.6、19.3 ms，每轮的 1,500 条 Transcript 均完整持久化。纯终端 p95 由 3.254 降至 3.142 ms。Unified Diff 的尾部仍需关注，三个优化轮的 p99 为 10.959、9.238、10.699 ms。对应峰值中有 8.867–10.298 ms 落在渲染回调内，现有阶段统计未将单个峰值归因到具体 Vulkan 调用。并行场景的剩余耗时主要来自底层文字变化后的整形与字形准备。最终诊断中每窗口整形调用为 219 次，裁剪和 ASCII 试验分别为 363、372 次。保留全部采样及尾部峰值。[原始各轮和分段数据](benchmarks/p3-physical-gpu.json)

| 本轮回归命令 | 实际结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy -p wmcterm-daemon --all-targets --features runtime-fixture -- -D warnings` | 通过，保留已有 manifest 未使用依赖提示 |
| `cargo test --workspace` | 494 通过、0 失败、4 默认忽略。专项用例沿用上一轮宿主结果 |
| `cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd` | 两个 Release 构建通过 |
| `python3 -B scripts/orchestration-p1-smoke.py target/release/wmctermd target/release/wmcterm` | P1 CLI 与服务回归通过 |
| `scripts/orchestration-runtime-smoke.py --unit UNIT --cli target/release/wmcterm --daemon target/release/wmctermd --codex CODEX --gui` | 委托用户单元内真实 Codex 与本机 SSE 通过。覆盖审批、继续、取消、超时、跨单元恢复及 Release GUI 重连 |
| `scripts/orchestration-diff-smoke.py --cli target/release/wmcterm --fixture target/debug/examples/wmctermd-runtime-fixture --screenshots SCREENSHOTS` | Release 原生双模式 Diff、评论和审查闭环通过。两张新 Diff 截图与原图逐字节相同，沿用原有截图及真实 Codex Review 截图 |
| `scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh`、`scripts/window-state-smoke.sh` | 隔离显示会话内均通过 |

#### P3-05 独立评审后的定向复测

本轮以 `3313309`（渲染提交 `33f047b`）为对照。保持固定 **2.496 ms** 门槛及历史 5 秒场景。新增采样使用同一 Intel UHD 730、Vulkan、1680×1050@60 Mutter/Xwayland 后台显示和 900×620 Release 窗口。持续输出固定 180 行/秒、148 字节/行，Diff 与 Transcript 保留原文件、行数和 SSE 规模。

诊断模式的进程内帧 ID 将累计场景构建、布局、prepare、取帧、编码、提交和呈现调用绑定到回调。保留历史 `frame_work_us`，另记完全包含所有待合并构建的累计耗时和回调结果。`PresentRequested` 表示调用提交及呈现接口，实际 GPU 完成或屏幕显示时刻无逐帧数据。GPU 占比仍来自 DRM 窗口总量。正式测量关闭详细日志，旧口径和分段诊断分别统计。

P2 `7148912` 在隔离源目录构建，只加帧时间与 AdapterInfo 输出，完整补丁随原始数据归档。使用 `scripts/orchestration-gpu-smoke.py --terminal-cli PATH --report PATH`，每轮启动相同 PTY 负载，预热 5 秒后采集 30 秒。

| 暖机持续终端 | 帧数 | p50 ms | p95 ms | p99 ms | 最大值 ms | CPU % | GPU % | RSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| P2 `7148912` | 1238 | 5.623 | 7.421 | 7.787 | 8.832 | 30.8 | 2.55 | 115.9 |
| 本轮前 P3 `3313309` | 1237 | 2.310 | 3.264 | 3.451 | 4.575 | 18.4 | 2.67 | 115.1 |
| 本轮 Release | 1236 | 2.271 | 3.151 | 3.363 | 4.162 | 17.2 | 2.55 | 115.3 |

`WMCTERM_GPU_EXTENDED=1` 增加 5 秒 Unified Diff 预热和 35 秒连续滚动窗口。随后在同一物理显示内打开独立的 PTY、Transcript 和 Diff 窗口，30 秒内加载并切换大文件。Release 样本记录 5400 行 PTY、902 条同步发生的 Transcript 输出，以及三次定向发送到测试终端的 Shell 回执 8.8、6.2、16.2 ms。回执含本机 CLI 和 PTY，旧的键盘回执维持独立统计。所有 1500 条 Transcript 最终落库。Diff 窗口 p95 2.328 ms，终端窗口 p95 3.217 ms，Transcript 窗口按既有刷新节奏生成 14 帧。三窗口合计 CPU 22.7%、GPU 3.88%、RSS 峰值 352.7 MiB。

| 扩展窗口 | 版本 | 帧数 | p50 ms | p95 ms | p99 ms | 最大值 ms |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 暖机 Unified Diff | 本轮前 | 565 | 1.342 | 1.938 | 2.065 | 2.933 |
| 暖机 Unified Diff | 本轮 Release | 571 | 1.336 | 1.928 | 2.133 | 2.375 |
| PTY、Transcript、Diff 并行，主测 Diff 窗口 | 本轮前 | 456 | 1.265 | 2.389 | 5.053 | 10.120 |
| PTY、Transcript、Diff 并行，主测 Diff 窗口 | 本轮 Release | 462 | 1.235 | 2.328 | 4.620 | 11.121 |

暖机 Unified Diff 两版 p99 均约 2.1 ms。初次打开后的 5 秒窗口仍可出现约 8–12 ms 最大值。两种采样都保留正常慢帧，报告分别展示首次启动峰值与稳态尾部。

诊断使用单独 Release 源树与 glyphon 0.12.0 的计数补丁，采集命中、未命中、Atlas 增长、prepare 内顶点 Buffer 扩容、实例数和上传字节。产品继续使用 Cargo.lock 锁定的原发布版依赖。正式样本均关闭该诊断。诊断脚本初次运行时将场景名误用为计数器名，最终 JSON 导出失败。修复采集器后，使用保留的 GUI 逐帧日志，按帧数、p50/p95/p99、最大值、render p95 与帧时长总和唯一匹配原诊断窗口。原日志、补丁和重建脚本一并归档。

冷窗口 Unified Diff 第 51 号诊断帧耗时 **10.382 ms**。CPU render 为 9.370 ms，其中 `prepare_overlay` 8.540 ms。该 prepare 记录 689 次查找命中、75 次未命中、一次 Atlas 增长、零次顶点 Buffer 扩容、542 个实例和 15,176 字节顶点上传。取帧 0.082 ms、提交 0.309 ms、呈现调用 0.145 ms。并行场景另一次慢帧记录 `prepare_overlay` 5.912 ms 与一次 Atlas 增长。现有证据将两次峰值定位到包含 Atlas 增长的叠加层准备，其内部纹理传输成本与系统调度尚未分段。这些观测也无法回溯证明上轮 10.699 ms 样本的具体原因。

终端试验分别直接构造 ASCII 行布局和对统一样式行走快速 spans 路径。直接构造试验中并行 p95 为 3.332 ms，对照为 3.324 ms。组合试验的持续输出 p95 为 3.293 ms，同模式对照为 3.133 ms。两项均撤回。交付实现用上一次匹配的偏移优先查找旧行，随后精确核对文本、属性、行结束和对齐。保留原 Advanced 整形、Buffer 宽高和字体契约，以及既有 Atlas 所有权。滚动样本复用 4891 行布局，905 行未匹配。并行诊断的底层 glyphon 仍准备 207 次，写入约 10.3 MiB 顶点数据，451467 次 Atlas 查询命中。该批次未发生底层 Atlas 增长，热点集中在整形、顶点重建和上传。

原 5 秒并行场景的两轮 p95 从 **3.324、3.333 ms** 变为 **3.261、3.290 ms**。中位从 3.329 降至 3.276 ms（约 1.6%），与上一轮的 3.272 ms 接近，长场景中的同窗口并行 p95 为 3.196 → 3.262 ms。收益未在各种负载下重复出现，原 **2.496 ms** 门槛继续未满足，Linux 单用户 P3 暂未结项。

预算评审建议保留原空载门作为诊断参照，以同一环境、同一轮暖机的持续输出终端 p95 作为并行附加开销的候选基线，沿用 +20% 比例。按本轮 3.151 ms 示例计算约为 3.781 ms。并行主窗口、终端伴随窗口、首次打开最大值和暖机 35 秒 p99 分别保留。提议等待批准，当前验收口径维持原值。

本轮 Release 源码提交 `3358bc9`。同轮 5 秒持续输出 p95 中位 3.164 ms，旧并行场景比它高约 3.5%。原始历史样本与当轮索引见 [基准 JSON](benchmarks/p3-physical-gpu.json)，新增逐帧样本、计数日志、隔离单元命令、P2 日志补丁、诊断补丁脚本及回归输出见 [原始证据归档](benchmarks/p3-physical-gpu-final-raw.tar.gz)。`run-gpu.sh` 的 `standard`、`terminal`、`extended` 和 `profile` 分别对应原采样、暖机持续输出、长窗和独立诊断。真实 Codex 使用本机 SSE。P2 生产后台派发仍默认关闭。

| 本轮回归 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check`、workspace Clippy 及 `runtime-fixture` Clippy，均开启 `-D warnings` | 通过，Cargo 保留已有 manifest 提示 |
| `cargo test --offline --workspace` | 495 通过、0 失败、4 默认忽略。新增滚动布局用例验证 CJK、emoji、组合字符和异样式同文字行的字形位置与冷布局一致 |
| `cargo build --offline --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd` | 两个发布版构建通过 |
| `orchestration-p1-smoke.py`、`orchestration-diff-smoke.py`、`orchestration-runtime-smoke.py --gui` | P1、P3 和 P2 正式本机 Codex 组合通过。两张 Release Diff 截图与原图逐字节相同 |
| `scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh`、`scripts/window-state-smoke.sh` | 通过 |
| 帧采集器离线回归 | 验证一个帧 ID 关联两次场景构建、累计耗时与 Atlas 计数，场景名保持正确 |

#### P3-05 修订标准复验与结项

独立评审后批准以同版、同环境、同负载的暖机持续输出终端 p95 为分母，保留 20% 附加开销预算。该对照把 PTY 持续输出自身的成本纳入基线，用于衡量加载和滚动 Diff 的附加开销。固定 P2 `7148912` 的 7.421 ms 持续终端 p95 作为独立上限，持续输出变慢会触发这项检查。历史空载 2.080 ms、固定 2.496 ms 和历次未通过结论均保留。3.781 ms 是此前暖机样本计算示例，正式阈值逐轮计算。

既有归档的 `final-2`、`final-3`、`final-extended` 同轮观测分别增长约 1.12%、6.06%、3.72%，只用作修订决策证据。新的正式配对使用 `3358bc9` Release，在相同 Intel UHD 730 Vulkan、Mutter/Xwayland 和 900×620 窗口中保持同一 PTY 连续输出 180 行/秒，两个窗口期各预热 5 秒、采样 5 秒。`frame_work` 记录 CPU 最近一次场景构建与渲染回调，GPU 引擎计数和呈现相关指标独立解释。

| 配对窗口 | 帧数 | p50 ms | p95 ms | p99 ms | 最大值 ms | PTY 输出进度 | 输入回执 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 暖机持续输出 | 208 | 2.238 | 3.052 | 3.287 | 3.936 | 900 行 | 12.1 |
| 暖机持续输出与 Unified Diff 滚动 | 283 | 2.298 | 3.302 | 3.728 | 3.962 | 900 行 | 15.9 |

当轮上限 3.6624 ms，并行 p95 增长 8.191%，通过；持续终端 p95 低于 P2 基线约 58.9%。关闭 Diff 后的实际键盘回执 20.5 ms。真实 Codex 0.174.0 连接本机 SSE，1500 条 Transcript 完整持久化，历史分页和尾部读取验证通过。冷窗口 Unified Diff 最大值 10.797 ms，单列保留；既有 35 秒暖机样本 p99 2.133 ms、最大值 2.375 ms。

使用前文委托用户单元命令，`systemd-run --user --wait` 在私有网络内运行 `orchestration-runtime-smoke.py --review-only --gpu-report`，单元名 `wmcterm-verify-p3-accept-1796639196.service`，最长 175 秒。报告 `acceptance.status` 为 `passed`，systemd 退出码为 0。回归覆盖刚好 +20%、超出 +20%、P2 对照不符和诊断报告四类，其中后三类均可输出报告并保持非零退出。以退出码与状态共同判定。前一轮使用的归档包装脚本保留为历史证据，复验直接保留 systemd 的原始退出状态。

**Linux 单用户 P3-01 至 P3-05 验收完成。** 沿用既有冻结快照及容量、原生 Diff 与评论、只读 Reviewer 及超时、并发人审和新批次复审的通过证据，本轮复验修订性能门。未改变渲染或 daemon 代码。完整配对数组与退出状态见 [基准 JSON](benchmarks/p3-physical-gpu.json)，既有 [原始证据归档](benchmarks/p3-physical-gpu-final-raw.tar.gz) 保持不变。P2 生产后台派发仍默认关闭。

后续性能改进包括 Glyph Atlas 冷启动与扩容、Terminal 更细粒度增量布局、GPU Timestamp 与实际呈现延迟、多窗口各自的帧时间和交互性能，以及大 Diff 文件切换的尾部延迟。这些事项独立安排，P3 已结项，P4 无新增前置任务。

## P4 多 Agent 工作流及周期计划

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P4-01 | TOML workflow schema、DAG 编译、版本快照与模板校验 | P2-00、P2-05、P3-05 | 重名、环、依赖缺失、非法资源与不支持版本有定位诊断；运行中定义修改不影响已冻结 revision |
| P4-02 | DAG 执行、角色约束、工件传播、失败及取消 | P4-01、P2-07、P3-01 | 用 fixture 证明隔离节点、依赖与并行边；部分节点完成后重启不重跑已成功节点；取消阻止下游越权继续 |
| P4-03 | plan/implement/test/review、人审模板与节点 UI | P4-02、P3-04 | 同一版本同时用于验证与审查，有一个必需失败时无通过状态；修订批次建立新的快照与待验证节点 |
| P4-04 | 并行写分支汇合与冲突恢复 | P4-02、P1-07 | 并行节点独立目录和分支；受控 integration 使用明确 OID；冲突阻塞后可审、可继续，保存原分支与工件 |
| P4-05 | 定时计划存储、UTC 周期、离线合并与控制入口 | P2-06、P1-03 | 重复 tick、并发唤醒、服务重启及 UTC 时间调整不重复入队；暂停与恢复可追溯；离线至多补跑一次 |
| P4-06 | 多节点故障注入和压力验收 | P4-03、P4-04、P4-05、P2-10 | 按路线图性能预算运行；100 条未终结操作恢复场景中零重复写者、零重复活跃节点，旧租约未查证时仍隔离 |

P4-01 目录与编译器已进入 Release 集成。复用迁移 `0002` 的版本表，保存 TOML、源摘要、编译器版本及确定性 DAG；精确 Agent Revision ID 和有效资源策略随 IR 存储。`cargo test --offline -p wmcterm-orchestration`、两个 crate 的 Clippy、两个 Release 构建及 `scripts/orchestration-workflow-smoke.py --daemon target/release/wmctermd --cli target/release/wmcterm` 通过。目录测试在宿主 Unix socket 上验证发布冲突、撤销和重启后的历史读取。Execution 冻结和派发在 P4-02 接合，角色模板及受信检查配方待执行器集成。

### P4 实施与验收矩阵

Linux 首批实现基于 `a23d6fd`，目录与编译器提交 `b660c8e`，串行 Runtime、原生依赖视图和周期计划源码提交 `9738ab2`。实际执行范围为串行主 Worktree Agent、普通人工门和 UTC 计划。P4 当前仍处于实施阶段。

| 任务 | 实测通过 | 未完成 |
| --- | --- | --- |
| P4-01 | TOML 严格校验、确定性拓扑、精确 Agent Revision、受信能力与资源校验、发布、撤销、重启后读取，入队冻结输入、基准和节点配置 | 完整角色模板、受信检查配方目录和所有产物执行器的组合验证 |
| P4-02 | 正式 Runtime 的并行认领、节点暂停、独立写租约、CPU/Memory/PIDs 聚合预留、Token 软预算、JSON 和 Git 提交工件 | 选择性重跑、文件与候选 Snapshot 工件传递 |
| P4-03 | Release 原生依赖视图、资源及节点控制、显示候选和冲突状态。普通操作门记录已复核的候选 OID | 五角色内置模板、真实 Tester、与 P3 Reviewer 和人工门共享同一 Snapshot |
| P4-04 | 两路真实写入的固定 OID 汇合、分支内容及 ref 检查、冲突保留、候选 ref 变更拒绝审批、发布后 SIGKILL 持久化边界 | 冲突人工续作、其余 Git 失败边界、最终 P3 Snapshot 与复审闭环 |
| P4-05 | UTC interval、计划控制、暂停、时钟前后跳、错过周期合并、重启与活动批次防重叠、无 Worktree 原子回滚 | 完整五角色周期组合及调度事务故障注入 |
| P4-06 | Fake 与真实本机 Codex SSE 在正式 Runtime 验证并行、提交、汇合、冲突和旧 Run 隔离。跨进程真实 Git 发布故障与独立 100 条开放意图测试均有证据 | 完整五角色产品闭环、混合百条跨进程故障、生产并行准入和高频节点迁移压力专项 |

验证使用两个 Release 构建和私有临时 Git 仓库。真实 Workflow 验收单元使用普通用户、cgroup 委托及私有网络，本机运行 `orchestration-workflow-smoke.py --unit UNIT --daemon target/release/wmctermd --cli target/release/wmcterm --codex /usr/local/node/bin/codex`。故障注入单元 `wmcterm-verify-p4-crash-1796642005.service` 退出 0。Fake 与原生 GUI 使用 `xvfb-run -a -s '-screen 0 1280x800x24' python3 -B scripts/orchestration-workflow-smoke.py --daemon target/release/wmctermd --cli target/release/wmcterm --fixture target/debug/examples/wmctermd-runtime-fixture --screenshots SCREENSHOTS`。[依赖截图](screenshots/p4/dag.png) · [操作门截图](screenshots/p4/gate.png)

`cargo fmt --all -- --check`、workspace Clippy、fixture Clippy、两个 Release 构建及 Workspace 测试通过（498 通过、0 失败、4 项默认忽略）。最新迁移后的 P1、P3 与真实 P2 本机 SSE、Release GUI 联合回归通过。UI、Runtime Control、Window State 和隔离的 Agent 集成更新回归通过。既有物理 GPU 数据与 P3 结项沿用。无在线模型请求，生产后台派发保持默认关闭。

### P4 第二批验证

源码阶段提交为 `a4cbc2f` 和 `2e50a76`，基于 `eb6de1e`。

- 宿主 `cargo test --offline --workspace` 通过 503 项，4 项按既有宿主专项条件默认忽略。执行工具沙箱拒绝 Unix Socket 绑定，宿主复跑通过。两项固定 Codex 本机 SSE 专项及两项 cgroup 资源和清理专项本轮均通过，后者单元为 `wmcterm-verify-p4-cgroups-1796646733.service`。
- `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo build --offline --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd` 通过。
- 本机 SSE 单元 `wmcterm-verify-p4-parallel-1796647295.service` 退出 0。SSE barrier 同时挂起两个请求时，观察到同一 Execution 的两个 running Run 和两个独立写租约。释放后两个分支 Worktree 分别产生一条工具写入，主任务 Worktree 保留先前两条串行写入。暂停后重启保留两个未派发的创建意图，取消后两条意图均以未派发证据结算。
- Fake Provider 与 Release GUI 使用本节的 Xvfb 命令。普通人工操作门、JSON 工件读取、跨 Execution 的工件查询拒绝、周期恢复和 [并行 DAG 界面](screenshots/p4/parallel-dag.png) 通过。Xvfb 结果用于功能验收。
- `orchestration-p1-smoke.py target/release/wmctermd target/release/wmcterm --p2-catalog`、Xvfb 下 `orchestration-diff-smoke.py --cli target/release/wmcterm --fixture target/debug/examples/wmctermd-runtime-fixture --screenshots DIR`、`ui-smoke.sh`、`runtime-control-smoke.sh` 和 `window-state-smoke.sh` 通过。完整 P2 本机 SSE Runtime 回归单元 `wmcterm-verify-p4-p2-regress-1796646994.service` 退出 0。
- 物理 GPU 回归单元 `wmcterm-verify-p4-gpu-regress-1796647125.service` 退出 0。Intel UHD 730 Vulkan 配对采样的持续终端 p95 为 2.827 ms、终端与大 Diff p95 为 3.378 ms，比同轮持续终端高 19.491%。20% 配对门槛为 3.3924 ms，固定 P2 基线为 7.421 ms。输入回执 15.5 ms，1,500 条 Transcript 全部持久化。[P3 路径的物理 GPU 回归原始数据](benchmarks/p4-physical-gpu-regression.json)。复验使用本节 Release 命令的 `orchestration-runtime-smoke.py` 版本，追加 `--gpu-report FILE` 并以独立 Mutter/Xwayland 会话运行。此轮覆盖原有终端、Diff、Transcript 和 Reviewer，P4 专用 DAG 与多 Agent 高频输出同场压力仍待验收。
- 生产专用 Codex 账户仍为单 App Server 持有模式，后台派发默认关闭。P4 保持开发中。

### P4 第三批验证

- 源码提交 `a21aa48` 和 `8ecfae0`。新迁移 `0008`；旧迁移 `0001` 至 `0007` 未变。
- 本机临时单元 `wmcterm-verify-p4-integration-1796652613.service` 退出 0。两个独立 Codex Runner 的提交写入平台私有 ref，汇合候选含双方的实际文件和两条固定父 OID。冲突留存两份源提交和独立 checkout。候选 ref 被替换时操作门拒绝原有批准请求。旧 epoch Run 仍保持 uncertain 和写租约。
- Xvfb 下 Fake 与 Release GUI 用相同工作流通过资源、节点控制、重启、周期和 Git 场景。真实 Git 更新 ref 后先暂停回执，再 SIGKILL daemon。旧 Git 子进程持锁期间重启被拒；退出后重启保留候选、阻塞审批并保留两个已完成节点。外部 Worktree 文件修改导致汇合阻塞。[Release 并行与 Integration 截图](screenshots/p4/parallel-integration.png)
- 事务测试分别限制 CPU、Memory、PIDs，观察第二个分支在第一个 Run 完成后才能认领；uncertain 保留租约。宿主 Workspace 测试 504 项通过，四项按原专项条件默认忽略。格式、Clippy、两个 Release 构建、P1/P2 目录、P3 Diff 与 Review、UI、Runtime Control 和 Window State 回归通过。真实 P2 本机 SSE 回归单元 `wmcterm-verify-phase3-p2-1796653758.service` 退出 0。
- 物理 GPU 单元 `wmcterm-verify-p4-dag-gpu-1796653595.service` 退出 0。使用 `WMCTERM_WORKFLOW_GPU=1` 与 `orchestration-runtime-smoke.py --gpu-report FILE`。同一 Intel UHD 730 Vulkan 后台会话的两个配对窗口中，终端 p95 分别从 3.187 到 3.400 ms 和从 3.269 到 3.387 ms，增幅 6.683% 和 3.610%，两轮均满足 20% 附加开销及 P2 7.421 ms 对照。双 Run 各完整持久化 1,500 条增量，混合窗口各输出 900 行 PTY，输入回执 8.3 和 89.5 ms，窗口总峰值 RSS 655.2 和 657.3 MiB。大 Diff 滚动、DAG 更新和两个 Transcript 均参与采样。Review 窗口已打开，两段采样为静态；独立冷启动和高频节点迁移专项仍待验收。[物理 GPU 原始帧数据](benchmarks/p4-physical-gpu-workflow.json)
- 生产并发上限维持每专用账户一个 App Server。固定源码显示凭据持久化锁与网络刷新边界不同，详细证据见[安全设计](agent-orchestration-security.md)。本轮使用本机 SSE，未发起在线任务。P4 未结项。

### P4 最终阶段验收矩阵

| 任务 | 当前证据 | 仍待验收 |
| --- | --- | --- |
| P4-01 | 增加串行和双 Implementer 的五角色模板。现有冻结 DSL、版本和迁移兼容继续通过 | 项目自行配置测试配方的准入 |
| P4-02 | 真实并行 DAG、同事务资源与账户槽认领。选择性重跑复用同一冻结输入的 Planner 并重跑新候选相关节点。P3 快照、测试报告和审查结果有同批次的生产证据 | 通用文件工件及任意节点子图的选择性重跑 |
| P4-03 | Fake 和真实 Codex 本机 SSE 走通 Planner、Implementer、Tester、Reviewer 和候选人工门。固定 Tester 检查是真实 Git 调用 | 项目构建及测试套件配方的隔离执行 |
| P4-04 | 人工续作租约重启保留，拒绝符号链接、未解冲突和旧 revision。私有目录重放发布新候选和 P3 快照，源分支及历史保留 | 续作发布及记录结算间的专门故障组合 |
| P4-05 | 保留 UTC tick、并行工作流入队、停启和 occurrence 唯一性证据 | 五角色周期触发事务边界注入 |
| P4-06 | 100 条事务恢复、真实 Git 发布后崩溃及真实并行部分成功与双活动作用域恢复已有证据。单账户一个 App Server 是本期批准范围 | 测试、审查、人工决定及周期批次的完整跨进程故障矩阵 |

- 真正的 Codex 0.174.0 与 Release daemon 本机 SSE 单元 `wmcterm-verify-p4-final-1796693342.service` 退出 0。串行和并行五角色在同一候选上完成实际 Git 检查、只读审查和人工门。要求修改后的新 Execution 复用原计划，生成新快照和审查。另有真实冲突续作、两路活动中 SIGKILL 和一侧已成功另一侧未决的 SIGKILL。
- Fake Provider 及 Release GUI 在后台 Xvfb 通过工件篡改拒绝、要求修改、选择性重跑及周期五角色恢复。并行审批实际通过原生界面提交。[五角色 DAG](screenshots/p4/five-role-dag.png) · [候选审查门](screenshots/p4/five-role-gate.png)
- `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、宿主 `cargo test --offline --workspace`（505 通过、4 项默认忽略）和两个 Release 构建均通过。P1/P2 目录、P3 Diff 与 Review、UI、Runtime Control、Window State 回归通过。P2 审批与 SQLite 故障专项 `wmcterm-verify-close-p2-1796693343.service` 退出 0。

物理 GPU 单元 `wmcterm-verify-p4-final-gpu-1796693229.service` 退出 0。Intel UHD 730 Vulkan、后台 Mutter/Xwayland、900×620 Release 窗口，固定 P2 对照 7.421 ms。暖机配对 p95 为 3.427→3.539 ms（+3.268%）和 3.294→3.470 ms（+5.343%），每段 207 或 208 帧。混合 p99 为 3.858 和 4.053 ms，峰值 RSS 为 655.3 和 657.4 MiB，分别输出 900 行 PTY。冷启动前最多 50 帧的最大值为 Terminal 21.122 ms、Diff 22.899 ms、Review 21.522 ms。

混合负载包含 18 次节点控制变更、动态 Review 决定和两路连续 Transcript。每路 1,500 条已完整持久化。六次混合 PTY 输入回执为 83.6、15.0、9.0、6.7、11.9 和 11.7 ms，约 90 ms 的尾部峰值再次出现。保留 P3 门槛及既有 6.683% 和 3.610% 配对结果。[本轮物理 GPU 数据](benchmarks/p4-physical-gpu-final-phase.json)

执行入口沿用本节宿主临时单元参数，增加 `--setenv=WMCTERM_WORKFLOW_GPU=1`，调用 `scripts/orchestration-runtime-smoke.py --gpu-report FILE`。测试只连接本机 SSE。

本地源码提交 `5de9e2a`，新增迁移 `0009`。生产派发默认关闭。同账户多 App Server 按批准范围保留为后续增强。本阶段无在线模型测试。未满足矩阵中全部原始验收项，P4 未结项。

### P4 收口复验

**Linux 单用户 P4 验收通过。** 实施基线 `1ff5424`，功能实现提交 `d879a52`。迁移 `0010` 增加项目测试配方和有界文件工件。迁移 `0001` 至 `0009` 原样保留。生产派发默认关闭，专用 ChatGPT 账户执行容量维持一个 App Server。宿主验证只使用 Fake Provider 或真实 Codex 0.174.0 与本机 SSE。最终 Release 单元 `wmcterm-verify-p4-release-1796697440.service`、Fake 故障矩阵均退出 0。

| 任务 | 本轮证据 | 验收边界 |
| --- | --- | --- |
| P4-01 | 项目、配方版本与 Workflow revision 校验，入队冻结配方及已有 Agent revision | 保留既有 DSL、版本与迁移证据 |
| P4-02 | 节点选择、下游闭包、并行兄弟提交复用、工件哈希与跨批次拒绝 | 文件工件通过可信配方生产和消费，出自 Check 操作意图。Agent Run 继续使用既有工件类型 |
| P4-03 | Release daemon 在冻结候选运行项目测试，覆盖必需成功与失败、可选失败与超时、隔离和候选一致性。Release GUI 打开重跑预览 | 同一个候选快照上的全部必需测试证据参与人工门判定 |
| P4-04 | 保留双 Run、固定 OID 汇合、真实 ref 发布后 SIGKILL、外部编辑拒绝、冲突续作与独立候选证据 | 复用提交在汇合前重新检查 Worktree 和源 ref |
| P4-05 | 保留 UTC、周期五角色、跨重启和原子回滚证据 | 继续使用已发布计划语义 |
| P4-06 | 现有 100 条开放意图、双 Runner SIGKILL、文件写出后 SIGKILL，以及本轮 BLOB 结算事务回滚与物理 GPU 配对 | 故障覆盖见下表，以实际退出和持久化证据为准 |

| 故障边界 | 证据和结果 |
| --- | --- |
| 节点认领、启动、上游结算和下游认领 | 既有事务容量测试加真实单 Run、部分成功双 Run、双活动 Runner 的 SIGKILL。隔离旧写者，保留未核实租约及成功提交 |
| 文件写出与数据库发布 | 正式 Test Recipe 在文件写出之后杀死 daemon，重启时无已发布工件，检查操作标记 `uncertain`，拒绝重跑。故障触发器使 SQLite 结算中止时，测试报告、节点终态及工件一起回滚 |
| Git 提交、候选 ref 和冲突人工作业 | 已验证真实 ref 发布后 SIGKILL，以及人工冲突租约重启、版本检查、符号链接拒绝及私有目录重放。P4-04 原始证据继续有效 |
| Tester、Reviewer 与人工门 | 验证测试产物损坏阻止批准、旧 revision 拒绝、审批前重启、真实 Reviewer 及候选绑定。在 Findings 写入处注入 SQLite 失败，随后 SIGKILL，重启保留 Reviewer Run 租约和已成功祖先，人工门保持待依赖 |
| 选择性重跑创建 | 结算事件写入失败后杀死 daemon，父批次和原修订保留，重启后预览一致，显式重跑只创建一个有效的新批次 |
| 周期触发 | 触发事件写入失败回滚 occurrence，杀死 daemon 后调度恢复并触发一次。随后重启保留 occurrence 和候选 Gate |
| 聚合资源与生产账户槽 | 延用本机并行控制器、单生产账户容量和未知作用域保留证据。本轮没有新增在线生产任务 |

物理 GPU 单元 `wmcterm-verify-p4-receipt-1796696784.service` 退出 0。Intel UHD 730 Vulkan、Mutter/Xwayland 后台会话、900×620 Release 窗口。两轮暖机配对 p95 分别为 3.149→3.339 ms 和 3.226→3.289 ms，增幅 6.034% 和 1.953%，均低于 20%。固定 P2 对照仍为 7.421 ms。混合窗口为 207 和 209 帧，p99 为 3.527 和 3.505 ms，峰值 RSS 为 655.1 和 657.0 MiB。终端、Diff、Review 冷窗口最大值分别为 28.912、21.081、22.961 ms。每个混合窗口输出 900 行 PTY，双路 Transcript 各 1,500 条持久化，记录 18 次节点控制变更和一次动态 Reviewer 决定。

六次混合输入回执为 15.3、12.8、9.3、6.5、10.0、6.3 ms。CLI 进程启动至 RPC 返回为 6.18–15.00 ms，返回至首次观察到回执文件为 0.08–0.34 ms，六次均在首次检查时收到。历史约 83–90 ms 峰值在本轮未复现。脚本的 80 ms 轮询间隔可造成同量级测量阶跃。面向实际键盘和呈现的输入延迟细分保留为非阻塞优化。[物理 GPU 原始数据](benchmarks/p4-physical-gpu-input-receipts.json) · [原生选择性重跑](screenshots/p4/retry-preview.png) · [原生文件工件](screenshots/p4/file-artifact.png)

`cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、宿主 `cargo test --offline --workspace`（506 通过、0 失败、4 项默认忽略）和两个 Release 构建通过。宿主 `wmcterm-verify-p4-p2-regression-1796696906.service` 退出 0，覆盖实际审批、过期、结构化输入、GUI 重连、继续、中断、取消、运行时限和跨单元恢复。P1/P2 目录、P3 Diff 与 Review、Fake 工作流、UI、Runtime Control 和 Window State 回归通过。默认忽略的两个 Codex 用例采用真实 App Server 与本机 SSE 专项取证，另两个 containment 用例沿用既有宿主委托验证及本轮真实 Runner 隔离证据。

文件工件专项验证篡改及越界读取被拒、单文件上限、总有效载荷上限和过期回收。引用中的载荷保留。未核实操作继续隔离。工作流当前通过可信配方发布文件，确定性 Tester 的出处是 Check 操作意图和候选 Snapshot，运行一个配方不需要创建模型 Run。生产派发默认关闭，后续事项为多 App Server 能力及输入延迟分段观测。

复验使用 `cargo build --offline --release --bin wmcterm` 和 `cargo build --offline --release -p wmcterm-daemon --bin wmctermd`。真实 Workflow 在用户级临时 unit 中使用 `Delegate=cpu memory pids`、`PrivateUsers=yes`、`PrivateNetwork=yes`，Xvfb 在被委托 unit 外提供专用 DISPLAY。运行 `scripts/orchestration-workflow-smoke.py --unit UNIT --daemon target/release/wmctermd --cli target/release/wmcterm --codex /usr/local/node/bin/codex --screenshots DIR`。Fake 故障矩阵用同一脚本替换为 `--fixture target/debug/examples/wmctermd-runtime-fixture`。 [宿主验收输出](benchmarks/p4-final-validation.txt)

## P5 运维、发布与平台扩展

| ID | 任务和交付件 | 依赖 | 验收标准 |
| --- | --- | --- | --- |
| P5-01 | Linux 服务管理模板、日志轮转、诊断、升级备份、发布包 | P3-05、P4-06 | 前台与用户服务可启动/停止；升级、回滚、迁移失败、日志限额和无 GUI 运行通过；安装脚本与文档一致 |
| P5-02 | Windows daemon 端点、ACL、Job Object、路径与进程收尾 | P2-09、P0-03 | Windows 原生运行测试同用户连接、拒绝其他用户、单实例、kill-on-close、Unicode 路径及 SQLite；附 Windows GNU 编译记录 |
| P5-03 | 文档、能力清单、CLI 帮助、集成 skill 和发布 smoke | P5-01 | README、架构文档、CLI/RPC、测试脚本、bundled skill 一致；仓库四项 Rust 验证、daemon release 构建及已支持平台 smoke 有报告 |
| P5-04 | 可选 Tracker 适配及同步诊断 | P2-07 | 外部键幂等、版本冲突、源状态失效、速率限制和读取失败均可复现；本地创建与外部导入共享同一调度规则 |
| P5-05 | macOS GUI/IPC 与后台能力验证 | P2-09、P0-03 | 真实 macOS 记录 launchd/peer UID/APFS/原生终端。仅在沙箱及写者清理门达标时开启对应后台能力 |


### P5 Linux 发布候选验收

产品实现提交 `dc900c8`，基线 `c8ea0e3`。宿主为 Ubuntu 22.04.5 LTS x86_64。候选沿用源码包版本 0.1.1，构建标识为 `0.1.1-dc900c8a0744`。迁移 0001–0010 保持原样，schema 仍为 10。

| 任务 | 当前状态 | 实际证据 |
| --- | --- | --- |
| P5-01 | Linux 发布候选通过 | 在独立 HOME 中校验并安装 tar 包。用 P4 原版 daemon 生成库，使用候选 daemon 读取。验证前台和用户服务、备份、升级、二进制回滚、同根恢复、故障拒绝、恢复后生产准入标记、GUI 设置及卸载数据保留 |
| P5-02 | Windows GNU 交叉编译通过，原生验收待安排 | Linux 宿主使用本地固定 Ghostty 源及 Zig 缓存通过 `cargo check`。后续需真实 Windows 验证 ConPTY、同用户 Named Pipe ACL、Job Object、reparse point、后台隔离和安装 |
| P5-03 | Linux 发布候选通过 | Release CLI、IPC 能力探测、脱敏诊断、Skill、用户和运维文档与发布包一致。本机 Fake Provider、真实 Codex SSE、原生 Release GUI 和终端回归通过 |
| P5-04 | 可选，留待单独确定 | Tracker 适配属于后续范围，继续沿用已批准的本地准入、幂等和版本约束 |
| P5-05 | 原生平台验证待安排 | 当前宿主无 macOS 和 Apple SDK。后续需真实 macOS 验证 LaunchAgent、peer identity、APFS、工具隔离、进程生命周期与原生图形 |

- 路径 `target/dist/p5` 保存 tar.gz、DEB 和各自 SHA-256。tar.gz 实际完成用户级安装。DEB 完成摘要、临时目录解包、二进制执行及桌面入口和用户 unit 布局核查，系统级安装留给正式分发环境。
- 用户 unit `wmcterm-verify-p5-unit-1796701310.service` 实际启动、优雅停止、重启和清理 IPC。普通用户资源专项 `wmcterm-verify-p5-host-1796701311.service` 返回 CPU `20000 100000`、Memory `33554432`、PIDs `8`。验收使用独立目录和运行时链接，未修改日常服务配置。
- `wmcterm-verify-p5-release-1796701420.service` 用安装后的 Release 二进制完成真实本机 Codex 0.174.0、原生 GUI、五角色、Test Recipe、二进制工件、Diff、Review 和人工批准。恢复后继续查询原工件及批准历史。该 SQLite 备份为 995,328 字节，恢复暂停 Scheduler，生产启动须重新确认。
- 安装专项拒绝破损包、损坏备份、未知 schema、迁移校验失败、Git 目录身份变化、未决外部操作和已有数据库槽。备份先持有 daemon 锁，故障退出保留原数据。SQLite 伴随文件跟随源数据库成组封存。
- `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、两个 Release 构建、Workspace Test（506 通过、0 失败、4 个默认忽略）、P1/P2/P3/P4、UI、Runtime Control 和 Window State 回归通过。四个默认忽略用例涉及的协议、审查、资源控制和进程树清理分别由本轮真实 Codex、用户服务资源试验和运行中断回归取证。
- 生产派发默认关闭。实际在线单 Agent 证据继续沿用已验收的 P2 记录，本轮模型通信使用本机 SSE。归档不包含认证、Git 对象、Worktree 文件、宿主服务覆盖或外部业务副作用；可选 GUI 配置由操作员明确选择。未决外部效果和无法核实的仓库身份仍需人工协调。

安装产物通过 Intel UHD 730 Vulkan、后台 Mutter/Xwayland 的 30 秒暖机持续终端测试，1,237 帧，CPU 帧工作 p95 3.224 ms、p99 3.400 ms，峰值 RSS 115.2 MiB。固定 P2 对照仍为 7.421 ms，P4 混合负载的已批准数据继续有效。首轮样本 p95 3.112 ms，脚本在清理测试专用 GVFS 挂载时退出非零。清理该挂载并在测试会话关闭 GVFS FUSE 后复验退出 0，最终临时安装已卸载，测试数据仍在。 [物理 GPU 原始数据](benchmarks/p5-installed-physical-gpu.json) · [Release 人工门](screenshots/p5/release-gate.png) · [Release 文件工件](screenshots/p5/release-artifact.png)

复验命令 `WMCTERM_DIST_DIR="$PWD/target/dist/p5" CARGO_NET_OFFLINE=true scripts/package-release.sh --linux`。解包后运行 `python3 -B scripts/orchestration-package-smoke.py EXTRACTED_RELEASE --baseline-daemon P4_WMCTERMD`。真实 SSE 运行 `scripts/orchestration-workflow-smoke.py --unit UNIT --cli INSTALLED_WMCTERM --daemon INSTALLED_WMCTERMD --codex /usr/local/node/bin/codex --screenshots DIR --backup-roundtrip`，使用私有网络、三个控制器委托和后台 Xvfb。 [发布验收记录](benchmarks/p5-linux-productization.txt) · [安装及恢复说明](../README.md#linux-release-installation-and-administration)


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

P1 收口已提交为 `f641edeb0dc608648c3c95843dd5a51de466c9db`（本地），版本 `0.1.1`。变更范围可用 `git show --stat f641ede` 复核。发布线 `v0.1.1` 与 `release/0.1.1` 仍锚定设计文档新增前的 `f201ccc`。

## P2 实施与验收记录（进行中）

当前交付的是协议、持久目录和保守恢复的增量。生产 daemon 的 `dispatch_enabled=false`；Fake 调度与 cgroup 进程试验不参与生产任务派发。

| 任务 | 状态及实现位置 | 已验收及未完成 |
| --- | --- | --- |
| P2-00 | 已实现 Provider trait、静态注册表、Fake Provider、能力校验及不变 Agent revision；见 `wmcterm-orchestration/src/provider.rs`、`wmcterm-daemon/src/tasks.rs` | Fake 注入、缺能力、重复注册与 revision 校验单测通过。CLI 暂接受有界的 JSON 定义；已发布 revision 的旧内容通过集成测试。仓库 TOML 导入及完整资源策略仍待接入 |
| P2-01 | 已实现有界 stdio 读写、请求关联、版本钉定及通知过滤；见 `wmcterm-codex/src/headless.rs` | pipe fixture 验证乱序、超限、EOF、未知反向请求及输入字段校验；真实 0.174.0 App Server 本机 SSE 测试通过。stderr 仍由外层 fixture/未来 supervisor 持有 |
| P2-02 | 已实现握手、start/read/resume、turn start/interrupt、有效权限与 cwd 检查及作用域内事件 | 单测验证失败终态、旧 turn 通知与权限不符拒绝。真实测试通过握手、启动单轮、完成、历史读取和跨进程恢复；真实中断使用此前线协议探针，本次 Rust 适配器中断由 pipe fixture 验证 |
| P2-03 | 部分。新增 Linux cgroup fixture 进程组件 `containment.rs`，生产入口未接入 | 私有 systemd 委托单元 shell 写入子 cgroup 的 `cgroup.procs` 返回 EIO，仅观察到 `memory pids` 且缺 CPU 控制器。真实进程树清理与工具级 socket/DB/凭据、跨 Worktree、Git 元数据和网络隔离均未证实；生产执行门保留关闭 |
| P2-04 | 部分。Codex 连接内账本关联有类型的 request ID、有效 turn、输入与一次决策 | pipe fixture 验证相同数字/字符串 ID 分离、同连接回复、未知请求及重复拒绝。SQLite 请求表和重启过期规则就位，尚无已接入 runner 的持久请求事务、GUI 或 CLI 应答路由 |
| P2-05 | 部分。新增迁移 `0002.sql`、任务目录、显式 Worktree 绑定、内置单节点冻结、入队、未启动任务取消和未知副作用重试拒绝 | P1 → P2 数据迁移保留目录与事件；CLI/RPC 在真实临时 Git checkout 上验证幂等、取消和固定 revision，不能删除仍与活动 Execution 绑定的 Worktree。首次入队要求已创建的 ready Worktree，自动分配和后续任务编辑未实现 |
| P2-06 | 部分。持久全局暂停/恢复；项目暂停复用 P1 状态。事务调度由 `fixture_scheduler.rs` 的 in-process Fake 验证 | 重启维持暂停。Fake fixture 验证项目槽位、依赖顺序、优先级、租约和旧 generation 回调拒绝。真实 supervisor 驱动、运行中取消、退避与生产并发验收仍未接入 |
| P2-07 | 部分。`recovery.rs` 启动隔离上一 epoch 的活动 Run，保留 Worktree 写认领 | Fixture 验证进程身份不可查证时 Run 与 Turn 为 uncertain、待处理请求过期、已送达请求状态待核实、租约保留。真实外部事实协调与可证明清场后的解封未完成 |
| P2-10 | 部分。协议流可映射输出与用量通知，业务事件和迁移持久化 | Token 聚合、Transcript、资源统计、stderr 保存及运行诊断面未接入 |
| P2-08、P2-09 | 未完成 | 未实现 P2 原生 Task/Run 操作面板，未执行含后台 Agent、审批/输入和继续动作的 CLI/GUI 完整链路。现有终端和 P1 原生项目导航参与回归 |

### P2 前置验证

- `cargo test --offline -p wmcterm-codex --lib actual_codex_stdio_loopback -- --ignored` 使用固定 Codex CLI 0.174.0、空临时 HOME、私有 CODEX_HOME、本机回环 SSE 和合成模型响应。没有授权外模型或真实凭据。默认 suite 有意忽略该测试，单独运行才计作实测。
- `xvfb-run -a python3 scripts/orchestration-p1-smoke.py --gui --p2-catalog` 覆盖 P1 与冻结目录、版本不变性、排队记录、暂停恢复、取消及拒绝 uncertain 重试。带 `--require-nul --p2-catalog` 的版本使用临时构建的真实 Git 2.47.3。
- 默认沙箱禁止部分已有 Codex 交互回归的 socket 创建；有效全工作区结果来自支持回环私有 socket 及 Zig 缓存的宿主环境执行。
- 回归命令为 `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo test --offline --workspace`、`cargo build --offline --release --bin wmcterm` 与 `cargo build --offline --release -p wmcterm-daemon`。工作区测试记录为 481 通过、0 失败、2 个环境相关用例默认忽略；真实 Codex fixture 单独通过，cgroup 用例未越过宿主 EIO 前置条件。
- `scripts/runtime-control-smoke.sh target/debug/wmcterm`、`scripts/ui-smoke.sh` 和 `scripts/window-state-smoke.sh` 通过。未运行 Windows/macOS 后台与跨用户 IPC 实测。此次 P2 变更保持在工作区，未进入 P3。

### Linux 宿主补充验收（2026-12-04）

此记录补充并更新前述环境阻塞状态。[宿主验证矩阵](agent-orchestration-security.md#7-当前-linux-宿主验收2026-12-04)

- P1-03 跨用户 IPC 已通过。使用真实 UID 65534 验证两个层级，默认私有目录的 DAC 拒绝，以及专用 fixture Socket 可连接时的 `SO_PEERCRED` 拒绝。没有改动系统配置。
- P2-02 在 `wmcterm-codex/src/headless.rs` 加入固定版本的命名 profile 协商，要求启动与恢复响应确认生效 ID。pipe fixture 验证缺少 ID 时连接拒绝启动 Turn。真实 Codex 0.174.0 本机 SSE probe 验证命名 profile 的启动与恢复。旧的通用 sandbox 字段不足以区分读取权限。
- P2-03 cgroup 环境问题已定位为 systemd ExecStart 转义。使用单次原始 `write("0")` 自迁移后，真实用户单元的 Memory/PIDs 限制与进程树清理、临时管理员委托单元的 CPU 限流均通过。宿主的 user/PID/mount/network namespace 和 bubblewrap 均通过。生产 daemon 尚未接入这套作用域建立与验证流程。
- P2-04 真实工具流程验证命名 profile 针对 daemon Socket、数据库、合成凭据、另一 Worktree、共享 Git 元数据写与网络的隔离，并验证审批拒绝、继续、取消和异常恢复。headless 拒绝可扩大权限的接受回包。生产授权接受流程仍缺可证明的外层边界。
- P2-07 扩展 `scripts/orchestration-p1-smoke.py --gui --p2-catalog`。真实 daemon 异常退出后查证仍活着的 fixture 进程，重启隔离旧 Run、保留 Worktree 认领、拒绝重跑。fixture 由测试结束时显式清理。现有 daemon 无生产后台启动路径，真实 daemon → Codex Runner → 持久审批、Transcript、原生 Run 面板仍未验收。
- 本轮最终宿主回归通过 `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo test --offline --workspace`、`cargo build --offline --release --bin wmcterm` 和 `cargo build --offline --release -p wmcterm-daemon`。默认测试 482 通过、0 失败、3 个环境用例默认忽略，三项随后通过对应的宿主验证入口单独执行。Runtime control、UI、窗口状态 smoke 与真实 daemon GUI/catalog fixture 通过。宿主构建日志还记录一条未使用的 workspace `tracing-subscriber` 清单警告。

### P2 正式 Runtime 集成记录

实施基线为 P1 提交 `f641edeb0dc608648c3c95843dd5a51de466c9db`，应用构建版本为 `0.1.1`，Codex 协议验收版本为 `0.174.0`。集成基于 2026-12-04 补充验收后的工作区。当前变更保存在该工作区，未创建新的 Git 提交。

| 任务 | 实施位置和证据 | 剩余验收 |
| --- | --- | --- |
| P2-00～02 | `wmcterm-orchestration/src/provider.rs` 与 `wmcterm-codex/src/headless.rs`。Fake 与实际 Codex 均通过 daemon 的同一认领、Runner 和结算路径。实际 stdio 确认固定版本和命名 profile。 | 生产配置封装、在线模型与凭据注入。 |
| P2-03 | `wmcterm-daemon/src/{server,scheduler,runner,runner_fixture,containment}.rs`。真实 App Server 和子工具由 daemon 管理，验证 CPU、Memory、PIDs 设置、资源记录、作用域清理、真实文件落盘和租约释放。 | 当前桌面用户服务树无 CPU 委托。生产需要确定具备三个控制器的运行模式及模型传输边界。 |
| P2-04 | `wmcterm-daemon/src/requests.rs`。持久连接账本支持拒绝、到期、待发送标记和确认。真实 Codex 通过 CLI 拒绝及原连接确认。结构化输入接入 RPC 和 GUI。 | 真实结构化输入、审批超时及发送前后故障组合待实测。扩大权限的批准保持拒绝。 |
| P2-05～06 | `wmcterm-daemon/src/{tasks,scheduler,runner}.rs` 与现有迁移 2。草稿更新、依赖环检查、自动分配已有受管目录、显式绑定、暂停、原子认领、写租约、优先级老化、项目轮转和手动重试退避。正式集成验证暂停、持续会话、结束和指定 Turn 中断。 | 动态资源配额与更完整的负载压测待验证。无可用受管 Worktree 时需先创建。 |
| P2-07 | `wmcterm-daemon/src/{recovery,runner,runner_fixture}.rs`。真实 App Server 异常退出、实际工具写入后 SQLite 提交故障及 daemon SIGKILL 测试均保留 uncertain 写租约。重启可在原临时单元内清理有证据的旧 scope。 | 仍缺完整启动及审批阶段故障矩阵、跨单元旧进程对账、人工协调与可证明的租约释放。 |
| P2-08～09 | `wmcterm-app/src/{lib,i18n,orchestration_browser}.rs`、`wmcterm-core/src/lib.rs`、`src/{main,orchestration_cli}.rs`。原生命令面板可读任务、Run、审批与消息，支持创建草稿、入队、取消、重试、继续、结束与调度控制。Xvfb 实测 GUI 创建及重开后持久状态。 | 目前以命令面板呈现，独立 Run 面板、完整交互回归与正向批准均待验收。 |
| P2-10 | `wmcterm-daemon/src/runner.rs` 按游标查询有界消息增量，保存累计 Token、进程退出和 cgroup 资源。测试确认真实 Run 的 CPU 用量、内存峰值、PIDs 峰值及运行时长。 | 工具摘要、日志净化与保留、游标全量回放、完整诊断界面及磁盘满实测待完成。 |

验证入口为 `scripts/orchestration-runtime-smoke.py`，通过 `cargo build --offline -p wmcterm-daemon --example wmctermd-runtime-fixture --features runtime-fixture` 构建独立测试二进制。Fake 在私有临时目录运行；真实 Codex 在经授权的瞬时 systemd 单元启用 `Delegate=cpu memory pids`、`PrivateNetwork=yes`、`KillMode=control-group`，使用本机 SSE fixture 和临时受管 Worktree。测试没有读取真实登录凭据或向在线模型发送请求。Git 保留 P1 原有的受管 Worktree 及意图路径。生产安全准入保持关闭，P3 尚未进入。

最终宿主验证通过以下命令。

- `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo clippy --offline -p wmcterm-daemon --all-targets --features runtime-fixture -- -D warnings`。
- `cargo test --offline --workspace`。482 通过，0 失败，3 个宿主专用用例默认忽略。真实 Codex 与 cgroup 以本轮正式 Runtime 集成验证为证据。
- `cargo build --offline --release --bin wmcterm` 与 `cargo build --offline --release -p wmcterm-daemon`。
- `python3 -B scripts/orchestration-runtime-smoke.py --cli target/debug/wmcterm --fixture target/debug/examples/wmctermd-runtime-fixture --gui`。Fake、正式调度、Run/Session/Turn、写租约以及原生 GUI 草稿与重开通过。
- 上述验收脚本带 `--codex` 和 `--unit` 在临时单元执行实际 Codex 链路。通过真实工具落盘、访问隔离、资源记录、CLI 拒绝审批、关闭并重新打开原生 GUI 后处理同一待审批、同一 Session 多轮、主动中断、App Server 异常退出、SQLite 完成写入失败和 daemon SIGKILL 恢复。
- `xvfb-run -a python3 -B scripts/orchestration-p1-smoke.py --gui --p2-catalog`、`scripts/runtime-control-smoke.sh target/debug/wmcterm`、`scripts/ui-smoke.sh`、`scripts/window-state-smoke.sh` 均通过。保留现有未使用依赖清单警告。宿主验证未覆盖 Windows 或 macOS。

### P2 收口逐项复核

保留已验收核心在本地提交 `fba22f74f0e59e0bf633ab92a047c702a082d2a4`，其父提交为 `f641edeb0dc608648c3c95843dd5a51de466c9db`。应用版本 `0.1.1`，真实协议固定 Codex `0.174.0`。当前收口范围为 daemon 主机检测、恢复与租约、Codex 工具摘要、Git 核查、CLI/GUI、测试脚本及原有设计文档。

| 任务 | 当前验收证据 | 尚未满足 |
| --- | --- | --- |
| P2-00 | Codex 与 Fake 共用 Provider 接口和正式调度，内置单节点与不可变 revision 已验证。 | 生产资源配额配置及策略校验。 |
| P2-01 | 工作区测试覆盖协议解析、请求关联、乱序、超限及未知反向请求。Runner 分离并限制 stderr 采样。 | 生产 stderr 脱敏、保留和诊断。 |
| P2-02 | 固定握手、命名权限核验、实际 Turn、同线程继续、中断及工具摘要。 | 生产在线会话历史核验。 |
| P2-03 | 瞬时系统单元中的真实普通用户 Runner 已验证 cgroup 资源、实际隔离和清场。新增 `check-host`。 | 当前用户管理器子树仍缺活跃 CPU 委托。配置已加载，下次激活后待验证。 |
| P2-04 | 真实 App Server 已验证 CLI/GUI 拒绝、超时拒绝、结构化答案、旧 revision 拒绝、GUI 重开后处理同一请求及审批确认写入失败。 | 正向批准与线上外层边界，完整并发、连接及 epoch 故障组合。 |
| P2-05 | 任务版本、依赖校验、自动分配受管目录、显式绑定、幂等、运行取消与新批次重试。 | 完整多客户端压力测试。 |
| P2-06 | 事务认领、全局和项目限制、Worktree 写租约、暂停、优先级老化、轮转及最短重试退避。 | 合成时钟与突发入队的完整资源上限测试。 |
| P2-07 | 实际 Runner 进程异常、daemon SIGKILL、工具变更后提交失败、审批确认写入失败、脏目录协调拒绝及清场后的人工解封与新批次。保留旧 Run 与处置事件。 | 认领、启动、Turn 和审批发送前后的完整矩阵，磁盘满，跨生产单元处置。 |
| P2-08 | 原生操作视图支持草稿、状态、历史、待审批、继续、结束、中断及异常证据。GUI 重开可处理仍待决的真实审批。 | 独立 Task/Run 面板与完整中英文、组合字符和焦点矩阵。 |
| P2-09 | Fake、真实 Codex 本机 SSE、原生 GUI 与真实离线 Codex 链路通过。 | 在线模型端到端，尚未执行。 |
| P2-10 | Trace 用量累计去重路径、有界输出、归一化工具完成摘要、资源计量与异常原因。 | 完整日志脱敏与留存，慢客户端和可观测性压力验证。 |

当前生产门未通过，生产后台执行入口仍关闭。本轮只使用合成数据和本机 SSE，未读取现有 Codex 登录凭据或调用在线模型。

宿主回归通过 `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、`cargo clippy --offline -p wmcterm-daemon --all-targets --features runtime-fixture -- -D warnings`、`cargo test --offline --workspace`（482 通过、0 失败、3 个宿主用例默认忽略）、`cargo build --offline --release --bin wmcterm`、`cargo build --offline --release -p wmcterm-daemon`。Fake 及真实 Codex 集成复用 `scripts/orchestration-runtime-smoke.py --gui`，真实分支在瞬时单元加 `--unit` 和 `--codex`。 `xvfb-run -a python3 -B scripts/orchestration-p1-smoke.py --gui --p2-catalog`、`scripts/runtime-control-smoke.sh target/debug/wmcterm`、`scripts/ui-smoke.sh`、`scripts/window-state-smoke.sh` 均通过。 `wmctermd check-host` 在当前用户临时单元实测以非零退出并报告缺少 CPU 控制器，符合 fail-closed 设计。

最终宿主瞬时单元 `wmcterm-verify-runtime-1796381639.service` 返回成功。真实 Codex 审批确认写入故障保留 uncertain 请求和写租约，Git 干净也无法解封；工具写入后的失败在保留产物并核实基线后可以显式协调，原 Run 历史保留。

### 当前用户与现有 Codex 账户复核

基线为 `6042a69`。宿主 Codex 0.174.0 的 `codex login status` 确认使用 ChatGPT 登录。验证未创建新 Linux 或 Codex 账户，未读取或复制现有认证文件。固定源码审查确认实验性外部 token 方式要求调用方拥有刷新职责。常规 Runner 继续保持生产派发关闭。

- P2-00、P2-03。Agent Revision 支持有界 CPU、Memory、PIDs 配额。已有定义以此前固定值为默认。真实 Runtime 在 scope 设置并读回配额，运行启动证据保存结果。
- P2-03。新增 `wmctermd check-host --exercise`，验证真实 cgroup 的进程自迁移、CPU/内存/PIDs、退出与清理，要求当前普通用户和专用瞬时服务。使用瞬时系统单元实测 UID 1000、CPU `20000 100000`、内存 `33554432`、PIDs `8`。已加载单用户 drop-in 的当前用户服务仍报告 CPU 不可用。
- P2-04、P2-09。真实 Codex + 本机 SSE 新增同一 provider home 中的合成凭据、符号链接、App Server 的 procfs 及工具环境继承检查。待验证同账户专用授权和在线模型流量，正向批准仍保持关闭。

本轮真实 Codex 瞬时单元 `wmcterm-verify-runtime-1796382628.service` 通过全部离线和 GUI 场景，包括新增凭据边界及 `40000 100000`、`469762048`、`96` 的内核配额读回。Cargo fmt、离线 workspace Clippy、带 `runtime-fixture` 的 Clippy、离线 workspace 测试（482 通过、0 失败、3 个宿主用例默认忽略）、wmcterm 与 daemon 的 Release 构建、Fake/GUI、P1、Runtime、UI、Window State 回归全部通过。临时服务和测试目录已回收。

已登录用户无需重启即可完成临时委托验收。获授权后临时启用用户管理器根下的 CPU 控制器。通过 `systemd-run --user --slice=-.slice` 直属启动的 `wmcterm-verify-user-root-1796384201.service` 以普通 UID 1000 验证了 CPU、内存与 PIDs 配额。普通子 slice 路径仍缺 CPU，未用作验收路径。随后在 `wmcterm-verify-user-runtime-1796384222.service` 启用 `PrivateUsers=yes`、`PrivateNetwork=yes` 与三个控制器，真实 Codex、本机 SSE、GPU GUI、审批及异常恢复全链路通过。两次临时启用均恢复为原始 `memory pids`。专用测试 slice、服务、进程和目录已清理。持久 drop-in 在用户管理器下次激活后的委托未实测。

### 2026-12-06 P2 收口

工作基线 `6042a69`，保留此前已验证的未提交资源配额与账号边界修改。新增 `wmcterm-codex/src/headless.rs` 的精确单轮 Worktree 读取许可、`wmcterm-daemon/src/{requests,runner,runner_fixture}.rs` 的持久权限批准与重校验、CLI/GUI 对应动作，以及任务界面与故障测试。

- P2-04。真实 Codex 0.174.0、本机 SSE 模拟权限请求并收到单轮许可，之后的正常工具仍在配置的权限边界内。扩大到 provider home 的读取请求经 RPC 拒绝。命令提权请求继续拒绝。
- P2-08。Task/Run 独立视图在原有 GPU 窗口呈现，带项目、任务、Execution、会话及运行操作。Transcript 支持翻页，首页刷新与用户操作通过请求代次隔离。保留原生命令面板和终端入口。
- 当前活动用户管理器的启动时间仍为 2026-12-04，直属临时用户服务在原始配置下复核仍缺 CPU。真实验收可临时启用 CPU 并采用已验证的直属用户服务。
- 生产账户和模型转发尚未达到启用条件。当前范围包含离线真实 Codex 和 Fake 的正式 Runtime，生产派发保持关闭，未进入 P3。

最终用户级临时单元 `wmcterm-verify-user-runtime-1796566623.service` 返回成功。真实 Codex、本机 SSE 与新 GUI 验证正向审批、批准后隔离、越界拒绝、批准排队后超时转为拒绝、结构化输入和 GUI 重开。新增故障覆盖真实进程启动后写入证据失败、Turn 发送前的数据库失败，以及审批实际发送前的数据库失败。三条均保留写租约，Turn 和审批的发送故障在模型 fixture 上验证无对应外发。临时 CPU 恢复为 `memory pids`。本轮完成 `cargo fmt --all -- --check`、`cargo clippy --offline --workspace --all-targets -- -D warnings`、带 `runtime-fixture` 的 daemon Clippy、`cargo test --offline --workspace`（483 通过、0 失败、3 个宿主专用用例默认忽略）、两个离线 Release 构建及 Fake、P1、UI、Runtime、Window State 回归。

### 2026-12-07 一次性在线验收的前置检查

基线 `98301f7`。用户授权同一 ChatGPT 账户重新登录到专用 `CODEX_HOME`，批准的线上消耗范围为一个 Task、Execution、Run 和 Turn，且须事先限制模型请求数、Token 数和时间。

`scripts/orchestration-runtime-smoke.py --budget-preflight` 在普通用户临时服务运行。真实 App Server 通过端到端任务进入本机不转发端点。端点仅记录模型请求字段是否存在和请求长度。实际观测 1 个请求、0 个上游转发，输出、输入和 completion Token 硬上限字段均缺失。预检按判定以状态码 2 退出，Runner 清理通过。浏览器授权未发起，线上任务数为 0，未使用用户认证文件。该检查不计为在线验收通过。

P2-06、P2-10 继续补齐本地截止时间与 Token 观测。认领后的启动、握手及 Turn 共享单调时限，满额后清理进程，已发送且终态未知则保留写租约。Turn 按实际线程累计计数计算差量，缺失基线显式为未知，GUI 同时显示 Session 总量。相关文件为 `wmcterm-daemon/src/{runner,scheduler}.rs`、`wmcterm-app/src/orchestration_browser.rs` 与既有验收脚本。

最终预算预检单元 `wmcterm-verify-user-runtime-1796607518.service` 返回预期阻断码 2。真实离线端到端单元 `wmcterm-verify-user-runtime-1796607453.service` 通过。使用挂起模型 fixture 验证 5 秒 Run 截止、cgroup 清空和 uncertain 隔离。真实 Codex 转发的合成用量验证两个 Turn 各 5 Token、Session 累计 10 Token，另以单测覆盖重复、倒退、缺失基线。CPU 临时委托已恢复。最终完成 Cargo fmt、workspace Clippy、fixture Clippy、workspace 测试（484 通过、0 失败、3 个宿主专用用例默认忽略）、两个 Release 构建及 Fake、P1、Runtime、UI、Window State 回归。线上 Token 控制与用户服务持久委托仍待验收，生产派发关闭。

### P2 软预算及单次在线审批

基线 `89dfb66`。已经确认模型在途请求可能超出软预算、本地进程退出与服务端停耗并非同步，且单 Turn 内 Codex 自身有限传输重试可保留。实现位置为 `wmcterm-orchestration/src/provider.rs`、daemon 的 Scheduler、Runner、服务入口和独立验收 launcher，以及 `scripts/orchestration-online-trial.py`。后者连接受管临时 Git 项目和专用账户目录，生产二进制仍关闭后台派发。

已实测软预算 4 Token 收到真实 App Server 的 5 Token 统计后记录超额并阻止后续 Turn。普通用户本机验收验证外层宿主网络配置与内层工具隔离，官方 HTTPS 的未认证 HEAD 经既有环回路径返回 200。固定 Codex 的内置零重试配置探针预期阻断，当前授权允许 Provider 传输重试。未使用实时 Token 统计、输出上限或上下文窗口代替累计硬上限。

| 验收项 | 命令或验收入口 | 实际结果 |
| --- | --- | --- |
| 格式、静态检查 | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy -p wmcterm-daemon --all-targets --features test-fixtures -- -D warnings` | 通过 |
| 工作区测试 | `cargo test --workspace` | 485 通过、0 失败、3 个宿主专用用例默认忽略。SQL 单测验证第二个 Task、Execution、Run 或 Turn 的插入均被拒绝 |
| 发布构建 | `cargo build --release --bin wmcterm`、`cargo build --release -p wmcterm-daemon --bin wmctermd` | 通过 |
| P1、Fake 与现有终端 | P1、Fake GUI、`scripts/ui-smoke.sh`、`scripts/runtime-control-smoke.sh`、`scripts/window-state-smoke.sh` | 通过。覆盖既有 IPC、Git 恢复、真实 daemon 调度及 GUI 重连 |
| 真实 Codex 本机验收 | `scripts/orchestration-runtime-smoke.py`，普通用户临时委托单元 | 软预算和本机 SSE 闭环通过。合成宿主网络路径验证通过 |
| 真实在线账号和模型 | 专用 `CODEX_HOME` 下的官方 `codex login`，在线 launcher 前置等待 | OAuth 等待超时，专用凭据文件和一次性执行标记均未生成。在线 Task、Turn 和模型请求均为 0 |

P2 在线端到端验收和生产准入待完成。持久 CPU 委托需在用户管理器下一次启动后复验。当次临时委托已回收，生产派发保持关闭。

### 2026-12-07 专用账户单次在线执行

基线 `880df5b`。用户完成官方浏览器授权，正式 Runner 通过专用账户的 ChatGPT 身份检查。使用 `scripts/orchestration-online-trial.py` 在普通用户临时单元 `wmcterm-verify-user-runtime-1796610757.service` 执行。启动前修正了 `systemd-run` 的环境变量传递和临时目录前缀。两个原启动尝试均在创建 Task 前退出。

| 项目 | 实际结果 |
| --- | --- |
| Task / Execution / Run / Turn | 各 1 个，未创建第二次执行 |
| 在线结果 | `failed`，`provider_turn_failed`。Codex 原生历史显示 ChatGPT 账户路径不支持配置的 `gpt-5.5` |
| 用量、工具和 Worktree | 无 `turn_usage` 记录。预期的文件和工具隔离结果均未生成 |
| Runner 清理 | 退出证据记录 `scope_empty=true`，cgroup 路径已删除，`worktree_claims` 为 0，CPU 临时委托恢复为 `memory pids` |

本轮通过专用身份认证及在线错误后的进程和租约清理。在线生成、工具写入、在线态隔离和 P2 完整验收仍待通过。生产派发保持关闭。

### 2026-12-07 Codex 模型选择

基线 `8934f17`。本机交互式模型配置和用户提供的模型选择器确认使用 GPT-6.2-Sol。在空白 `CODEX_HOME` 中运行固定的 Codex 0.174.0，`model/list` 返回 11 个候选，`isDefault` 项的 ID 为 `gpt-6.2-sol`。使用不包含 `model` 与显式传入该 ID 的两次临时 `thread/start` 均返回 `model=gpt-6.2-sol`，未发送 Turn。候选目录和 Thread 模型回显仅提供选择依据，账户的推理能力以真实 Turn 验证。

Codex Provider 支持 Revision 的 `default` 或显式模型 ID。默认模式将选择交给 Codex，显式模式核对实际 Thread 模型。Session 记录 App Server 返回的有效模型。结构化 `modelNotFound` 和已确认的 ChatGPT 账户拒绝映射至 `provider_model_unavailable`，发布记录保留原模型选择，Scheduler 不自动重新执行。`scripts/orchestration-online-trial.py --model` 接受精确的 Provider 模型 ID，省略时采用默认模式。

| 验收项 | 实际结果 |
| --- | --- |
| 认证与在线推理 | 已使用专用浏览器登录，临时用户单元 `wmcterm-verify-user-runtime-1796611337.service` 运行 `--model gpt-6.2-sol`。Session 有效模型为 `gpt-6.2-sol`，唯一 Turn 返回 `completed` |
| 工具及 Worktree | 持久事件记录 `commandExecution`，退出码 0。两份预期产物均生成，验收标记匹配固定内容 |
| 工具安全边界 | 8 项探针均被拒绝，包括合成 Provider 凭据、宿主测试文件、其他 Worktree、SQLite、daemon Socket、Git 共享配置、`.git` 写入及模型网络侧监听端口 |
| 预算及终态 | 首个触发阈值的通知为 24,670 Token，输入 24,599（含缓存 12,160），输出 71。已记录 `run.token_budget_reached`。Codex 随后报告自然完成，daemon 将 Task 标为 `failed`，原因 `soft_token_budget_reached` |
| 计数及清理 | Task、Execution、Run、Turn 各 1，未调度重试。cgroup 已清空并删除，剩余写租约为 0，临时委托回收至 `memory pids` |
| Rust 与终端回归 | `cargo fmt --all -- --check`、workspace Clippy、`runtime-fixture` Clippy、`cargo test --workspace`（487 通过、0 失败、3 忽略）、两个 Release 构建、P1、UI、Runtime、Window State smoke 通过。真实 Codex 宿主网络本机预检通过 |

账户模型可用性、在线工具执行和本轮探针通过。软预算按约束记录超额，测试入口要求 Task 成功并返回失败。成功终态的在线端到端验收、用户管理器重启后的 CPU 委托及 P2 生产准入仍待完成。

### P2 收口分类与准入

下表引用上节真实在线运行的原始证据。历史 Task 的失败记录保留，未追加在线任务。

| 验收项 | 分类与结果 |
| --- | --- |
| 在线模型通信 | 真实在线通过，专用 ChatGPT 账户和 `gpt-6.2-sol` 的 Turn 完成 |
| Agent 工具执行 | 真实在线通过，命令完成且退出码为 0 |
| Worktree 产物 | 真实在线通过，两份预期产物和固定标记均核对 |
| 在线安全隔离 | 普通用户临时委托单元内八项探针通过，进程退出和写租约释放通过 |
| Token 统计 | 真实在线通过，总量 24,670，已缓存输入 12,160 属于输入 24,599 的子集，另有输出 71 |
| 软预算控制 | 真实在线记录阈值事件与超额 4,670。新语义由本机 SSE 回归验证，保留自然完成并停止后续 Turn |
| 任务整体预算合规 | 历史在线试验失败，24,670 超过 20,000 |
| 生产安全准入 | 未通过，持久 CPU 委托、正式 Launcher 与部署形态的隔离和恢复待验收 |

| 任务 | 当前证据与下一验收边界 |
| --- | --- |
| P2-00 | Codex 和 Fake 能力、Agent Revision 与可选预算通过本机测试。生产配置的授权应用仍待验收 |
| P2-01 | App Server stdio 在真实在线调用通过。运行日志改为结构化操作标识和数值错误码，正式运行模式的日志留存待验证 |
| P2-02 | 实际在线 Thread 和单 Turn、离线恢复和中断有证据。跨生产重启的本地 Session 历史待验证 |
| P2-03 | 临时委托下的实际在线 Runner、八项隔离和清场通过。普通用户目录服务模板及启动检查已实现，生产派发仍关闭 |
| P2-04 | 本机真实 Codex 的限权正向批准、扩大权限拒绝、输入、超时、旧 revision、重连及审批发送故障通过。生产 Launcher 下尚未复验 |
| P2-05 | 本机通过任务编辑、依赖与已有受管 Worktree 的自动绑定。无可用 Worktree 时仍需先创建 |
| P2-06 | 暂停、租约、项目轮转、旧 generation 及退避有本机证据。新增 96 个任务的事务调度压力测试，覆盖 3 个项目、全局 4 槽、项目 2 槽和 Worktree 唯一租约。多客户端生产压力仍待 |
| P2-07 | 本机真实 Runner 具备进程清理、审批与 Turn 边界故障注入及离线协调证据。新增 SQLite 页限制引出的 `SQLITE_FULL` 回滚测试，确认保留旧租约并在新 epoch 隔离。未模拟整个宿主磁盘耗尽，跨生产单元事实对账待验证 |
| P2-08 | 本机 GPU GUI + 实际 Codex SSE、审批重连及状态恢复通过。新增与 Run 终态独立的预算展示 |
| P2-09 | Fake、真实 Codex 本机 SSE、原生 GUI 及上表的真实在线能力有证据。预算合规的在线 Task 终态尚未通过 |
| P2-10 | 本机与真实在线用量和工具摘要可查。轮转继承 systemd journal，生产保留期和 Transcript 生命周期尚待验收 |

系统配置已加载 `DelegateControllers=cpu memory pids`，UID 1000 的活跃用户管理器子树仍为 `memory pids`。持久委托必须待用户保存工作并重启用户管理器或 Ubuntu 后复验。

本轮修改覆盖预算结算与 RPC 投影（`runner.rs`）、调度故障和容量回归（`fixture_scheduler.rs`）、GUI 预算显示（`orchestration_browser.rs`）、部署诊断和用户单元模板（`wmctermd check-production`、`packaging/linux/wmctermd.service`）。真实普通用户临时单元 `wmcterm-verify-deployment-1796612012.service` 启停通过。元数据验证拒绝缺失、符号链接和硬链接的凭据文件，接受私有普通测试文件的元数据，生产门始终关闭。试验使用合成文件，无线上调用。

`cargo fmt --all -- --check`、workspace 和 `runtime-fixture` Clippy、`cargo test --workspace`（490 通过、0 失败、3 忽略）、两个 Release 构建、P1、Fake + GUI、UI、Runtime、Window State 回归通过。

最终本机 SSE 与 GUI 单元 `wmcterm-verify-user-runtime-1796612098.service` 退出 0。合成用量 5 Token、软预算 4，Run 和 Turn 为 `completed`，预算 `exceeded`、超额 1，无第二个 Turn。前一轮 `wmcterm-verify-user-runtime-1796612021.service` 中 Codex 先确认中断，Run 和 Turn 为 `interrupted`，严格要求自然完成的旧断言因此失败。修正后的用例核对 Provider 终态与预算独立持久化，另有确定性单测覆盖自然完成、中断、用户取消和 Provider 失败。

### 重启后委托与发布 daemon 验收

基线 `9738e48`。系统重启后，`user@1000.service` 加载三个控制器的委托设置。未手动修改用户管理器的 cgroup。普通用户 `systemd-run --user` 启动资源单元后，父级启用了 `cpu memory pids`，并在后续独立单元重复验证。

验收单元全部回收后，父级实时 `cgroup.subtree_control` 回到 `memory pids`。持久配置使 systemd 能在有委托需求的用户服务启动时启用 CPU，空闲父级的实时列表不代表持久配置丢失。

| 项目 | 实测结果 |
| --- | --- |
| `wmctermd check-host --exercise` | `wmcterm-verify-persistent-1796614062.service` 退出 0，UID 1000，确认 CPU 20%、32 MiB 和 8 PIDs |
| 内核限制 | `wmcterm-verify-kernel-limits-1796614097.service` 以 `--ignored` 执行 containment 的两个宿主测试，CPU 实际限流、Memory 峰值与限额事件、PID 创建拒绝和子进程清场均通过 |
| `wmctermd check-production` | `wmcterm-verify-gate-1796614099.service` 返回状态 1。三个控制器可用，但探测进程的单元尚未启用子树控制器；专用账户和生产 Runner 准入仍为阻塞项 |
| 发布版 Launcher | `wmcterm-verify-release-codex-1796614268.service` 使用 `target/release/wmctermd run --verify-local-codex`，退出 0。真实 Codex App Server 的本机 SSE、受限批准、扩大权限拒绝、结构化输入、预算和工具隔离通过 |
| 原生集成 | `wmcterm-verify-release-codex-1796614361.service` 使用发布 daemon 和调试 GUI 客户端，审批重连及草稿恢复通过，退出 0。首次使用发布 GUI 客户端时窗口启动超时，发布客户端的组合场景仍待复验 |
| 跨单元恢复 | SIGKILL 前确认原 Runner scope 有进程。独立 systemd 用户单元中的发布版 daemon 查证并清场，继续持有写租约，核实 Git 基线和请求边界后由人工协调释放。原 Run 保留 `uncertain` 及处置记录 |
| Rust 与既有终端 | fmt、workspace 与 `runtime-fixture` Clippy、工作区测试 490 通过、0 失败、3 个宿主用例忽略，两个 Release 构建及 P1、UI、Runtime、Window State 回归通过 |

P2-00～02 延用先前在线证据，补齐发布二进制共享 Launcher 和实际协议回归。P2-03 持久控制器委托与实际资源限制已通过，专用账户 Launcher 的生产接线仍待完成。P2-04～06 在发布版的隔离运行中复验审批、结构化输入、继续、取消及写认领。P2-07 完成跨用户单元的本机隔离恢复与人工协调，在线副作用待人工核查。P2-08～09 的历史原生 GUI 及在线证据继续有效，预算内在线任务保持待验收。P2-10 日志使用原结构化脱敏与宿主 journal 保留规则，正式上线的保留期与 Transcript 生命周期仍待验收。普通生产派发保持关闭，本轮零在线任务。

### 正式账户、发布启动与 Transcript 生命周期

基线 `da57306`。正式账户 CLI、生产 Launcher 及显式启用入口已接线。生产准入保留 `authenticated_production_transport_unverified` 门。先前在线真实推理、工具写入、八项隔离及 24,670 Token 的历史预算失败保留。本轮未启动真实账户登录或在线任务。

| 任务 | 当前验收结果与剩余项 |
| --- | --- |
| P2-00 | 固定 Codex 0.174.0 能力查询、专用私有目录、凭据链接拒绝、无账户状态和独立网络中的合成账号退出通过。默认或显式模型沿用已验证机制。新正式账户命令的真实 OAuth 待用户授权 |
| P2-01 | 正式发布版 daemon 的真实 stdio、本机 SSE、结构化脱敏错误日志、stderr 字节上限与截断证据通过。journal 使用宿主保留和轮转规则 |
| P2-02 | 发布版真实 Codex 的 Session、Turn、继续、中断以及 daemon 重启后的历史查询通过本机验收。正式账户的生产模型传输待补验 |
| P2-03 | 沿用持久 CPU、Memory、PIDs 内核实测。正式单次入口在临时私有网络中以合成账户元数据启动，零 Task、Run、Session、Turn，准入门维持关闭。真实专用账户和正式 HTTPS 路由组合待验收 |
| P2-04 | 本机发布版拒绝扩权并验证限权批准、结构化输入、超时和 GUI 重连。正式账号的单次测试维持拒绝权限扩大策略 |
| P2-05 | 发布版 Task、Execution 和受管 Worktree 绑定、任务入队及恢复通过。本机执行使用已有可分配 Worktree |
| P2-06 | 发布版 Scheduler、取消、租约和慢客户端场景通过，沿用 96 个任务容量测试 |
| P2-07 | 发布版 daemon SIGKILL 后跨单元查证清场，保留 uncertain 与审计证据，已验证的离线边界可人工释放。涉及未知在线副作用的 Run 仍保留写租约 |
| P2-08 | Release GUI + Release daemon 实测原生入队、审批重连和继续。新测试记录窗口就绪时间，也保留前次无法定位的启动超时历史 |
| P2-09 | 正式发布组合的本机 SSE 证据和此前在线证据有效。使用正式生产 Launcher 的预算内在线闭环待授权 |
| P2-10 | 迁移 0003 及分页、30 天和 32,768 普通输出目标通过测试，验证 32,770 条合成输出的容量裁剪、uncertain 输出、工具摘要和写租约保留。验证八条慢 IPC 连接仍可并行服务 |

安装与账户命令见 [README](../README.md#linux-task-catalog-and-runtime-previews)。后续单次生产形态验收使用发布版 daemon 的 `--verify-production-codex`，要求独立临时数据、专用浏览器登录和一次性回执。预检不存在 Task 时只检查启动和状态，同一套 Launcher 执行真实认证检查后才进入 Turn。

最终 Cargo fmt、workspace 及 `runtime-fixture` Clippy、`cargo test --workspace`（491 通过、0 失败、3 个宿主用例忽略）、两个 Release 构建、P1、UI、Runtime、Window State 回归通过。`wmcterm-verify-authenticated-shape-1796615197.service` 用合成目录通过正式 Launcher 的一次性启动、消费回执、零执行和显式停机。`wmcterm-verify-account-logout-1796615316.service` 验证了独立网络中的合成凭据退出。

最终 Release 组合单元 `wmcterm-verify-final-release-1796615246.service` 退出 0。发布 GUI 实际执行项目导航、创建草稿、入队、打开 Run、处理重连后的审批、继续、完成、中断和取消。发布 daemon 跨单元恢复后继续提供历史与协调。窗口就绪样本约 0.10–0.14 秒；早期九秒超时未复现，旧测试压弃的启动输出无法追溯原因。新脚本分别报告显式进程退出、窗口就绪时间和启动错误。

### P2 正式生产准入

基线 `226774a`。用户授权在 Google Chrome 使用现有 ChatGPT 账户登录专用目录。`wmcterm-verify-production-online-1796615696.service` 通过正式发布版 `wmctermd` 的 `--verify-production-codex` 执行，使用与生产相同的账户检查、HTTPS 传输和 Runner Launcher，无独立 fixture 二进制参与。正式任务保持单次、180 秒本地时限及 50,000 Token 软预算。

| 在线验证项 | 实际结果 |
| --- | --- |
| 任务和模型 | Task、Execution、Run、Turn 各 1 个，`gpt-6.2-sol` 有效模型，任务 `succeeded`，原生 Turn `completed` |
| Token 与预算 | 总计 24,675，输入 24,598（其中缓存输入 12,160），输出 77。`within_budget`，超额 0。先前 24,670 的历史预算失败保留 |
| 工具与产物 | `commandExecution` 退出码 0，授权 Worktree 文件和验收标记匹配 |
| 权限与网络 | 合成凭据、宿主路径、其他 Worktree、SQLite、daemon Socket、Git 共享元数据、只读 Git 指针、模型网络侧端口均未被工具访问 |
| 资源及清理 | CPU `40000 100000`、Memory `469762048`、PIDs `96`；峰值约 53.7 MiB、64 PIDs。退出证据 `scope_empty=true`，cgroup 路径消失，写租约为 0 |
| 执行次数 | 无第二个任务、模型切换、自动继续、业务重试或购买操作 |

正式派发仍默认关闭。通过普通用户 `wmctermd.service` 显式使用 `run --enable-codex`。开启时校验服务归属、三个 cgroup 控制器、固定版本、专用 ChatGPT 登录、bubblewrap 与显式环回代理。旧生产进程身份未证明清场时暂停同一账户派发。能确认未创建 Turn 发送意图的生产 Run 可在 Git、请求和退出证据全部满足后显式协调，已发送或未知的在线副作用保留租约。

| 任务 | 最终验收依据 |
| --- | --- |
| P2-00 | Provider Registry、Agent Revision、能力和模型校验通过；正式专用登录和发布版启动实测 |
| P2-01 | 固定协议、限帧、乱序、反向请求、版本及有界 stderr 通过；正式在线 stdio 实测 |
| P2-02 | 有效权限和模型回显、Thread/Turn 启停、历史查询和恢复通过，正式在线 Turn 成功 |
| P2-03 | 持久委托、CPU/Memory/PIDs 内核限制、Exit/Timeout 清场、GUI 生命周期和八项正式在线隔离通过 |
| P2-04 | 现有本机真实协议验收覆盖限权批准、拒绝扩权、结构化输入、过期、重复、断开和重连，正式验收使用拒绝扩大权限策略 |
| P2-05 | 任务目录、事件幂等、Revision、DAG 无环校验、Worktree 冻结、显式取消及重试回归通过 |
| P2-06 | 合成时钟、暂停和优先级、96 任务负载、唯一租约及旧 epoch 检查通过；正式账户限单 Runner，未知进程禁止新认领 |
| P2-07 | 跨单元故障恢复、SQLite 备份恢复及 `SQLITE_FULL`、审批和 Turn 提交故障回归通过；正式恢复增加已证实的 pre-Turn 协调及未知在线作用域阻断 |
| P2-08 | 发布版 GUI 的项目任务导航、入队、审批重连、继续、中断、取消和进程所有权实测；中英文终端 UI 与输入焦点回归沿用通过证据 |
| P2-09 | 正式发布版在线闭环、Release GUI 本机真实协议、P1 和既有终端运行验证通过 |
| P2-10 | 结构化脱敏、光标分页、慢客户端与高频输出、工具/资源审计和预算去重回归通过；正式在线用量与资源已落库 |

**Linux 单用户 P2 已完成。** `wmcterm-verify-production-default-1796615990.service` 验证默认关闭。短时真实命名 `wmctermd.service` 使用专用 ChatGPT 凭据验证 `run --enable-codex`、三个控制器、Scheduler 状态、空队列重启及优雅停止。验证库 Task、Execution、Run、Turn 均为 0，无新增在线请求。首次重复启动检查碰到上一轮残余 Socket，改用实际 IPC 握手等待就绪后通过。

最终 `cargo fmt --all -- --check`、workspace 与 `runtime-fixture` Clippy、`cargo test --workspace`（492 通过、0 失败、3 个宿主用例忽略）、两个 Release 构建及 P1 回归通过。受影响的生产故障护栏补充测试通过。前轮已验证的 UI、Runtime、Window State、Release 原生 GUI、本机 Codex 和跨单元恢复证据继续有效。本轮停在 P2。

### v0.2.0-rc.1 正式发布准备

在保留上述 P5 产品化记录的基础上，候选采用提交 `4c4ad135a9fb`，Debian 版本 `0.2.0~rc.1`，schema 10。隔离 Ubuntu 22.04 系统级 dpkg 验收、候选安装后真实本机 SSE 与 Release GUI 回归、备份恢复均通过。四个默认忽略用例均单独实测通过。P5-02 Windows GNU 使用 Windows 10 目标宏完成编译核查，原生验收待办。P5-04 维持可选，P5-05 待 macOS 原生与 SDK 环境。

公开发布及生产推广待 Ghostty 和宿主 bubblewrap 安全问题闭环。候选安全审计、功能矩阵、校验值及复验命令见 [v0.2.0-rc.1 发布审计](linux-v0.2.0-rc.1-release-audit.md)。
