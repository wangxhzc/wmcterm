# wmcterm 原生项目管理界面重构设计

评审基线为 GitHub main 与本机 HEAD 的 c69e4b5（c69e4b5877386d8dafe3b1ce2dfd42281d8f9057）。本机源码与已核对的远程跟踪引用一致。本文交付源码核查和设计方案，线框与验收计划均待实施。P0–P5 既有验收见[原生 GUI 设计](agent-orchestration-ui.md)和[任务验收记录](agent-orchestration-tasks.md)。

## 1. 当前架构与问题

| 模块 | 当前实现 |
| --- | --- |
| 应用与终端 | WmctermApplication 同时持有窗口、业务导航、输入几何和终端 actor 句柄。winit 处理窗口输入和后台 UserEvent。PTY/VT actor 经 TerminalWake 发布快照，应用合并场景更新并申请重绘。现有 Session 保存 Workspace、Pane、Surface、终端恢复信息和窗口尺寸。[事件分派](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L11911) · [终端事件](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L1878) · [会话格式](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-session/src/lib.rs#L10) |
| 标题栏 | ui.rs 布局左侧三横线及右侧通知和窗口控件。lib.rs 单独计算命令框，并在其左侧追加项目按钮。普通点击、浮层点击、悬停和拖窗分别处理。[控件几何](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/ui.rs#L23) · [标题栏动作](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3955) |
| 项目页面 | orchestration_browser 用 View、Action、Prompt、Row 表达业务导航、内容和命令。palette_actions 将这些投影交给命令面板。旧项目目录还有单独的 ProjectCatalog 路径。全宽管理页和 Diff 页仍使用 command_palette_panel、命令查询及行命中。[投影类型](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/orchestration_browser.rs#L11) · [面板状态](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3135) |
| 异步 | 读取在后台线程执行，应用以全局 generation 拒绝过期响应。关闭 palette 会清除项目结果及刷新计划。Run 和 Review 约每 2 秒刷新，DAG 和节点详情约每 1 秒刷新。手工导航重置筛选和滚动。[后台调用](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3337) · [响应处理](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L12003) |
| 服务设置 | production_setup 调用用户级 systemd、daemon 状态 RPC 和官方专用账户命令，写入自有 drop-in。服务存在其他覆盖配置时保留原运维方式。[服务操作](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/production_setup.rs#L204) |
| 渲染 | 矩形与 glyphon 文本块使用现有原生渲染器。底层和叠加层已有独立文本失效及准备缓存。Diff 已有可见行投影、分段计时与物理 GPU 对照。[场景构建](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L8482) · [文本准备](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-renderer/src/lib.rs#L549) |

### 顶部项目按钮

- **位置与显隐取决于命令框。** 命令框居中且宽度限制为 180–456 逻辑像素。项目按钮宽 72 像素，位于命令框左边 84 像素，只有 command.x ≥ 124 时才加入。按公式，宽度小于 428 时会隐藏项目按钮，小于 500 时命令框可能侵入右侧控件区。默认窗口下限是 600×360。前述数值是公式边界，并非普通窗口上实测到的重叠。[布局公式](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3767) · [项目按钮](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3990) · [窗口下限](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L11857)
- **激活状态取决于 RPC 列表。** 项目按钮以 palette_visible && orchestration_rows.is_some() 高亮。初次加载会呈未激活，收到错误列表也可能高亮，打开普通命令面板会清除原项目视图。用户选择的模式应由显式状态表达。[高亮条件](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3990) · [关闭及清理](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L3135)
- **模式操作没有共同的命中规则。** 浮层打开时只对项目按钮单独放行，其他标题控件可能被面板外分支消耗。悬停在 palette 可见时提前返回。拖窗在导航点击未消费后用 y < 40 判定。鼠标已经换算为逻辑坐标，源码证据指向布局与输入路由耦合。标题栏通用标签的 TextBlock 还固定为 16 像素宽，长文字存在被裁剪的直接原因。[普通点击](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L5780) · [浮层点击](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L7080) · [悬停](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L7330) · [拖窗](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L6615) · [DPI](https://github.com/wangxhzc/wmcterm/blob/c69e4b5877386d8dafe3b1ce2dfd42281d8f9057/crates/wmcterm-app/src/lib.rs#L12166)

## 2. 两种主界面模式

采用独立 Workspace 和 Project 模式。首次启动进入 Workspace。顶部「工作区」「项目」明确切换。选中状态即时更新，在加载、离线及显示全局命令面板时保持可辨认。窗口、主题、字体、通知和渲染器共用现有实现。三横线继续展开或收起当前模式的侧栏，两种模式分别记忆状态。项目侧栏宽度与终端侧栏尺寸独立。

Workspace 保留现有标签、分屏、工作区列表和快捷键。Project 左侧只选择项目。顶部是搜索与右侧加号，项目行展示名称、分支和摘要，支持分页和上下文操作。底部保留全局后台服务及调度器。右侧项目标题始终显示名称和检出状态，下方是概览、任务、工作树、工作流、代码审查、项目设置。收起左栏后，标题区保留展开项目选择和当前页入口。窄窗口允许页签换行或使用页面选择控件。

Agent Definition 与 Workflow Definition 均按 project_id 持久化与查询。配置入口留在项目作用域，不创建全局副本。Agent、Test Recipe 和 Schedule 分别在工作流管理下作为项目级二级页。全局入口只承载 daemon、专用 Codex 与调度器等服务级能力。[Agent 数据模型](../crates/wmcterm-daemon/src/0002.sql) · [工作流作用域](../crates/wmcterm-daemon/src/workflows.rs)

命令面板只负责全局命令查询与选择。命令可进入 Project 路由，离开面板时保留目标页面。Open Registered Project 维持选择项目并明确打开终端的行为。Register Current Workspace 进入带目录的预览表单，由用户确认注册。原有终端命令明确切换或定位目标 Workspace，项目控件不会向焦点终端发送误操作按键。

## 3. 标题栏统一布局

新增纯布局函数 titlebar_layout，输入逻辑宽度、现有字体实际测出的标签宽度和布局选项，输出控件及可拖动矩形。控件以稳定枚举标识。绘制、命中、hover、光标、双击和窗口拖动都使用同一份几何快照。非模态浮层遵循同一标题栏规则，安全确认保持现有模态保护。只有拖动区的点击参与双击最大化判定。

| 区域 | 方案 |
| --- | --- |
| 左侧 | 保留三横线，随后放工作区和项目切换组。中英文标签按实际文字宽度与固定内边距分配。高亮直接读取 MainMode。 |
| 中部 | 命令入口在左右已分配区域之间占位，宽窗口显示标签及快捷键，紧凑时显示简短入口或图标。其余空白定义为拖窗区。 |
| 右侧 | 从右保留关闭、最大化、最小化和通知。通知计数沿当前 badge 规则，绘制与命中共用边界。 |
| 极窄 | 模式组放不下时改为标明当前模式的按钮，下拉保留两个目的地。命令入口进一步压缩。布局裁剪保证控件不重叠、不越界。 |

沿用 winit 物理到逻辑换算，在窗口尺寸、DPI、语言、主题字体或标签宽度变化后重算。600×360 至宽屏均可访问项目入口。内容区约 850 逻辑像素以上可显示列表与详情，640–849 依路由切换，低于此宽度采用单列和可收起导航。断点按实际可用内容宽度评估。并排 Diff 以行号及代码可读宽度为准，用户偏好单独保存。

## 4. 评审线框

### 工作区与项目主界面

    工作区模式
    ┌─ ☰ ─ [工作区] 项目 ───── [ 搜索命令  Ctrl+Shift+P ] ─── ● ─ — □ × ┐
    │ 搜索工作区    │ 标签一  标签二                    │ 标签三         │
    │ 工作区 A      │ 终端 A                            │ 终端 B         │
    └───────────────┴───────────────────────────────────┴────────────────┘

    项目模式
    ┌─ ☰ ─ 工作区 [项目] ───── [ 搜索命令  Ctrl+Shift+P ] ─── ● ─ — □ × ┐
    │ 搜索已加载项目  [+] │ 项目 A    release-3.2.1 · 已启用               │
    │ ▸ 项目 A            │ 概览  [任务]  工作树  工作流  代码审查  项目设置 │
    │   release-3.2.1     ├──────────────────────────┬────────────────────┤
    │   项目 B            │ [状态 ▾] [搜索本页] [+]   │ 修复配置解析       │
    │   main              │ 标题        状态  优先级 │ 概要 执行 变更 审查 │
    │ [加载下一页]        │ 修复…       草稿    P2   │ [标题]  [优先级]   │
    │                     │ 检查…       待审查  P3   │ [任务说明        ] │
    ├─────────────────────┤ [上一页] [下一页]        │ [保存草稿]         │
    │ 后台服务 · 调度器   │                          │ [Agent / 工作流]   │
    └─────────────────────┴──────────────────────────┴────────────────────┘

### 注册、重跑与审查

    注册项目                            选择性重跑
    ┌─────────────────────────────┐    ┌─────────────────────────────────┐
    │ 目录 [                    ]  │    │ 父批次 #04    候选 <短 OID>      │
    │ [用当前工作区目录] [预览]   │    │ ☑ implement_linux               │
    │ Git 根 /…/checkout          │    │ ☐ implement_docs                │
    │ 分支 release-3.2.1          │    │ [生成预览]                      │
    │ HEAD <短 OID>               │    │ 重跑 implement_linux → test…   │
    │ 名称 [        ] [确认注册]  │    │ 复用 implement_docs 已验证工件  │
    └─────────────────────────────┘    │ [修改范围] [创建新批次]         │
                                       └─────────────────────────────────┘
    执行批次 #04 / 人工审查
    ┌─────────────────────────────────────────────────────────────────────┐
    │ 候选 <OID> · 快照 <ID>       测试 [2/2 必需通过]  Reviewer [Findings] │
    │ 文件树          │ 统一 / 并排 Diff  旧行号 / 新行号  评论           │
    │ 文件 A          │ 代码与行级锚点                                     │
    │ 文件 B          │                         [拒绝] [要求修改] [批准] │
    └─────────────────────────────────────────────────────────────────────┘

目录变更即撤销旧预览，确认携带预览 OID 和仓库身份，由 daemon 复核。已有项目提供跳转。新用户可从 Workspace 建立本地 Git 仓库再注册，首期注册既有本地 checkout。窄窗口沿同一路由依次展示列表和详情，后退恢复选择及滚动锚点。

### 全局后台服务

    全局 / 后台服务
    ┌─────────────────────────────────────────────────────────────────┐
    │ 用户服务   运行中       最近检查 14:20     [刷新] [安全停止]    │
    │ 生产派发   未启用       调度器 正常        [查看运行约束]       │
    ├─────────────────────────────────────────────────────────────────┤
    │ 专用账户   已授权                           [重新授权]          │
    │ Codex 路径 [/usr/…/codex                 ]                     │
    │ 模型路由   本机 CONNECT 端口 [           ]                     │
    │ 启动检查   资源委托 / 运行时 / 账户目录 / 模型路由              │
    │ [保存并启用派发配置]                      [启动用户服务]       │
    └─────────────────────────────────────────────────────────────────┘

入口可在 daemon 离线时打开，显示来自用户服务管理器的状态和最近可用 RPC 信息。检查项区分未执行、通过、失败、当前运行范围不适用。服务配置与启动分别确认，排队任务的影响在启动确认中展示。

## 5. 页面设计与迁移矩阵

「当前」指 c69e4b5 的 GUI，「目标」为待实施的界面。后台能力依据实际分派和字段开放，服务版本缺少能力时说明原因。项目、任务和其他列表分别保留当前服务支持的查询语义。

| 页面 | 当前 GUI 与后端 | 目标布局与契约边界 |
| --- | --- | --- |
| 项目概览与设置 | 已有注册预览、概览和暂停恢复。project.preview/register/list/get/update/archive。 | 页首展示项目状态、checkout、基准、仓库身份以及各模块入口。设置独立编辑名称、基准、目录和状态。重新关联先预览再校验身份，归档需确认。列表按 ID 游标分页。搜索首先覆盖已加载条目，并明确范围。没有建仓、clone 或服务端名称搜索 RPC。 |
| 任务 | 已有草稿、状态、分页、Agent/Workflow 选择、入队及取消。task.list/get/create/update/enqueue/retry/cancel。 | 标题、状态、优先级、目标 Worktree 和最近 Execution 分列。工具栏放新建、状态筛选及搜索本页。详情分概要、执行、变更、审查。编辑草稿时保留原 revision 和输入，入队前确认实际选中的定义修订及 Worktree。冻结后显示只读内容。服务端列表支持状态与 ID 游标，无全文搜索或按优先级、更新时间排序。 |
| 工作树 | 概览列出并创建受管 Worktree。worktree.list/get/create/remove、operation.get。 | 显示分支、路径、基准 OID、状态和已知关联。创建和删除走持久化意图及回执，删除前明确目标和保护语义。打开终端限于经验证的普通项目 checkout。受管目录有路径查看和任务入口。当前通用受管写 Shell 租约及外部 Worktree 导入无适用 RPC，冲突续作沿用专门认领。 |
| Execution、Run、Transcript、审批 | 已有运行跟随、节点状态、结构化输入与审批。execution.get/pause/resume、node.pause/resume、run.get/list/transcript/continue/finish/interrupt/diagnose/reconcile、session.get、turn.get/list、request.list/reply/cancel。 | 批次头显示冻结定义、候选 OID、资源与预算。节点导航到 Run，详情分状态、会话、Turn、输出、工具与待处理请求。Transcript 用序列号分页及追尾，滚离底部保留锚点，显示裁剪范围。操作由服务端接受范围和已有证据约束。Task 返回最近 Execution，Run 按节点查询，审批按 Run 查询。没有按 Task 分页列出全部 Execution 的接口，也没有全局审批查询；已知批次与通知仍可跳转。 |
| 工作流与 DAG | 任务可选择修订和输入，已有依赖视图、节点动作。workflow.templates/validate/publish/list/get/revoke。 | 独立定义表格与 TOML 表单，先验证再发布，模板可预填。运行批次展示冻结版本。DAG 使用有界拓扑层和稳定节点 ID，配同源节点列表作为键盘入口。详情分依赖、工作树、运行、工件和阻塞原因。节点状态变化局部刷新。现有 DSL 编译器决定合法性。 |
| Agent | 现有入口主要为任务和审查选择修订。agent_definition.list/get/publish。 | 以定义与修订分组，显示模型、权限、工具、预算及策略，发布生成新修订。现有 list 仅返回最多 20 个活动修订，达到上限时显式标明。无前端可用的全账户模型枚举或通用 Agent 撤销 RPC。保留默认模型及明确 Provider ID 输入。 |
| Test Recipe 与 Artifact | 已有测试配方浏览、实际测试证据及工件预览。test_recipe.list/get/publish、artifact.list/get。 | 测试配方表格和修订表单展示 argv、受控 cwd、必需项、超时及资源限制。报告通过节点关联实际退出状态和冻结候选。工件按类型、来源、大小和哈希展示，文件和 JSON 使用有界分页，访问继续由 daemon 校验。 |
| Diff、Review 与 Gate | 有快照、统一及并排 Diff、行级评论、Reviewer 和人工决定。diff.snapshot/get/list/page/file/untracked、diff.comment.list/add/update、review.start/get/list/decide/decision、gate.get/resolve。 | 项目审查页经任务进入最近批次，已有深链接仍能打开历史。审查页含文件树、Hunk、行号、评论、Findings 和同一候选的实际测试证据。决定携带相关 Snapshot、Execution 和 revision，冲突时保留备注。review.list 按 Execution 取最近 20 条，暂无项目审查索引或全历史游标，不向全部任务扇出查询。 |
| Git Integration 与选择性重跑 | 冲突节点已有认领、提交、取消，重跑已有文本录入及预览。integration.edit.begin/submit/cancel、task.retry.preview、task.retry。 | 冲突详情显示来源提交、受管目录及操作证据。节点选择器按稳定 ID 选取并映射到后端 key。先预览实际重跑与复用范围，再确认新批次。改动节点或输入需重新预览。候选变化后，旧测试、审查和人工批准不被当作新候选验收结果。 |
| 周期任务 | 当前无独立 Project 页面。schedule.list/get/create/update/pause/resume/disable 已实现。 | 项目级列表显示状态、工作流修订、UTC 周期和下一次触发。详情编辑适用字段，显示阻塞原因及最近 20 次发生记录，通过历史链接打开触发的 Task/Execution。 |
| 全局服务与调度 | 现有后台设置、账户命令、服务启停和 Scheduler 控制。service.hello/status/diagnostics/stop、scheduler.status/pause/resume、用户级 systemd 和 wmctermd codex-account。 | 页面将服务状态、专用认证、Codex 路径、现有可信本机 CONNECT 路由、生产准入和调度状态分组。显示实际原因、检查范围和时间。浏览器授权继续使用专用 CODEX_HOME。启用配置、启动服务分别确认，现有 drop-in 及无法安全管理的服务实例沿用运维入口。Launcher 继续裁定正式准入。 |

[项目与服务分派](../crates/wmcterm-daemon/src/service.rs#L120) · [Task 和 Agent](../crates/wmcterm-daemon/src/tasks.rs#L19) · [工作流定义](../crates/wmcterm-daemon/src/workflows.rs#L47) · [Run 与输出](../crates/wmcterm-daemon/src/runner.rs#L965) · [按 Run 查询审批](../crates/wmcterm-daemon/src/requests.rs#L130) · [审查](../crates/wmcterm-daemon/src/review.rs#L44) · [周期任务](../crates/wmcterm-daemon/src/schedules.rs#L19) · [CLI](../src/orchestration_cli.rs)。

## 6. 状态与输入路由

| 类型 | 责任与生命周期 |
| --- | --- |
| MainMode | 主窗口持有 Workspace 或 Project。仅显式切换和导航命令改变模式，RPC 回执无权切换。 |
| WorkspaceUiState | 保留现有 active Workspace/Pane/Surface、终端焦点、查找和侧栏状态。 |
| ProjectNavigation | 记录项目 ID、页面路由、详情返回栈和侧栏状态。全局设置路由没有项目作用域。切回终端仅暂时隐藏，不丢失导航。 |
| ListState / DetailState | 保存当前查询、筛选、游标、可见选择、滚动锚点及选项卡。筛选变化重置对应游标。列表更新按对象 ID 恢复选择。目标被删除或归档时清空对应详情并显示原因。 |
| PageLoad | 首次加载、空、就绪、刷新中、过期只读、失败。刷新失败保留最后成功的内容和时间，明确重试入口。 |
| RequestTicket / PendingAction | 读取按目标、参数和 generation 关联。写入按动作、实体、revision 和幂等键关联，状态独立于当前选择。 |
| InputFocus | 终端、项目控件、命令面板、通知和模态确认分别持有焦点。输入法预编辑和鼠标捕获归原所有者。 |

- 模式切换只改变显示和焦点。保留对象 ID、PTY PID、actor、快照和输出持久化。项目模式的滚轮、键盘和文件拖入不会转送给终端。切换不触发创建、关闭、恢复或 resize。实际调整窗口或 DPI 时，终端尺寸沿原 Workspace 布局重新计算。
- 离开 Workspace 时向原捕获终端发送应有的鼠标释放，结束旧拖拽和 IME 预编辑。回来按稳定 ID 恢复焦点，原目标消失时按当前 Workspace 选择有效 Pane。Esc 优先退出弹窗、搜索和临时菜单，随后在窄屏返回上一级。切换模式使用明确的顶部入口。
- 交互优先处理现有安全模态和窗口关闭，再按浮层与统一标题栏命中分派，最后交给当前模式。全局命令面板退出后恢复原页面。终端 IPC、Hook 和 Skill 仍走原对象目标和命令契约，外部 IPC 不因当前项目页重写目标。

### 请求、刷新与恢复

1. 读取 ticket 包含路由、对象 ID、查询参数和 generation。仅接受匹配当前路由且仍有效的回执。离开页面可忽略旧读取，刷新时保留现有视图。A 项目迟到的响应不会覆盖 B，也不会从终端重新弹开项目模式。
2. 在后台 worker 调用现有有界 JSON-RPC 客户端。限制并行读取和排队，合并同一视图刷新，仅让可见页轮询。Run/Review 和活动 DAG 可沿用约 2 秒和 1 秒的既有频率。账户授权和 systemd 等较长操作独立运行并显示等待。离开页面不等于取消已发送的业务请求。
3. 写操作固定目标、revision、参数和幂等键。重复点击归并。超时后先查询资源、意图或已知回执。同一语义若允许重发，沿用原键。重新编辑参数或确认新 revision 后生成新意图。版本冲突展示服务端值、保留表单，业务状态仍由 daemon 更新。
4. 重连先握手，daemon 实例变更时废弃有关旧连接的回执，事件流身份变化时重新读取当前资源。首期使用已有读取和游标。现有客户端返回文本错误，保留原诊断，结构化错误可在客户端解析现有 wire 格式，发布协议无需扩展。
5. 导航和筛选首期保存在窗口内。终端会话格式与恢复流程原样沿用。如后续需要跨启动恢复项目页，单独保存有限的 GUI 导航偏好并校验项目 ID。账户、审批、原始响应和 Transcript 不进入界面偏好文件。

## 7. 源码迁移与渲染

| 路径 | 拟调整 |
| --- | --- |
| wmcterm-app/src/lib.rs | 保留窗口生命周期和应用事件循环，加入 MainMode 与独立项目状态，按模式分派窗口输入和场景。 |
| ui.rs / titlebar.rs | 纯几何、控件 ID、标题栏布局快照及命中。复用已有主题、文本编辑、滚动和可见区域计算。 |
| project_ui | 页面路由、结构化业务模型、工具栏、列表、详情及投影。按实际复用拆分目录与任务、执行与审查、定义与设置。 |
| project_ui 的 daemon 适配 | 从 orchestration_browser 提取已有查询、写操作参数和权限条件，让页面消费有字段的投影，绑定稳定 ID。继续复用 wmcterm_orchestration。 |
| orchestration_browser.rs | 迁移阶段将尚未重做的详情放在 Project 内容区，逐页抽取业务动作、移除 Row 投影。最终命令面板回归全局动作注册表，业务数据在 project_ui 维护一份。 |
| production_setup.rs | 保留账户与用户服务操作，接入异步设置页。其他运行模式、正式 Launcher、单账户容量、凭据和代理规则由原实现裁定。 |
| terminal_runtime、session_persistence、wmcterm-session | 保留 PTY/VT actor、快照、持久化路径与格式。终端控制 RPC 继续从原入口分派。 |

项目模式构建当前可见内容，隐藏终端仍持续接收快照及持久化输出。不可见的终端内容变化不用重新准备终端文本，返回时从最新快照绘制。沿用 wgpu、glyphon、现有底层与叠加文本失效、字体和 Glyph Atlas。对稳定对象复用可见行及已有文本布局。大列表有界分页，Diff 和 DAG 只做可见投影，Transcript 用有界窗口与补读游标。尺寸、DPI、字体和主题变化按既有规则失效。以 5,000 条 fixture 任务验证有界分页、队列和渲染。服务端缺少汇总或搜索接口时按实际加载范围展示，不全量扫描补数。

## 8. 分阶段实施

| 阶段 | 可独立验收的结果 |
| --- | --- |
| M1 主窗口外壳 | 统一标题栏，建立两模式与焦点路由，保留命令面板。将未迁移业务视图暂时移入独立项目内容区。验收拖窗、状态提示、中英文、宽窄屏及 DPI。 |
| M2 日常管理 | 完成侧栏、项目注册及设置、Worktree、任务列表和草稿详情。验收预览过期、重复注册、版本冲突、分页和 Worktree 操作保护。 |
| M3 执行与审查 | 迁移批次、DAG、Run、Transcript、审批、工件、Diff、Review、Gate 和重跑。验收分页恢复、候选一致性及旧批准失效。 |
| M4 定义与运维 | 完成 Workflow、Agent、测试配方、Schedule 及全局服务设置。核查页面能力与服务契约，清除旧 palette 业务状态。 |
| M5 集成与性能 | 执行 Release 原生验收、Linux 终端回归和物理 GPU 性能对照，保存截图与采样证据。安装和发布另行确认。 |

## 9. 回归与性能计划

- **几何和输入。** 以 600、900、1280、1920 逻辑像素及极窄模拟覆盖布局。验证中英文、缩放 1.0/1.25/1.5/2.0、跨屏 DPI、鼠标边界命中和通知菜单。用隔离 GUI 测试切换模式中的 IME、滚轮、鼠标报告、按键重复、拖拽和焦点恢复。普通终端、本地 SSH fixture、交互式 Codex/Claude 测试会话保留 Terminal ID 和 PID，切换期间输出与历史完整。
- **并发与故障。** 以 fixture 注入乱序回执、重复点击、慢响应、断线和 daemon 换实例。验证关命令面板保留项目页，迟到响应不夺焦点，草稿冲突保留输入。复用项目、Worktree、Task、Workflow、审批、工件、Review、计划和 uncertain 协调回归。使用 Fake Provider 和受影响路径的固定版 Codex App Server 加本机 SSE。后台生产派发保持关闭。
- **工程回归。** 运行 cargo fmt --all -- --check、cargo clippy --workspace --all-targets -- -D warnings、cargo test --workspace，以及 wmcterm 和 wmctermd 两个 Release 构建。运行 [UI](../scripts/ui-smoke.sh)、[Runtime Control](../scripts/runtime-control-smoke.sh)、[Window State](../scripts/window-state-smoke.sh)、[P1/P2 目录](../scripts/orchestration-p1-smoke.py)、[运行](../scripts/orchestration-runtime-smoke.py)、[Diff](../scripts/orchestration-diff-smoke.py) 和 [Workflow](../scripts/orchestration-workflow-smoke.py) 回归。使用临时目录与隔离显示，记录忽略用例及受影响的宿主专项。
- **物理 GPU。** 沿用 Intel UHD 730、Vulkan、独立 Mutter/Xwayland 后台显示和 Release 条件。保持原有 180 行/秒 PTY 和实际 Diff、DAG、Transcript 负载。终端可见的混合测试继续使用原负载对照。项目模式隐藏同窗终端时，另保留可见终端或原混合 fixture 测输入回执，独立核验隐藏期间输出完整性。统计样本数、暖机 p50/p95/p99、冷窗口最大值、RSS、实际输入回执和输出完整性。
- **预算判定。** 使用同版本、同环境、同负载、同轮暖机持续输出终端 p95 × 1.20。保留 P2 固定提交 7148912 的 7.421 ms 对照与历史 2.496 ms 失败记录。frame_work 记录 CPU 场景与渲染回调，GPU 执行和实际呈现分开解释。验证报告的验收结果与命令退出码，软件渲染仅用于功能验证。[性能脚本](../scripts/orchestration-gpu-smoke.py) · [现行标准](agent-orchestration-tasks.md#L209)

本设计保持既有 daemon、Scheduler、Runner、安全隔离、Git 写租约、生产默认关闭及 schema 10。全量运行历史索引、全项目审查搜索、通用受管写 Shell 与内建 Git 建仓属于当前接口缺口，可独立立项。当前交付停在源码核查和方案评审阶段。

## 10. M1–M2 实施范围

Workspace 与 Project 已使用独立模式。项目侧栏集中选择项目，领域入口移入右侧标题区。项目数据、表单、查询 ticket 和提交状态位于 project_ui.rs。标题栏几何由 ui.rs 统一计算。终端输入、通知和 IPC 仍由现有应用入口处理。原编排投影仍承载运行、审批、Diff、Review、DAG、工件、重跑和后台设置的兼容详情。打开这些详情使用 Project 内容区，与命令面板开合分开。

当前可从任务进入最近批次及关联详情。完整 Execution 历史分页与结构化执行页面留到 M3。工作流、Agent、测试配方、周期任务和运维页的结构化迁移留到 M4。项目与任务文本搜索覆盖当前页。Worktree 关联只展示有限任务页可查到的记录，Git 操作原因取已有 operation.get 回执。项目注册的原生目录选择器按当前目录列出有界目录项，也支持直接输入绝对路径。

标题栏宽度和状态、项目切换和离线信息、草稿、选择性重跑兼容入口及 Worktree 安全限制属于本阶段。同窗终端可见负载与完整多视图混合验收留到 M5。后台接口和数据库保持原版。


### 验收记录（2026-12-09）

| 验证 | 实际结果 |
| --- | --- |
| Cargo fmt、Clippy、Workspace Test | 格式与 Clippy 通过。宿主单线程 Workspace 测试 513 通过、0 失败、4 项默认忽略。项目读取乱序、预览失效、写入核对与分数宽度布局均有回归断言。 |
| Release | wmcterm 和 wmctermd 均构建成功。截图与项目 GUI 验收使用交付 Release、隔离 Xvfb、临时 checkout 及私有 daemon。 |
| 新项目入口 | 验证模式切换和同一终端 Surface、Shell PID 和输出，独立命令面板、注册、重复注册、真实两行任务说明、任务第二页、旧执行详情入口、Worktree 创建与脏目录拒绝、侧栏收起、服务离线及重新启动后的界面。 |
| 标题栏与 DPI | 中英文、600×420 窄屏、150% X11 缩放通过。实测发现并修复了 resize 后浮点舍入反转命令框区间的问题。几何测试继续覆盖 1.0、1.25、1.5 和 2.0 坐标换算。跨物理显示器热切换留待宿主组合复验。 |
| 旧界面、IPC、Hook、Skill | UI、Runtime Control、Window State、P1 GUI、P2 目录和隔离 Agent 集成更新测试通过。Fake Provider 复验真实 daemon 中的慢客户端、Scheduler、Session/Turn 与资源释放。 |
| 模型和部署 | 使用离线 fixture，生产派发保持默认关闭。保留本机已安装版本，并停在 M1–M2。 |

复现用例：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd
xvfb-run -a -s '-screen 0 1440x900x24' python3 -B scripts/project-ui-smoke.py \
  target/release/wmcterm target/release/wmctermd --shots /tmp/wmcterm-m2-shots
xvfb-run -a python3 -B scripts/orchestration-p1-smoke.py \
  target/release/wmctermd target/release/wmcterm --gui --p2-catalog
cargo build --release -p wmcterm-daemon --features runtime-fixture --example wmctermd-runtime-fixture
python3 -B scripts/orchestration-runtime-smoke.py --cli target/release/wmcterm \
  --fixture target/release/examples/wmctermd-runtime-fixture
scripts/ui-smoke.sh
scripts/runtime-control-smoke.sh target/release/wmcterm
scripts/window-state-smoke.sh
scripts/test-update-agent-integration.sh target/release/wmcterm
python3 -B scripts/project-mode-gpu-smoke.py target/release/wmcterm --report /tmp/wmcterm-mode-switch.json
```

交付 Release 的物理 GPU 检查使用 Intel UHD 730、Vulkan、独立 Mutter/Xwayland、900×620 窗口和每秒 180 行负载。连续 Workspace 采样 209 帧，p95 2.925 ms。模式切换采样 215 帧，p95 2.809 ms，p99 3.482 ms，峰值 RSS 110.8 MiB。8 次切换期间 3,600 行 PTY 序列完整，返回终端后的本地输入回执 5.7 ms。持续终端通过固定 P2 7.421 ms 对照。这次模式切换包括终端隐藏时段，以专项诊断使用，同可见负载的 20% 完整混合验收留到 M5。[GPU 原始帧时间](benchmarks/gui-m2-mode-switch.json)

### Release 界面截图

| 界面 | 截图 |
| --- | --- |
| 主窗口及独立命令面板 | [Workspace 英文](screenshots/gui-m2/01-workspace-en.png) · [Project 英文](screenshots/gui-m2/02-project-overview-en.png) · [在 Project 中打开命令面板](screenshots/gui-m2/03-project-command-palette-en.png) |
| 项目导航 | [注册与 Git 预览](screenshots/gui-m2/04-registration-en.png) · [项目设置](screenshots/gui-m2/10-project-settings-en.png) · [收起侧栏](screenshots/gui-m2/08-project-sidebar-collapsed-en.png) |
| 任务和工作树 | [任务列表](screenshots/gui-m2/05-task-list-en.png) · [草稿表单](screenshots/gui-m2/06-draft-en.png) · [第二页](screenshots/gui-m2/15-task-page-two-en.png) · [Worktree 与详情](screenshots/gui-m2/07-worktrees-en.png) · [移除确认](screenshots/gui-m2/16-worktree-remove-confirm-en.png) · [原有执行详情入口](screenshots/gui-m2/14-task-execution-compatibility-en.png) |
| 尺寸、语言和服务状态 | [窄窗口](screenshots/gui-m2/09-project-narrow-en.png) · [Workspace 中文](screenshots/gui-m2/11-workspace-zh-CN.png) · [Project 中文](screenshots/gui-m2/12-project-overview-zh-CN.png) · [服务离线](screenshots/gui-m2/13-project-offline-zh-CN.png) · [150% DPI](screenshots/gui-m2/17-project-150-percent-en.png) |

## M3 执行与审查实施

实施基线为 `04d4aa9`。选择 Project → 任务 → 执行历史可按状态查看所选任务的批次。历史通过批次号游标分页，支持前后翻页。批次中的 DAG 以原生分层依赖表展示，边来自后端 `parent_id/child_id`，打开节点和选择重跑节点使用节点 UUID。每次确认重跑前由 daemon 根据选定节点及输入生成预览。新执行和原始执行分别保留。

执行详情显示批次、基准、工作树及真实节点状态。节点提供 Run、工件、冻结候选和审查证据。Run 显示会话、Turn、Transcript、工具摘要和待处理请求，沿用暂停、继续、中断、取消和审批操作。执行内容与操作区分别滚动，窄窗口经“操作”切换。Diff 文件与 patch 均通过冻结快照查询，原生视图支持统一和并排布局、文件评论、旧行与新行锚定的行评论。Review 与 Gate 显示同一候选并调用原审批接口，批准仍由 daemon 核对候选身份和 revision。现有只读 Reviewer 和写租约由原有 Runner 和 daemon 管理。

业务页面读取使用异步 RPC 和导航代次。旧响应不能替换当前 Project 内容。写操作可跨页面完成，响应不明确时保留同一幂等请求，显式读取原操作目标后方可重发原请求。导航检查点记录 UUID、历史过滤与游标、Transcript 序号和 Diff 位置。首次启动进入 Workspace，切换 Project 时查询 daemon 恢复已保存的执行页。当前窗口内返回时还保留内容和操作区的滚动位置。

[RPC 增量](agent-orchestration-api.md#project-gui-m3-执行历史)包括 `execution.list` 和 Execution、Run 的向后兼容字段扩展。服务、Scheduler、Runner、SQLite schema 10 沿用现有实现。Agent 与 Workflow 定义、测试配方、周期任务和全局服务设置继续使用兼容页，留待 M4 迁移。完整终端、DAG、Transcript、Diff 同负载验收留到 M5。

### M3 验收与复现（2026-12-09）

| 范围 | 实际验证 |
| --- | --- |
| Execution 历史 | 测试仓库的同一任务生成 55 个真实批次。CLI 以 11 条分页按降序遍历，过滤无匹配状态和错误状态。Release 点击第二页，重开窗口后按原过滤和游标恢复，进入页首具体批次。另一个项目及任务的批次范围独立。 |
| DAG、Run、重跑 | Fake Provider 和真实 daemon 生成五角色节点、依赖、Run 与 Transcript。通过节点进入 Run，关闭并重开 GUI 后恢复 Run，人工 Gate 继续待处理。界面提出修改后重新勾选 Implementer、填写输入、生成新预览并确认。服务端持久化新的 Execution、相应下游节点和快照，保留旧批次。 |
| Diff、审查及人工门 | 从候选 Review 打开其冻结 Diff。另用有实际编辑的临时 Worktree 验证 Unified、Side-by-side、文件评论和新旧侧行评论写入。在 150% DPI 的窄布局打开操作区并批准新 Gate。P3 回归验证候选变化导致旧批准失效，P4 回归验证事务回滚、候选证据篡改拒绝和已完成节点恢复。 |
| 模式、IPC、既有业务 | M1/M2 Release 回归覆盖同一终端身份、持续输出、项目注册、草稿和 Worktree 保护。P1/P2 目录及持久开关、UI、Runtime Control 和 Window State 通过。 |
| 真 Codex | 0.174.0 App Server 与本机 SSE，在普通用户委托单元和私有网络中验证正式 Launcher。Reviewer 只读访问冻结代码，结构化 Finding、工具与模型网络分离、退出证明和租约释放通过。关闭并重开 Release GUI 后，从持久 Run 恢复待处理的真实 Codex 请求，点击拒绝并核对 provider 回执。运行回归也覆盖受限批准、结构化输入、继续、中断、取消、资源作用域清理及异常恢复。 |
| Cargo | `fmt --check`、workspace Clippy、Workspace Test 和两个 Release 构建通过。全量测试 513 通过、0 失败，原有 4 项默认忽略保持。 |
| 后续 | M3 的物理 GPU 数据用于终端持续输出、Project 模式切换和冻结 patch 视图专项。多负载同可见、同负载的 20% 配对验收留到 M5。GUI 内完整 Workflow 定义及全局资源编辑留到 M4。 |

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd
cargo build --release -p wmcterm-daemon --features runtime-fixture --example wmctermd-runtime-fixture
xvfb-run -a -s '-screen 0 1680x1050x24 -noreset' python3 -B scripts/project-execution-ui-smoke.py \
  --cli target/release/wmcterm --fixture target/release/examples/wmctermd-runtime-fixture \
  --shots /tmp/wmcterm-m3-shots
python3 -B scripts/project-execution-ui-smoke.py --cli target/release/wmcterm \
  --fixture target/release/examples/wmctermd-runtime-fixture \
  --shots /tmp/wmcterm-m3-gpu-shots --report /tmp/wmcterm-m3-gpu.json
```

Reviewer 复验沿用 [正式 Launcher 验证](agent-orchestration-tasks.md)的临时用户单元、CPU/Memory/PIDs 委托、私有网络和普通用户身份。将校验过的 0.2.0 发布包内 `wmcterm-bwrap` 放在测试 daemon 同目录，构建该 daemon 时通过 `WMCTERM_BWRAP_SHA256` 绑定其摘要。对 `scripts/orchestration-runtime-smoke.py` 传入绝对路径 `--daemon`、`--cli`、`--codex` 和当前 `--unit`，仅 Reviewer 使用 `--review-only`。原生审批恢复回归使用 `--m3-approval-screenshot /tmp/wmcterm-m3-approval.png`，覆盖本机 SSE 和 GUI 重开。正向限权审批、结构化输入、继续与中断的专项证据来自 CLI/RPC，M3 窗口加载和请求恢复另有实测。

### M3 Release 截图

| 页面 | 证据 |
| --- | --- |
| 执行批次 | [历史首页](screenshots/gui-m3/01-execution-history.png) · [第二页](screenshots/gui-m3/13-execution-history-page-two.png) · [切换项目](screenshots/gui-m3/14-other-project-scope.png) |
| 工作流和运行 | [DAG](screenshots/gui-m3/02-workflow-dag.png) · [节点](screenshots/gui-m3/03-workflow-node.png) · [Run、Turn 与 Transcript](screenshots/gui-m3/04-run-transcript.png) · [重开后的 Run](screenshots/gui-m3/05-restored-run.png) · [真实 Codex 待审批](screenshots/gui-m3/16-codex-pending-approval.png) |
| 候选与审查 | [人工 Gate](screenshots/gui-m3/06-human-gate.png) · [Review](screenshots/gui-m3/07-review.png) · [候选测试工件](screenshots/gui-m3/15-candidate-test-artifact.png) · [快照文件](screenshots/gui-m3/08-frozen-diff.png) · [Unified](screenshots/gui-m3/09-unified-patch.png) · [Side-by-side](screenshots/gui-m3/10-side-by-side-patch.png) |
| 重跑与 DPI | [选择性重跑预览](screenshots/gui-m3/11-selective-retry-preview.png) · [150% DPI 的 Gate](screenshots/gui-m3/12-gate-150-percent.png) |

### M3 物理 GPU 专项

[逐帧数据与三轮结果](benchmarks/gui-m3-execution.json)来自 Intel UHD 730、Vulkan 和独立 Mutter/Xwayland 后台虚拟屏幕。各轮保持 1200×740 窗口和 180 行/秒，依次测试暖机终端、持续输出期间切换模式、冻结 patch 统一与并排布局切换。各轮验证全部 5,400 行序号连续。记录的 `frame_work` 包含 CPU 场景构建与渲染回调。GPU 引擎占用率单列，GPU 执行时间和实际呈现延迟仍待专项采集。

| 最终 Release 场景 | 帧数 | p95 | p99 | 最大值 | 峰值 RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 暖机持续终端 | 207 | 1.501 ms | 1.734 ms | 2.077 ms | 108.9 MiB |
| 输出期间切换 Workspace / Project | 278 | 1.552 ms | 3.784 ms | 4.309 ms | 111.2 MiB |
| 冻结 patch 切换布局 | 32 | 1.498 ms | 1.616 ms | 1.616 ms | 106.8 MiB |

三轮暖机终端 p95 为 1.432–1.501 ms，低于 `7148912` 的 7.421 ms 固定对照。模式切换 p95 为 1.552–1.732 ms，其中一轮相对其暖机终端增加 20.95%。该场景包含终端隐藏时段，数据保留为专项诊断。同可见负载的正式 20% 配对验收留到 M5。本轮终端输入使用 IPC 发送到 PTY，以轮询检测回执文件。80 ms 轮询间隔限制了输入尾延迟的测量精度。150% DPI 覆盖 X11 固定缩放，跨物理显示器热切换仍待复验。

## M4 定义与运维迁移

基线 `2daa298`。Project 内的 Workflow、Agent、Test Recipe 和 Schedule 均采用项目作用域。Runtime Control 与 Codex 接入设置使用全局路由。

| 旧入口及后端 | 迁移计划 | 原入口处理 |
| --- | --- | --- |
| 任务中的 Agent/Reviewer 选择；`agent_definition.list/get/publish` | 项目下增加目录、修订编辑和校验，补齐引用保护与归档 | 任务和审查的选版入口保留 |
| 任务中的 Workflow 选版；`workflow.templates/validate/publish/list/get/revoke` | 独立 Workflow 目录、TOML 编辑、模板及编译预览。增加安全归档整组定义 | 选版保留；历史撤销 RPC 保留，管理 UI 使用归档 |
| 旧 Test Recipe 列表；`test_recipe.list/get/publish` | 独立配方管理，补校验和受引用保护的删除 | 候选证据及工件链接保留 |
| `schedule.list/get/create/update/pause/resume/disable` | 项目计划目录、输入编辑、UTC 时间和执行记录，补保护式删除 | CLI 与发生记录保留 |
| 旧 Codex Setup、Scheduler、Service；用户级 systemd | 全局 Runtime 页显示 daemon、Runner、Scheduler 和派发状态，复用安全的 Codex 专用账户和服务控制 | 原命令动作作为导航别名。无法安全接管的用户服务继续使用运维入口 |
| 终端动作及 M3 运行详情 | Workspace、命令面板、执行和审查继续正常使用 | 保留有效快捷命令与未等价迁移的操作。M5 再执行全面兼容清理 |

现有后端的项目作用域确定资源身份和访问范围。Agent 默认值由定义解析器和 Provider 决定；项目当前没有覆盖模型、权限及资源预算的独立策略字段。Workflow 仍可设置运行约束。测试配方只接受后端 schema 支持的 argv、受控 cwd、必需项、超时、资源预算与文件工件；环境变量由 Runner 白名单建立。

### M4 实施说明

Project 的 Workflows 页承载四个目录。目录按项目读取及分页，详情使用定义或修订 ID。编辑 Agent 和 Test Recipe 使用有界 JSON，Workflow 使用 TOML，Schedule 使用具体 Workflow revision、间隔、UTC 首次时间和输入。预检绑定当前内容，文档改动后重新校验。保存和归档使用 revision 或 SHA-256 和幂等键。旧响应无法更换当前项目的管理详情。GUI 恢复保存的目录、页游标、详情或 Runtime 路由，并重新向 daemon 读数据。草稿内容和凭据排除在导航检查点之外。

Workflow 预览使用 daemon 编译的 DAG，沿用 M3 的分层计算，按 DSL 节点标识打开定义详情。预览显示输入、输出、引用的 Agent 和 Recipe、依赖及 Gate。实际 Execution 视图继续以冻结批次和后端节点 UUID 为依据。新增修订供新批次使用。归档 Workflow 避免影响仍被计划或未终结批次使用的定义。

全局 Runtime Control 显示 daemon、活动和待协调 Runner、工作树租约、Scheduler 及生产派发原因。Provider 目录返回模型默认策略、协议能力和 Agent 资源范围，实际模型与预算仍在 Agent 或 Workflow 修订内设置。连接校验执行固定版本的原生 Codex 能力检查和 loopback 端口字段校验。用户级连接偏好保存路径和端口，不带账户信息。保存连接偏好、保存派发 opt-in、启动服务分开；启用配置和启动继续要求输入确认词。已有 systemd override 的接管检查继续生效。

[RPC 变更](agent-orchestration-api.md#project-gui-m4-定义与运行管理)。旧 Codex Setup、Test Recipe 业务 Row 和兼容 Scheduler 写入口已由原生页接管。保留旧命令标识作为导航入口、任务及审查的修订选择器，以及尚未等价迁移的兼容投影。Schema 保持 10。

### M5 待验收

- 复核 M3 单轮模式切换 CPU 帧工作 p95 增幅 20.95%，统一 M2、M3 的负载和统计口径。
- 运行完整同负载混合性能验收，沿用已批准的 20% 配对门槛和固定历史 P2 基线。
- 验证跨物理显示器 DPI 热切换、长时间运行、连续模式切换和资源泄漏。
- 完成剩余旧兼容入口清理并执行全量回归。

### M4 验收记录（2026-12-09）

| 范围 | 实测结果 |
| --- | --- |
| Agent、Workflow 与冻结修订 | Release 原生界面创建、校验、预览、编辑、发布及 150% DPI 确认移除。RPC 测试验证跨项目拒绝、引用保护、非法图与字段、过期 revision。实际前后两个 Execution 在人工门保留各自 Agent 与 Workflow 修订，新发布不会更改旧批次。 |
| Test Recipe 与候选 | Release 发布、更新及移除未引用配方。正式 Launcher、真实 Codex 0.174.0 与本机 SSE 完成串并行工作流，验证受隔离配方、必需和可选的测试结果、超时、二进制工件、候选绑定及篡改拒绝。 |
| Schedule | 原生输入校验、编辑、启用、禁用及删除无历史定义。150% DPI 下重开 GUI，并启动新的 fixture daemon 进程后恢复同一 Schedule。Fake Provider 验证 UTC 补跑去重、运行重叠防护、项目和全局暂停、调度事务失败滚回及再次恢复。生产派发门始终关闭。 |
| Runtime Control | 原生页面恢复、Scheduler 暂停和恢复、固定原生 Codex 版本及端口字段校验、独立保存并重开恢复连接设置。后台服务真实验收使用临时用户单元和本机 SSE。本轮未操作当前安装的用户服务、账户登录或正式派发开关。 |
| M1–M3 回归 | Release UI 测试覆盖同一 Surface 和 Shell PID、终端持续输出、命令面板、项目查找及离线切换。M3 专项重跑包含 55 个 Execution 的分页和恢复、固定候选评论、人工 Gate、选择性重跑及 150% DPI。P1/P2 目录、UI、Runtime Control、Window State 通过。 |
| Rust 工具链 | Cargo fmt、Clippy、Workspace Test、两个 Release 构建通过。最终 517 通过、0 失败、原有 4 项默认忽略。早期并发验收期间一个现有 PTY 用例超时，完整复验通过。 |
| M3 测试计数 | M3 新增了独立 Python/Release 专项，未添加 Cargo 测试函数，因此从 M2 的 513 项保持不变。本次为稳定节点 ID 的分层与顺序补一项 Rust 回归，并增加定义输入、预检失效和 UTC 三项 Rust 测试。 |

复现命令：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=1
cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd
cargo build --release -p wmcterm-daemon --features runtime-fixture --example wmctermd-runtime-fixture
xvfb-run -a -s '-screen 0 1680x1050x24 -noreset' python3 -B scripts/project-management-m4-smoke.py \
  --cli target/release/wmcterm --fixture target/release/examples/wmctermd-runtime-fixture \
  --codex "$CODEX_NATIVE" --shots /tmp/wmcterm-m4-shots
python3 -B scripts/project-management-m4-smoke.py \
  --cli target/release/wmcterm --fixture target/release/examples/wmctermd-runtime-fixture \
  --codex "$CODEX_NATIVE" --shots /tmp/wmcterm-m4-gpu-shots --report /tmp/wmcterm-m4-gpu.json
```

`CODEX_NATIVE` 指系统中通过 `wmctermd codex-account capabilities` 的 0.174.0 原生二进制。实际部署使用通过项目运行时检查的普通用户服务。真 Codex 专项沿用 M3 的隔离委托单元，运行 `scripts/orchestration-workflow-smoke.py --daemon DAEMON --cli GUI --codex CODEX_NATIVE --unit UNIT`，模型流量指向本机 SSE。Fake 调度专项改为传入 `--fixture`。

### M4 Release 截图

| 界面 | 截图 |
| --- | --- |
| Agent | [校验和有效配置](screenshots/gui-m4/01-agent-effective-preview.png) · [新修订](screenshots/gui-m4/02-agent-edit.png) |
| Workflow | [编译 DAG](screenshots/gui-m4/03-workflow-compiled-dag.png) · [修改后的 DAG](screenshots/gui-m4/04-workflow-edit.png) · [150% DPI 移除确认](screenshots/gui-m4/13-workflow-remove-confirmation.png) |
| Test Recipe | [配方校验](screenshots/gui-m4/05-test-recipe-preview.png) · [更新](screenshots/gui-m4/06-test-recipe-edit.png) |
| Schedule | [UTC 计划预览](screenshots/gui-m4/07-schedule-preview.png) · [周期编辑](screenshots/gui-m4/08-schedule-edit.png) · [150% DPI 恢复](screenshots/gui-m4/09-schedule-restored-at-150-percent.png) |
| 运维 | [Runtime Control 150% DPI](screenshots/gui-m4/10-runtime-control-150-percent.png) · [Codex 连接校验](screenshots/gui-m4/11-codex-connection.png) · [重开 Runtime Control](screenshots/gui-m4/12-runtime-control-restored.png) |

### M4 物理 GPU 专项

[逐帧数据](benchmarks/gui-m4-management.json)保留两次 Intel UHD 730 Vulkan 后台虚拟屏幕采样，包括早期并行验收期间的较高帧时和 Release 非模态场景样本。确认层重叠修复通过后续 150% DPI 图形复验。每轮用 180 行/秒输出保留全部 5,400 行，检查了返回 Workspace 后的输入回执。 `frame_work` 统计 CPU 场景构建和渲染回调，GPU 引擎使用率单列。此统计不含实际 GPU 执行与屏幕呈现耗时。

| 最终 Release 场景 | 帧数 | p50 | p95 | p99 | 峰值 RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 暖机持续终端 | 208 | 0.904 ms | 1.416 ms | 1.865 ms | 108.9 MiB |
| 输出时切换 Workspace / Project | 278 | 0.750 ms | 2.320 ms | 3.919 ms | 111.0 MiB |
| 切换 Workflow / Agent 目录 | 30 | 0.720 ms | 1.138 ms | 1.403 ms | 117.1 MiB |
| 刷新 Runtime Control | 30 | 1.157 ms | 1.421 ms | 1.477 ms | 116.8 MiB |

暖机终端 p95 低于固定 P2 7.421 ms。最终模式切换场景包含终端隐藏和页面更新，p95 相比单终端上升约 64%，早期并行轮的模式切换 p95 为 6.365 ms。两组数据均作为场景诊断保留，同可见负载的 M5 正式比较仍待验收。

## 13. M5 实施与验收

M1/M2 `04d4aa9`、M3 `2daa298` 和 M4 `b5d775d` 为本轮基线，M5 候选产品源码为 `1ce0175e568f`。Workspace 与 Project 的标题栏、侧栏和终端对象模型沿用 M1–M4。Git、Provider、Scheduler、Runner、安全准入及 SQLite schema 10 沿用正式 0.2.0 的契约。候选产品的后台派发默认关闭。

### 实施与入口迁移

| 阶段或功能 | M5 入口 | 实施与回归证据 |
| --- | --- | --- |
| M1 主窗口与 Workspace | 标题栏 Workspace / Projects、全局命令面板和通知 | Release 原生界面验证模式切换、同一 Surface 和 Shell PID、隐藏期间读取真实 VT 区域、固定四档 DPI、标题栏拖动及双击、独立命令面板和服务离线时的终端输入。跨屏 DPI 热切换另列。 |
| M2 项目注册、设置、工作树和任务 | Project 侧栏与 Overview、Settings、Worktrees、Tasks 页签 | 删除旧项目目录和任务列表的命令面板数据状态、查询及投影。`project.navigate` 直接跳到项目概览；从概览可打开普通 checkout。创建和编辑草稿进入原生表单。依赖执行状态的暂停和取消继续在执行详情使用。P1 和 Release 界面验证重复注册、分页、草稿和脏 Worktree 保护。 |
| M3 Execution、DAG、Run、Session、Turn、Transcript、工具、工件和人工审批 | Tasks → Execution history → 批次 / 节点 / Run | 删除 `Page::Compatibility`。保留原有按实体 ID 生成的动作、确认和权限检查，使用执行内容区显示。Release 验证 55 条历史分页、稳定节点路由、候选和测试产物、换项目隔离、重新打开后恢复 Run、Gate 与真实 Codex 待审批。 |
| M3 Diff、Review、行和文件评论、人工 Gate、冲突续作、选择性重跑 | 执行详情的 Change / Review 及节点详情 | 保留独立只读 Reviewer、不可变快照、候选校验、操作意图及 revision 保护。批准、拒绝、要求修改、冲突及重跑仍走 daemon。Release 与 P3/P4 fixture 验证 Diff、评论、人工门、重跑、外部改动使旧候选失效以及冲突续作。 |
| M4 定义管理与周期调度 | Workflows 下的 Agent、Workflow、Test Recipes、Schedules | 项目作用域沿用 daemon。定义列表和表单保留。任务和 Reviewer 的修订选择器进入原生执行内容区。Release 验证校验、引用保护、历史冻结、恢复与调度防重。 |
| M4 运维与 Codex | 独立 Runtime Control 和 Codex Connection | 保留全局运维导航。测试针对临时服务检查生产状态、Scheduler 暂停和恢复、离线状态、配置保存和 GUI 重开。 |
| M5 回归与候选构建 | 全部正式页签、原生命令、局部对话框 | 清理项目业务与命令面板显示状态的耦合。保留执行投影中的共用业务动作及短表单。保留本地候选、实机采样、截图及下列验收记录。 |

M5 没有新增或改名 RPC，也没有新增数据库迁移。最小后端契约仍为 [M3 执行历史](agent-orchestration-api.md#project-gui-m3-执行历史)和 [M4 定义与运行管理](agent-orchestration-api.md#project-gui-m4-定义与运行管理)。`project.navigate` 的动作标识保留；行为为跳转到项目概览。Execution 明细、选项与提交继续复用 `orchestration_browser` 的 RPC 构建。已提交写操作持续追踪原目标、参数、revision 和幂等键。读取以 generation 过滤，实测在代理中延迟 A 项目的真实 `project.get` 回执，B 项目的回执先到达，A 回执到达后界面仍显示 B。另扣留已提交 `task.create` 的真实回执，重复点击并切换模式只向 daemon 提交一次。用另一客户端更新同一草稿后，旧 revision 提交被拒绝，GUI 保留未提交标题和冲突原因。Run 自动跟随的真实 `run.transcript` 读请求在 Workspace 隐藏期间停发，返回 Project 后恢复。

### 工程回归与证据

| 命令或专项 | 实际结果 |
| --- | --- |
| `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` | 通过。有既存 Cargo 清单未使用依赖提示。 |
| `cargo test --workspace` | 宿主上 517 通过、0 失败、4 个默认忽略。默认执行沙箱内的初次运行在两个 Claude Unix Socket 用例失败，宿主重跑通过。 |
| `cargo build --release -p wmcterm -p wmcterm-daemon --bin wmcterm --bin wmctermd` | 两个 Release 二进制通过，隔离工作树的正式打包流程再次构建通过。 |
| UI、Runtime Control、Window State、SSH | 三个 smoke、输入和鼠标捕获专项、X11 Compose 中文提交、选区复制及 bracketed paste、临时 SSH 服务通过。另以 Release 分别运行 `project-ui-smoke.py --reply-reordering`、`project-execution-ui-smoke.py --verify-hidden-poll`、`project-management-m4-smoke.py`。[工程回归日志摘录](benchmarks/gui-m5-regression.txt)。 |
| P1–P4 | P1 GUI 与资源目录、P2 正式 Runner／待审批恢复／异常清理、P3 Diff／Review、P4 Fake 与真实 Codex 0.174.0＋本机 SSE 工作流和故障恢复通过。 |
| 四个默认忽略用例 | `actual_codex_stdio_loopback` 和 `actual_codex_inline_review` 在只有回环网络的用户级单元通过。`fixture_process_tree_is_reaped` 和 `fixture_resource_limits_are_enforced` 在 CPU、Memory、PIDs 委派用户单元通过。保留默认忽略配置。 |
| Hook、Skill、CLI 与 IPC | 隔离安装器、Codex 和 Claude Code 生成 Hook 合约、真实 Codex TUI `/side`、本机 Codex 审批、Claude 模拟服务上的权限和结构化输入通过。修正了 TUI 测试在快速逐字输入后立即发送回车的时序。用户安装位置未变。 |
| P5 本地打包 | tar.gz 的隔离安装、升级、匹配版本回滚、备份恢复和卸载保留数据通过。DEB 通过摘要、控制元数据、文件权限、提取及从解包目录运行的 Release GUI/daemon 回归。本轮未执行系统级 DEB 覆盖安装。 |

### 物理 GPU 配对

使用 Intel UHD Graphics 730、Mesa 23.2.1、Vulkan、Mutter/Xwayland 隔离后台显示 1680×1050@60。同一 Release GUI，测试时记录实际二进制 SHA-256，源码对应 `1ce0175e568f`。主窗口 900×620，配套窗口 760×620，100% 缩放、默认字体及主题。每秒 180 行，每行 148 字节，暖机 5 秒，按现有口径每个窗口采样约 5 秒。终端在两个混合采样中一直可见。独立配套窗口驱动 Project / Workspace、DAG 暂停/恢复、双路实际 Codex SSE、滚动冻结大 Diff、Review、Runtime 和定义目录。每路最终持久化 1,500 条 Transcript，Diff 41 个文件，其中 40 个文件各 3,200 行。Review 写操作发生在第一轮，第二轮保留 Review 窗口和正常查询。窗口帧数和各自实际重绘量均记录在原始文件中。

| 轮次 | 暖机终端 p95 / p99 | 混合 p95 / p99 | 附加开销 | 原有 20% 与 P2 对照 |
| --- | --- | --- | --- | --- |
| 1 | 3.151 / 3.549 ms，208 帧 | 2.378 / 2.769 ms，207 帧 | −24.532% | 主窗口通过 |
| 2 | 3.245 / 3.468 ms，209 帧 | 2.697 / 4.207 ms，211 帧 | −16.888% | 主窗口通过 |

`frame_work` 为 CPU 场景构建与渲染回调耗时。GPU 利用率来自驱动 fdinfo，完整 GPU 执行及实际屏幕呈现未纳入 `frame_work`。各轮发出 900 行 PTY 输出，核对可见终端的 CLI→本地文件回执，混合六次回执 7.9–13.6 ms，原始数据区分 CLI/RPC 和文件观测阶段。冷窗口最大值分别为终端 20.087 ms、Diff 24.283 ms、Review 27.172 ms；Diff 与 Review 冷窗口各 5 帧。混合进程组峰值 RSS 851.6 MiB，原始文件同时保留 CPU、GPU、各配套窗口样本数及输出计数。

M2 的 2.925/2.809 ms、M3 的 +20.95%、M4 的 1.416/2.320/1.138/1.421 ms 均继续保留。M2–M4 的模式切换包含终端隐藏时段，M4 定义目录及 Runtime 是单窗口专项。它们仍用于诊断，不参与 M5 两轮数值计算。固定 P2 `7148912` 的 7.421 ms 对照继续适用，P3 原 2.496 ms 门槛历次失败记录保持原样。[M2 原始数据](benchmarks/gui-m2-mode-switch.json) · [M3 原始数据](benchmarks/gui-m3-execution.json) · [M4 原始数据](benchmarks/gui-m4-management.json) · [M5 原始帧及配对数据](benchmarks/gui-m5-paired.json) · [M5 定义和 Runtime 诊断](benchmarks/gui-m5-management-diagnostic.json)。

### 长期稳定性专项

Release GUI 与独立 Release daemon 完成 60 分钟有界混合运行，采集 120 组资源样本。8 个窗口持续接收终端和编排状态，驱动 240 次模式切换和 120 次缩放。每轮循环驱动 Diff 滚动、Review 激活、Runtime 刷新和定义目录切换。在第 4 个周期重启隔离 daemon，确认实例 ID 变更后仍能读取原 Execution。额外启动 10 个双节点工作流，20 个 Codex Runner 中 18 个完成。末批两条 Run 在启动阶段进入 `uncertain`，原因码为 `runner_start_unverified`。20 条均有空作用域证据，两条异常 Run 的写租约继续保留至隔离环境清理。

| 观测项 | 结果 |
| --- | --- |
| PTY 输出 | 每秒 180 行。含前后测量缓冲期在内，逐行校验 668,700 行序列完整。Project 隐藏时的实际 VT 输出已通过单独交互回归。 |
| Transcript | 初始两路各 1,500 条，9 个成功进入执行的额外工作流共 27,000 条输出事件持久化；两条启动失败的 Run 均为 0 条输出。独立真实 RPC 计数验证隐藏 Run 时自动跟随停发，显示后恢复。 |
| GUI 累计 RSS | 首次 865.2 MiB，峰值 1005.9 MiB，末 10 样本中位 983.8 MiB，末次 983.8 MiB。 |
| GUI 线程及 FD | 线程首次／末次／峰值 113／113／116，FD 首次／末次／峰值 200／200／205，以 8 个进程合计。 |
| daemon RSS、线程及 FD | RSS 范围 10.1–15.0 MiB。线程峰值 12、末次 4，FD 峰值 14、末次 8。 |
| 进程组采样占用 | 8 个 GUI 合计约 23.1% 单核 CPU 与 2.6% DRM engine。daemon 约 7.1% 单核 CPU，按重启前后两个 PID 分段统计。 |
| 收尾 | 测试专用 unit 退出，临时 daemon 及 GUI 生命周期结束，隔离数据和 Socket 随测试目录回收。 |

最初执行的 Codex 版本为 0.174.0，宿主安装路径在长测中更新为 0.175.0。在全新临时项目中使用已更新路径复验时，Runner 启动故障再次出现。两个长测失败的持久记录各含退出码 1、157 字节 stderr 长度、空作用域及租约保留证据。原始 stderr 文本未落库，失败保留在验收结果中。将 SHA-256 为 `3ad531ae35b6619a9a6545d8d337aefb6efe9a63c7595da813a2c1e837944c1f` 的 Codex 0.174.0 副本只读映射到独立测试单元后，并行 Runner、固定 OID 汇合、Reviewer 和故障恢复的本机 SSE 复验通过。系统安装路径保持现状。[启动故障原始记录](benchmarks/gui-m5-soak-startup-failures.json)。

GUI RSS 在暖机期增长，末段样本趋稳，线程及 FD 随任务波动后回落。资源结论限定为本次有界负载。仪表记录驱动动作和实际观察到的输出，Run 隐藏轮询使用独立请求计数回归。[资源原始采样](benchmarks/gui-m5-soak.json) · [附加工作流输出计数](benchmarks/gui-m5-soak-transcript.json) · [资源汇总](benchmarks/gui-m5-soak-summary.json)。

### DPI、截图及候选安装

当前 Ubuntu 桌面只启用了 `HDMI-1`。内核同时探测到 HDMI 与 DP 连接。固定 X11 100%、125%、150%、200% 的标题栏点击和终端回执已实测，150% 另覆盖执行、Gate、定义和运维页面。通过 `project-ui-smoke.py --live-x11-dpi physical`，在独立 Mutter/Xwayland 和实际 Intel Vulkan Adapter 上改变运行中 X11 的 `Xft.dpi`，验证窗口宽度按 800→1200→800 变化，切回 Workspace 后 Surface ID 和终端输入保持。Xvfb 上也复验相同变化。独立 Xwayland 内使用临时 Openbox 验证拖动与双击最大化、还原。真实跨两个不同缩放比例的物理输出移动窗口仍待补验。双屏复验应检查热切换后的命中、IME、Diff、DAG、字符网格与捕获释放。

[最终截图索引](screenshots/gui-m5/README.md)含真实 Release 捕获的中英文主界面、布局、执行、审查、定义和运维画面。M2、M3、M4 原始截图继续保留。

候选沿用 0.2.0，文件名记录 `1ce0175e568f`。两个包在仓库下的 `target/dist/v0.2.0-local-m5/`，同目录提供 `SHA256SUMS` 和 `.files.txt`。包内 Bubblewrap 0.13.1 的 SHA-256 与已验收的正式 0.2.0 一致，保留密封执行及 Ghostty 安全回移。现有 Hook 与 Skill 可继续使用，SQLite schema 10、IPC 1.0 和备份格式兼容。试用覆盖需另行确认；建议在现有安装方式下先执行正式离线备份，使用 tar.gz 的环境在服务停稳后可从原包执行 `./manage.sh upgrade BACKUP_DIRECTORY` 切回原构建，Debian 环境在确认后可用原正式 DEB 执行覆盖回滚。需要数据回滚时使用匹配版本的离线备份，恢复后按既有流程处理 Scheduler 暂停及安全准入。[正式 Linux 发布兼容性](linux-v0.2.0-release-audit.md)。

| 文件 | SHA-256 |
| --- | --- |
| `wmcterm-0.2.0-1ce0175e568f-linux-x86_64.tar.gz` | `d15bfb586048eb491d08f367322175b29649409ed3408d5a5b559554ac8f9b76` |
| `wmcterm_0.2.0-1ce0175e568f_amd64.deb` | `821ba18aba8dbb4080fbb2022473b49129802d354e418e6f45418696ea396e3d` |

### 复验命令

性能二进制旁放置已校验的产品用 `wmcterm-bwrap`。在具备物理 GPU、Mutter/Xwayland 和用户级 CPU、Memory、PIDs 委派的 Ubuntu 22.04 上，用以下命令启动专用单元。`CODEX_INSTALLED_BIN` 指向 Launcher 认可的 `/usr` 下安装路径，`CODEX_0174_FIXTURE` 指向预先校验版本及摘要的独立文件。私有挂载命名空间将固定附件只读映射到测试单元的安装路径。模型通信使用脚本生成的临时仓库和本机 SSE。

```bash
unit=wmcterm-verify-m5-$(date +%s).service
systemd-run --user --slice=-.slice --wait --pipe --collect --unit="$unit" \
  -p 'Delegate=cpu memory pids' -p PrivateUsers=yes -p PrivateNetwork=yes \
  -p KillMode=control-group -p RuntimeMaxSec=3900s \
  -p "BindReadOnlyPaths=$CODEX_0174_FIXTURE:$CODEX_INSTALLED_BIN" \
  --setenv=WMCTERM_M5_GPU=1 --setenv=WMCTERM_M5_SOAK_SECONDS=3600 \
  --setenv=WMCTERM_M5_COMMIT="$(git rev-parse HEAD)" \
  python3 -Bu "$PWD/scripts/orchestration-runtime-smoke.py" \
  --cli "$WMCTERM_RELEASE_BIN" --daemon "$WMCTERMD_RELEASE_BIN" \
  --codex "$CODEX_INSTALLED_BIN" --unit "$unit" --gpu-report /tmp/wmcterm-m5-paired.json
```

### 结项状态

M1–M4 已获阶段验收。M5 代码收口、本地候选构建、工程回归、物理 GPU 配对、60 分钟 GUI 有界运行及单显示器实时 DPI 验证已完成。长测末批因宿主 Codex 安装版本漂移出现启动失败，完整无中断长测仍需在固定的 Codex 0.174.0 路径复验。当前物理桌面只有一个启用的显示输出，跨两个不同 DPI 物理显示器的热切换待验收或由用户确认例外。M1–M5 全部验收尚未签结。

### Linux 单用户试用签结与 Codex 0.175.0

按用户批准的范围签结 M1–M5 原生 GUI 重构。上节及原始数据继续保留首次 60 分钟测试的结果，包括两条 `uncertain` Run。取消第二轮 60 分钟专项，后续从日常试用观察长期稳定性。单显示器已通过实际 Intel Vulkan 实时缩放，跨两个不同 DPI 的物理显示器仍未验证，作为本机试用的非阻塞例外。

后台 Codex 的新验收基线为 0.175.0，保留 0.174.0。账户命令和 Launcher 探测原生可执行文件的实际版本，App Server `initialize` 的版本必须与探测相同。未经验证的版本和探测后版本漂移会被拒绝。0.175.0 生成的 Schema 更新了默认审批路由的说明，可能为符合条件的 OpenAI 会话选择 `auto_review`。wmcterm 已显式请求并核验 `approvalsReviewer: user`，继续检查命名权限、网络和工作区范围。`thread/resume` 和 `turn/start` 的相关环境选择描述也发生变化，本实现沿用既有单工作区配置。其余新增 API 如 thread sample 文本增量不用于 wmcterm 后台编排。[生成 Schema 差异](benchmarks/gui-m5-codex-0.175.0-schema.txt)。

正式 Release daemon 使用与生产共享的隔离启动路径，在临时委托单元中用真实 0.175.0 和本机 SSE 验证单 Agent 工具与改文件、受限审批和输入、中断与继续、Token 与 Transcript、双 Implementer、只读 Reviewer、候选绑定 Test Recipe、异常退出与不确定写租约。生产认证及 HTTPS 路由沿用历史验收，本轮验证使用隔离的合成认证和回环模型响应。Bubblewrap 0.13.1 的身份校验与密封执行保持生效。SQLite schema 10、生产后台派发默认关闭和每专用 ChatGPT 账户一个活动 App Server 的限制保持不变。

#### 实测与本机安装

构建 `96be04f489b2` 的两个 Release 二进制并校验 tar.gz、DEB。fmt、全功能 Clippy 和 Workspace 回归通过，Workspace 为 518 通过、0 失败、4 个默认忽略。两个真实 Codex 协议用例各在 0.174.0 和 0.175.0 运行，覆盖 stdio、独立进程恢复线程和只读 Reviewer。其余两项默认忽略用例沿用既有 cgroup 专项实测。GUI 与渲染源文件保持原版，沿用既有物理 GPU 配对证据。[实测记录](benchmarks/gui-m5-codex-0.175.0-regression.txt)。

2026-12-09 完成系统 Debian 同版覆盖安装。安装前验证原 DEB 与三个现用二进制逐字节相同，通过正式离线备份接口备份 Schema 10。安装后 `dpkg --audit` 与 `dpkg -V wmcterm` 均无差异，验证 `/usr/bin` 的实际二进制、桌面入口及服务定义。使用实际安装程序完成原生 Project、终端、乱序响应、重复提交与草稿冲突回归。正式安装的 daemon 在专用回环 SSE 单元通过 Runner 和只读 Reviewer。该单元的 `PrivateUsers` 会把系统 root 文件映射为未映射用户，测试将逐字节相同的 Bubblewrap 只读挂载为测试用户所有。普通宿主环境直接验证系统安装的密封运行时，生产诊断保持关闭。原用户 daemon 保持停止，用户数据与凭据保留。备份和回滚位置记录在本机私有目录。
