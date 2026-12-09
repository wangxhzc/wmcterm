# wmctermd IPC、业务 RPC 与 Codex 协议

本文件为拟建 wire contract。现有 GUI RPC 在原端点维持其当前帧、token/路由、作用域和方法语义。源代码 `wmcterm-ipc` 采用有界一问一答和平台特定 transport，`wmcterm-app/src/rpc.rs` 由 winit 分派。编排复用帧读取与 DTO 思路，服务端独立启动、认证和发现，并处理向客户端的事件流。

## 1. 帧、端点和兼容性

Unix 使用每用户私有 runtime 目录的 domain socket；Windows 目标为本机同用户 ACL 命名管道。客户端读取私有 discovery 或通过固定目录定位。服务在握手前验证 peer。Frame 为 UTF-8 JSON 对象加 LF，单帧 1 MiB，默认并发连接上限 16、每连接未完成调用 32，最大等待分别由握手、调用和订阅期限控制。帧过长时停止解码并断连。支持 JSON-RPC 2.0 对象子集，不接受 batch 或客户端通知。请求 ID 采用长度不超过 64 的 opaque string，仅在连接中关联；服务事件无 ID。服务层字段采用 snake_case。ISO 路径与 raw 平台路径分层，非 UTF-8 路径使用展示标签，危险操作按 UUID，注册先由可信 UI/CLI 发送经检查的 native path（UTF-8 字符串或 `{encoding,base64}`，编码枚举见数据库）。

首个方法 `service.hello` 传 `protocol:{major,minor}`、`client:{name,version,namespace}`，返回选定版本、`instance_id`、`stream_id`、`capabilities`、`limits` 与 `phase`。major 不兼容则保留只读诊断并提示升级，普通调用拒绝。minor 只能新增可忽略返回字段、可选参数、事件或能力。客户端通过 capabilities 发现方法及订阅，读模型遇到未知枚举显示未知，写参数使用严格 schema。namespace 供当前可信主体区分客户端默认范围，不能提升身份。instance_id 每次启动变，stream_id 随数据库创建/备份恢复变。业务请求成功响应和事件至少有一个明确的版本字段或对象 revision。

```json
{"jsonrpc":"2.0","id":"r42","method":"task.enqueue","params":{"task_id":"01970000-0000-4000-8000-000000000001","expected_revision":3,"idempotency_key":"enqueue-demo-0001","workflow_revision_id":"01970000-0000-4000-8000-000000000002","inputs":{"spec":"更新单元测试"},"not_before_ms":0}}
{"jsonrpc":"2.0","id":"r42","result":{"task_id":"01970000-0000-4000-8000-000000000001","execution_id":"01970000-0000-4000-8000-000000000003","revision":4,"state":"queued","event_seq":82}}
```

所有持久化变更要求 `idempotency_key`。对已有对象要求 `expected_revision`，表中列出的多个对象版本分别指定。键限定 16–128 字节可见 ASCII，按 `(principal,namespace,key)` 保存 canonical method+params SHA-256 与初始输出。校验使用原始调用的默认值规范化，排除 JSON-RPC id、幂等键；同键异义冲突。查询结果可被复读；网络超时按同键重试，不推断操作失败。TTL 与备份恢复见[数据库](agent-orchestration-database.md)。已经超出当前流的写重试必须先以对象及意图对账。耗时 Git 变更返回 `operation_id,state=planned`，后续调用 `operation.get` 或监听终态事件。管理员生命周期 RPC 的 stop 使用当前 instance_id 及内存去重；重启后不重发 stop。

## 2. 方法和对象

列表公共参数 `limit=50`（1–200）及 opaque `page_token`。稳定按方法定义的 sort key 与 ID 分页，token 绑定过滤条件与 stream，结果含 `items,next_page_token`。任务列表为 `updated_ms,id` 的实时视图，客户端按 ID/revision 合并变动。快照与稳定历史分页适用于一致性检查。

| 方法 | 主要输入（另加公共键/版本） | 结果 |
| --- | --- | --- |
| `service.hello/status/stop` | hello 握手字段；stop `instance_id,mode=drain\|cancel,request_nonce` | 能力与限制，phase/queue depth/isolation，或停止受理结果 |
| `operation.get` | `operation_id` | 状态、诊断、对象引用与可核实结果 |
| `project.register/list/get/update/archive` | 注册 native path、name、base_ref；读/写 project_id；更新 allowlisted patch | Project DTO（repo/path label/base/state/revision） |
| `worktree.create/list/get/remove` | project_id 和 base_ref 或显式 base_oid；get/remove worktree_id | Worktree DTO 或创建/删除意图；外部目录仅展示，不走管理删除 |
| `worktree.claim_shell/release_shell` | worktree_id、明确 GUI 请求；release 绑定 claim_id，内部受管 shell 生命周期校验 | 写认领/会话引用；公开接口不能用 PID 声明已退出 |
| `agent_definition.validate/publish/list/get/revoke` | project_id、TOML；发布引用对应逻辑 key 与当前目录 revision（首次可发 create-only）；读取精确 revision_id | 结构化诊断、版本及精简有效定义；不返回 credential 值 |
| `workflow.validate/publish/list/get/revoke` | project_id、TOML 或内置模板键；读精确 revision_id | 诊断、版本、图/节点/能力摘要 |
| `task.create/update/get/list` | project_id、title、spec、priority、依赖；update 限 draft 或任务显示字段 | Task 定义、state、desired_state、revision、当前 execution |
| `task.enqueue/cancel/retry` | enqueue 或 retry 传精确 workflow revision、inputs、基准、not-before；retry 附 parent_execution_id、可选 selected_node_keys；cancel 传当前 execution_id | 同一任务新的冻结批次或取消意图。retry 校验上一批次终态与隔离 |
| `execution.get/list`、`node.get` | task_id / execution_id / node_id | 冻结定义、节点状态、引用 run 和产物，分页 |
| `run.get/list/continue/finish/interrupt` | run_id、明确 session_id；continue 带运行 revision、输入；finish 要求无活动 Turn 且符合结束策略；interrupt 带 active_turn_id 或明确 scope=run | 当前 run、turn 引用或受理意图。interrupt 停止本次尝试，task.cancel 取消批次 |
| `session.get`、`turn.get/list` | platform session_id/turn_id | 结构化 transcript 条目和时间统计，原始请求帧不上送 |
| `request.list/reply/cancel` | request_id、request revision；reply 带选项 key 或结构化答案，不接受 provider wire ID | `decided/etc.`、最终确认异步；答复载荷不回显 |
| `artifact.get/page` | artifact_id、页大小和 token | 哈希、media_type、大小和限定内容；绝对存储路径不返回 |
| `diff.snapshot/get/page` | worktree_id 或 snapshot_id、明确比较模式、file ID 与页 token | 快照意图、版本及结构化 hunk/截断信息 |
| `review.start/get/list/decide/decision` | start 携带 Execution revision、Snapshot 和 Agent Revision；decide 携带 Review、Snapshot、Execution 及两个 revision | 独立 Reviewer、结果和持久异步决定 |
| `gate.get/resolve` | P4 规划接口，带 gate node_id、revision 和 decision | 工作流人工 gate 与事件 |
| `schedule.create/update/list/disable` | project_id、workflow revision、UTC interval、first_due_ms、inputs、revision | P4 调度定义与状态 |
| `state.snapshot/events.list/events.subscribe` | 项目/对象范围，快照分页参数或 stream_id+after_seq | 见下节；面向 GUI 读投影 |
| `diagnostics.summary/run` | 可选 project_id/run_id、预定义 probe key | 结构化诊断、步骤、耗时与建议动作 ID；没有通用执行命令接口 |

命令回复 DTO 共有 `revision` 与 `state` 时表示对象提交后的值，`event_seq` 为事务中最后一个公开事件。Run 对外 `revision` 为运行控制版本，应随可变 Session/Turn 归属与状态变更递增，数据库保存在 runs。业务读 DTO 字段和时间单位沿用[领域模型](agent-orchestration-domain.md)与[数据库](agent-orchestration-database.md)，持久化内部路径和 provider 凭据不得投影。

### Scheduler 控制

P2 预留 `scheduler.status/pause/resume`，写操作传 `expected_revision` 与幂等键，返回 `paused,revision,event_seq`。项目级暂停和恢复使用 `project.update` 的 `state=paused/enabled`，P1 已保存此状态并阻止新的该项目 Worktree 创建。全局暂停与项目暂停彼此独立，控制值只影响新的调度或未发送的 turn。P1 不发布 scheduler 能力或后台 Run 接口。 `task.retry` 对存在未核查 uncertain 祖先的任务返回 `ambiguous_external_effect` 并带待处理的操作 ID。

### 错误

| code | name | 处理 |
| --- | --- | --- |
| -32700/-32600/-32601/-32602/-32603 | parse/invalid_request/method/params/internal | JSON-RPC 标准错误 |
| -32010 | incompatible_protocol | 提示客户端或服务升级，保留 hello 诊断 |
| -32011 | forbidden | peer、scope、策略或权限拒绝，无自动重试 |
| -32012 | not_found | 资源缺失或对该授权范围不可见 |
| -32013 | revision_conflict | 提供可见 current_revision，刷新后重新决定 |
| -32014 | idempotency_conflict | 同一键已用于其它参数，先对账已接受操作 |
| -32015 | invalid_state | 非法转换、正在取消、快照 stale、旧审批等，`reason_code` 细分 |
| -32016 | capability_unavailable | 提供缺失 capability、有效版本及安全阻断原因 |
| -32017 | busy | 资源有界背压，可附 retry_after_ms |
| -32018 | cursor_expired | stream mismatch 或低于事件 floor，必须重取快照 |
| -32019 | ambiguous_external_effect | 提供可见 operation_id 与待核验原因 |
| -32020 | dependency_or_policy_invalid | 返回受控的字段诊断，用于发布或入队 |
| -32021 | storage_unavailable | 暂停派发或只读，CLI 提示备份/磁盘诊断 |
| -32022 | phase_unavailable | 初始化、迁移、恢复或停止中，提供 phase |

`error.data` 为 `{name,retryable,reason_code?,current_revision?,operation_id?,retry_after_ms?,fields?}`。不返回凭据、绝对内部路径或未经脱敏的 provider 原文。

```json
{"jsonrpc":"2.0","id":"r43","error":{"code":-32013,"message":"Object revision changed","data":{"name":"revision_conflict","retryable":false,"current_revision":4}}}
```

## 3. 事件续读与订阅

P1/P2 基线采用快照加短轮询。快照一次读取受限范围并返回 `stream_id,high_watermark,event_floor_seq,objects`，对象超限时客户端先分页列举，再按 revision 合并自起始快照 watermark 的事件；同对象删除/归档通过事件处理。批量列表跨页期间不持 SQLite 读事务。初始加载完成后从 `after_seq` 续读。返回 `events,next_after_seq,has_more`，seq 是全库顺序，筛选后的空洞正常。过滤无命中时 next_after_seq 仍推进至此次扫描至的全局位置。每事件 `{seq,time_ms,kind,object_type,object_id,revision,project_id,payload}`，内容按订阅范围脱敏。客户端以 seq 幂等，未知类型可跳过并推进。

可选 `events.subscribe` 在独立连接使用同一游标，请求成功后送 JSON-RPC notification `event.batch`，params 与列表结构一致并多一个 stream_id。默认 200/批、每订阅有界待发送 2 批。无新数据时可发送 `event.heartbeat`；写超时或消费者落后则关闭连接，最后成功处理的 seq 由客户端本地保留，续读仍走同库事件。P2 的 GUI 轮询闭环通过后按容量需要开放 push，二者共享事件契约。Token/文本热增量可通过 snapshot 合并显示，持久状态/请求/审查事件始终可重查。

```json
{"jsonrpc":"2.0","method":"event.batch","params":{"stream_id":"db-1","events":[{"seq":82,"time_ms":1796275000000,"kind":"task.enqueued","object_type":"task","object_id":"01970000-0000-4000-8000-000000000001","revision":4,"project_id":"01970000-0000-4000-8000-000000000004","payload":{"state":"queued"}}],"next_after_seq":82,"has_more":false}}
```

## 4. Codex App Server 适配

编排协议与 Codex wire 独立版本化。Codex 0.174.0 从 `codex app-server generate-json-schema --out <tmp>` 生成稳定与可选实验 schema，试验使用固定二进制和隔离 `CODEX_HOME`。握手实际返回 `codexHome/platformFamily/platformOs/userAgent`，版本结合二进制探针。发送 `initialize` 以及 `initialized`；同一根 Run 长期保持同一连接。启动命令通过 stdio 管道，stderr 单独收集，wire ID 保留 JSON 字符串/整数区别，方法和 ID 独立关联。Codex v2 示例帧遵循生成 schema 的序列化形状，客户端不依赖 `jsonrpc` 字段。

| 阶段 | 校验、结果与异常 |
| --- | --- |
| Session 创建 | `thread/start` 传已验证 `cwd/sandbox/approvalPolicy/approvalsReviewer`，检查生效字段、profile/roots。0.174.0 的冷恢复探针在 `thread/name/set` 后跨进程成功。记录 provider ID、恢复证据和唯一的 connection epoch |
| Turn 提交 | 先写持久 send intent。发 `turn/start`，`input` 为显式输入项，`clientUserMessageId` 可追踪但不作为去重承诺。接受响应与 `turn/started` 的乱序并及时绑定 IDs，非活动旧回调只投影审计 |
| Turn 终态 | 按匹配 `turn/completed` 的状态归并 completed/failed/interrupted。item 日志与使用量数据不改变 Run 结果。资源耗尽或协议断开只在确定证据下判为失败，否则 uncertain |
| 继续 | 当前 Run 与 Session 活跃、线程已核验且无未终结 Turn，由 GUI/CLI 显式提交新的输入。跨进程恢复先读历史和验证策略，再继续。终结 Run 新执行通过 task.retry |
| 取消 | 记取消/中断意图并使挂起响应不可重复；`turn/interrupt` 发送 `threadId/turnId`。ACK 与终结分离，按 grace 等待后由 containment 清场。write claim 到进程退出可核实后才释放 |
| 恢复 | `thread/read` 用于已知线程查证，历史过大优先用有测试的 `thread/turns/list` 游标。已证明没有发送过首 Turn 且无 rollout 时可创建新线程；发送结果未知时不能自动重试。重新 `thread/resume` 以新 epoch 绑定，再验证 effective 策略。断连接不续用审批 key |
| 审查 | 用冻结快照的只读 review 环境，创建新线程，`review/start` 的 `delivery` 省略或为 inline，target 采用确定 commit；校验 `reviewThreadId` 和 turn 的当前归属。复审新快照 |
| 版本范围 | 0.174.0 首个候选，固定字段和闭环 fixture 全通过后进入支持列表。可读取但语义未证实的字段保持禁用；未知通知可限量忽略，未知反向请求走错误和安全终止 |

| 反向请求 | 拟建响应策略 |
| --- | --- |
| `item/commandExecution/requestApproval`、`item/fileChange/requestApproval` | 从 schema 对应决策枚举中选本地允许映射，首发仅一次批准、拒绝或取消。展示审阅的命令/范围、工作目录与来源 |
| `item/permissions/requestApproval` | 精确请求范围再与平台策略求交，遵守有效沙箱。返回型按 schema 的 permissions/scope，首发拒绝持久授权扩大 |
| `item/tool/requestUserInput`、`mcpServer/elicitation/request` | 按当前支持的原始字段 ID、类型与选项验证。秘密、URL/device、未支持 schema 走可诊断阻塞或拒绝，避免持久化原文 |
| `serverRequest/resolved` | 精确匹配原连接、线程和 typed ID 后归并；工具完成或 turn 终态只有在兼容性测试证明对应语义时可替代确认 |

反向请求在已绑定 scope 下进入 SQLite，极早到达的反向帧可有界等待匹配 Turn，无法关联则拒绝。首发需通过 pipe 断开、重连、id collision、重排和超时的接入 fixture。由 daemon 主动校验所有敏感操作的方法白名单；provider 任意 RPC 不对 GUI 或仓库暴露。

[固定 Codex 协议](https://github.com/openai/codex/blob/592e0c28f25ad311d957f64cfcbec4a6ee73d44f/codex-rs/app-server-protocol/src/protocol/common.rs) · [App Server](https://developers.openai.com/codex/app-server)

## P1 已实现的协议子集

Linux 的 `wmctermd` 在私有数据目录下使用 `daemon.sock` 和 `SO_PEERCRED`。一个连接先握手，再执行一个请求。客户端按需发起新连接，事件使用 `events.list` 分批续读。P1 项目/Worktree 列表使用 ID 作为继续读取的游标，保留全量事件。项目更新使用顶层的 `name`、`base_ref`、`state`、`path` 可选字段。路径输入目前接受 UTF-8 字符串；项目 `checkout_path` 可为空，非 UTF-8 路径仍可按 ID 查询显示标签。备份、事件裁剪、push 和全局 Scheduler RPC 按后续阶段启用。GUI 的原有控制 socket 与协议维持各自的路由。

`project.preview` 接收绝对路径 `path`，返回 Git 检出目录、当前分支、HEAD OID、仓库身份和已注册项目 ID。注册可附带 `expected_base_oid` 和 `expected_repository_identity`，服务在写入前复核预览。任务列表可指定 `state` 并继续使用 ID 游标，新增 `worktree_id`、`execution_no` 和 `execution_state` 字段用于列表展示。

### P2 已启用的数据接口

当前 daemon 额外开放 `agent_definition.publish/get/list`、`task.create/get/list/enqueue/cancel/retry`、`execution.get` 和 `scheduler.status/pause/resume`。发布请求的 `definition` 为有界 JSON，`expected_revision=0` 表示首次创建。同一 key 的后续发布创建新 revision。P2 首个模板只允许一个 Agent 节点，入队需要明确 Agent revision 和已有的 ready Worktree。Scheduler 状态包含 `dispatch_enabled=false` 和 `production_isolation_unverified`；恢复全局开关不绕开安全门。Task/Worktree 绑定及已持久化的旧 epoch 写租约按 fail-closed 处理。

### P2 单 Agent Runtime 运行契约

正式 daemon 与独立构建的宿主验收入口共享 IPC、Scheduler、Runner、SQLite 和恢复代码。普通 `wmctermd run` 的 `service.status.agent_execution_enabled` 和 `scheduler.status.dispatch_enabled` 保持 `false`，原因码为 `production_isolation_unverified`。验收服务另返回 `fixture_provider` 以标识本机测试入口。两类入口均可读取任务、运行、审批和输出投影。

- `task.update` 使用 `task_id`、`expected_revision`、`idempotency_key` 和可选 `title/spec/priority/requires`。草稿更新在同一事务校验依赖归属与环路。入队优先使用显式 Worktree，其次沿用 Task 指定 Worktree，最后选择同项目可用的受管 Worktree。无可用目录时返回 `invalid_state`。手动重试保留父 Execution，最短退避 5 秒，存在未协调 uncertain Run 时拒绝。
- `run.list` 按 `node_id` 查询，`run.get` 返回 Run 状态、revision、Session ID 和汇总资源。继续与结束要求 `waiting_input`、当前 Session 和 revision。中断要求当前平台 Turn ID，字段为 `active_turn_id`。所有写控制使用幂等键，并按 epoch 和 generation 投递。
- `request.list` 使用 `run_id` 和可选 `page_token/limit`。答复使用 UUID、revision 与幂等键。拒绝使用 `decision=decline`，用户输入使用 `decision=answers` 和按问题 ID 索引的字符串对象。答复写入账本后异步发往原连接，provider 确认后为 `resolved`。扩大权限的批准返回 `invalid_state`，界面显示可选的拒绝操作。
- `run.transcript` 用 `run_id/after_seq/limit` 查询有界 Agent 消息增量。每条增量最多 1 KiB、每轮最多 64 KiB，每次最多 25 条。Token 按 Turn 记录累计通知。资源投影中的 `cgroup_memory_peak` 是 cgroup 计量峰值。进程退出证据只保留有界 stderr 字节计数和截断标志。Codex 原生会话及历史继续由 provider 管理。

### 运行诊断与人工协调

`wmctermd check-host` 输出当前进程 cgroup v2 的 CPU、Memory、PIDs 控制器可用及启用情况。缺少控制器或无法读取 cgroup v2 时返回非零。 `service.status.host_resources` 提供同一读视图。独立宿主验收 launcher 另检查实际委托给 Runner 的父作用域，并拒绝缺少配额控制器的配置。

`run.diagnose` 读取 `run_id` 对应的异常原因、作用域退出证据、Git 绑定及基线检查、连接关闭情况与操作意图摘要。结合 `run.get`、`session.get`、`turn.list`、`request.list`、`run.transcript` 和 `operation.get` 完成核查。Transcript 同时包含有界消息增量及归一化工具完成摘要，摘要记录工具类型、状态和退出码。

`run.reconcile` 接受 `run_id`、`expected_revision`、`decision=release_for_retry`、1–1024 字节的 `operator_note` 及幂等键。服务在释放事务中重查原始写租约、进程退出证据、原仓库及 Worktree 绑定、原提交和干净状态、旧连接和请求以及可验证的离线副作用范围。已发布的离线证据只来自隔离 fixture launcher。通过后新增人工处置操作及事件，保留 Run 的 `uncertain` 历史，将上层任务设为可用 `task.retry` 显式启动新批次的状态。未满足条件时返回 `ambiguous_external_effect`。

`wmcterm request reply REQUEST_UUID REVISION ANSWERS_JSON_FILE` 提交结构化输入。JSON 对象的键为上游问题 ID，值为答案字符串。无文件参数的 `request reply` 提交拒绝。守护进程按原连接和当前 revision 关联，重复提交不会再次发送已确认决定。

Agent Definition 可指定 `resources = {cpu_millicores, memory_mib, pids}` 对应 JSON 对象。旧定义缺省为 500 mCPU、512 MiB 和 128 个进程。发布时校验范围为 50–1000 mCPU、128–1024 MiB、16–128 个进程。认领事务将不可变配额写入 Run，有真实进程的 Runtime 在 exec 前设置对应 cgroup 文件，并保存内核读回值。常规 `check-host` 为只读，`check-host --exercise` 在单进程、当前 UID 拥有的专用瞬时服务中实际建立父/子 cgroup、核对配额及回收受管进程。

后台权限请求可由客户端通过 `request.list` 读取可用动作。固定 Codex 0.174.0 的受信 launcher profile 支持 `request.reply` 的 `decision=allow_once`，并仅对原连接中请求读取已绑定 `/workspace` 的单轮通知开放。CLI 入口为 `wmcterm request allow-once REQUEST_UUID REVISION`。客户端提交 UUID、修订号和幂等键，适配器回复时重新校验 provider 请求。命令、写入、联网、会话持久授权以及其它路径均保留拒绝动作。

`run.get/list` 返回 `deadline_ms`。Runner 从认领时开始计算单调时限，启动、握手和多轮执行使用同一时限。Turn 已经发出时到期会停止进程并保留 uncertain 证据和写租约。该时限管理本地进程，与云端请求及 Token 预算分开。

`session.get.thread_total_tokens` 与 `turn.get/list.thread_total_tokens` 返回 Codex 线程累计值。Turn 的 `usage` 返回相邻持久通知的差量，重复或倒退通知不增加用量。缺少前一轮数据时仍显示已报告的线程累计值，该轮差量为未知。统计发生在模型响应后。

Agent Definition 的可选 `soft_token_budget` 为 1–1,000,000 Token，配置时需要 Provider 报告用量。Run 冻结该值，收到线程累计达到阈值的通知后，与用量一起提交一次 `run.token_budget_reached` 事件并请求中断活动 Turn。达到阈值后结束该 Run 的继续流程。若 Provider 已自然完成，Run 保留 `completed`、Task 保留 `succeeded`，产物保持可查。Provider 确认预算中断时保留 `interrupted` 和原因 `soft_token_budget_reached`；未确认时保留 uncertain 与写租约。其他失败与用户取消保留相应终态。

`run.get/list.token_budget` 返回 `limit_tokens`、`reported_tokens`、`cached_input_tokens`、`overshoot_tokens` 和 `status`。状态为 `not_configured`、`unknown`、`within_budget`、`reached` 或 `exceeded`。达到阈值与超额分开记录。缓存输入是已报告输入的子集，总量使用 Provider 累计值。Token 与 ChatGPT 账户额度的换算由账户系统决定。上层可独立判定预算合规，历史 Run、Turn 和产物继续记录原有事实。累计 Token 硬限制和模型请求数上限仍按 Provider 能力决定。

Codex Agent Revision 的 `model` 可为 `default` 或精确的 Provider 模型 ID。`default` 在 `thread/start` 省略 `model`，由 Codex 解析。显式 ID 随 Execution 冻结，由 `thread/start` 发送并核对返回值。`session.get.effective_model` 记录 App Server 返回值，旧 Session 可为空。`model/list` 为候选目录，在线任务须以真实推理结果确认账户能力。无法选择模型的运行以 `provider_model_unavailable` 结束，Scheduler 不自动重试或切换模型。

`run.transcript` 保留以事件序号为游标的分页。新增 `output_pruned_through_seq` 表示已裁剪的普通输出序号上界，`0` 表示没有裁剪。客户端仍可能在该序号之前读到保留的工具摘要。每次响应最多 25 项。`tail=true` 返回匹配游标的最新一页，并按序号升序排列；默认分页仍从旧到新。已结束且没有未决审批的 Run 的普通输出采用 30 天、32,768 条全库目标，由 daemon 分批清理。活动和 uncertain Run 以及审计、审批、用量、Session 元数据保留，可能使实际条数暂时超过目标。

`service.status.execution_block_reason` 和 `scheduler.status.reason_code` 在生产派发不可用时报告 `production_dispatch_disabled`、`production_scope_unverified` 或 `production_storage_unavailable`。正式模式由普通用户服务显式启用。SQLite 写入或结算故障会暂停当前 daemon 的生产派发，排查后重启服务重新核验。未证明已清场的旧进程阻止共用账户，新旧 Worktree 写租约仍独立核实。

独立在线验收程序以专用临时 SQLite 安装单 Task、Execution、Run、Turn 的插入约束，并独占消费一次性尝试标记。正式 daemon 入口保持关闭。当前 ChatGPT 内置 Provider 使用其官方账户额度及内部有限传输重试，wmcterm 对该验收保持零 Task、Run、Turn 自动重试。
### P3 快照与审查 RPC

| 方法 | 参数与返回 |
| --- | --- |
| `diff.snapshot` | `execution_id`、`comparison`、`include_untracked`、`idempotency_key`。返回待处理快照，通过 `diff.get(snapshot_id)` 跟踪状态 |
| `diff.list`、`diff.page` | 分别按 Execution 查询快照、按 `after_file_id` 查询文件。可选 `directory_hex` 按以斜杠结尾的原始目录前缀过滤。路径提供可显示字符串和无损十六进制 |
| `diff.file`、`diff.untracked` | `diff.file` 接受 `file_id` 和 UTF-8 显示文本的字节 `offset`，返回有界 patch、hunk 偏移、行号和摘要。未跟踪清单通过 `next_offset` 分页 |
| `diff.comment.add/update/list` | 指定快照和文件。行评论需 `side=old\|new` 和 `line`。更新需评论 ID 和 revision，正文上限 2 KiB |
| `review.get/list` | 详情含最近的人工决定、原 Provider 展示文本及验证过的 Findings，列表返回摘要 |
| `review.decide`、`review.decision` | 选择 `approved`、`rejected` 或 `changes_requested`。提交返回决定 ID。异步校验对照两项 revision、Execution、Project、Worktree、base OID、采集策略和内容指纹，结果为 `pending/applied/failed` |

写请求使用现有命名空间幂等机制。旧 revision 为 `revision_conflict`；忙碌 Worktree、未就绪或过期快照为 `invalid_state`。审核结果只对绑定的不可变快照有效。

### P4 串行工作流与计划

- `workflow.templates` 返回 `agent_gate`。 `workflow.validate/publish` 接受项目及 TOML 或模板键，发布带 `expected_revision` 和幂等键。`workflow.get/list/revoke` 处理精确修订，撤销请求同时核对项目作用域。
- `agent_definition.publish` 支持原 JSON 与显式 `toml` 两种输入。工作流入队使用 `workflow_revision_id` 和 `inputs`，Agent 版本来自发布的定义。原单 Agent 入队接口沿用。
- `execution.get` 提供节点、边和控制状态。`execution.pause/resume` 要求执行 revision。`gate.resolve` 要求节点、Execution ID、节点 revision、幂等键和 `approve/reject/changes_requested` 之一。
- `schedule.create` 接受项目、Workflow Revision、`interval_ms`、`first_due_ms` 和输入。`schedule.update` 接受对应字段的局部修改。`schedule.get/list/pause/resume/disable` 沿用 revision 与幂等协议，详情返回最近 20 次触发。

### P4 并行节点及工件查询

`service.hello` 返回 `workflow_artifacts`。 `artifact.list` 接收 `execution_id` 和可选 `node_id`、`page_token`、`limit`，默认 50 条，最多 100 条。分页游标使用 `next_page_token`。条目含 Node ID、别名、Artifact ID、生成时间、生产 Run、媒体类型、字节数和 SHA-256。 `artifact.get` 接收 `execution_id`、`node_id`、`name`，读取校验后的 JSON `value`。查询按 Execution 及该 Execution 所属 Project 校验，源 Run 必须完成且源 Node 成功。

`execution.get` 在工作流响应给出 `reported_tokens`、可选 `soft_token_budget` 和工件投影标记 `verified_artifacts`。Node 继续返回其实际 `worktree_id`。CLI 为 `wmcterm artifact list EXECUTION_UUID [CURSOR]` 和 `wmcterm artifact get EXECUTION_UUID NODE_UUID NAME`。

### 节点暂停和 Integration 投影

`node.pause`、`node.resume` 接受 `execution_id`、`node_id`、`expected_revision` 和幂等键，适用于 `pending` 或 `ready` 节点。活动 Turn 使用现有 Run 控制，待审批节点沿用审批账本和期限。

`execution.get` 返回 `resource_budget`、`reserved_resources` 和每节点的 `paused`。成功的 Integration 结果包含 `candidate.oid`、`tree_oid`、`base_oid` 和 `ref`。阻塞结果提供 `reason_code`，已确认冲突提供路径列表和保留的 checkout。 `service.status.codex_production_parallelism` 给出生产账户并发上限 1 和原因。

### 冲突续作、候选证据及选择性重跑

`integration.edit.begin`、`integration.edit.submit`、`integration.edit.cancel` 接受 Execution、Node、预期 revision 和幂等键。begin 返回目录及 edit ID，submit 和 cancel 额外要求 edit ID。CLI 对应 `wmcterm integration edit|submit|cancel`。节点投影显示待处理操作。普通操作门沿用 P3 前的命令形态；`review_approval` 还要求 `expected_review_revision`，CLI 将该值放在决定参数之后。

`artifact.list/get` 支持 `candidate_snapshot`、`test_report` 和 `review_findings`，附带快照及生产者。普通 JSON 计划与 Git commit 工件继续按原作用域查询。选择性重跑通过 `task.retry.selected_nodes` 表达。 `service.status.codex_production_parallelism.wait_reason` 以及就绪 Node 的 `dispatch_wait_reason` 区分账户忙与旧进程作用域待核实。

### 测试配方、文件读取与重跑预览

| 方法 | 输入 | 返回或准入 |
| --- | --- | --- |
| `test_recipe.publish` | `project_id`、`definition`、`idempotency_key` | `reference`、`sha256`。相同项目的同一版本只可发布一次 |
| `test_recipe.list` | `project_id`、可选 `page_token` | 配方名称、版本引用、摘要和续页令牌 |
| `test_recipe.get` | `project_id`、`reference` | 校验摘要后的不可变定义 |
| `artifact.get` | `execution_id`、`node_id`、`name`，文件可选 `offset` | 文件返回 8 KiB 字节数组、摘要、总字节数、类型及 `next_offset` |
| `task.retry.preview` | 与选择性重跑相同的任务、父批次、修订和输入 | 在回滚事务中计算闭包，返回 `selected_nodes`、`rerun_nodes`、`reused_nodes` |
| `task.retry` | 可选 `selected_nodes` 和 `expected_retry_plan` | 确认时重新计算，预览失效返回 `revision_conflict`，新批次持久记录重跑范围及原始工件来源 |

历史 `test_report` 保持 Git 检查字段。项目检查增加 `project_test.steps`，包含 argv、资源、退出状态、超时、清场及有界输出摘要。

### Linux 发布运维查询

`wmcterm service capabilities` 返回 IPC 版本、能力和限额。 `wmcterm service diagnostics` 对应只读 `service.diagnostics`，返回 schema、数据库页占用、工件载荷字节、Transcript 数量、未决作用域与写租约计数以及生产准入原因。报告省略认证、输入和业务文件。单 Run 的 CPU、Memory、PIDs 和 Token 使用量继续通过 Run 查询读取。

`wmcterm service drain` 使用现有 `service.stop` 并等待同一 IPC 端点撤下。超时返回非零。 `wmctermd doctor` 可在 daemon 离线时执行。备份和恢复通过离线本机命令操作，同一服务锁保护运行目录。

### Project GUI M3 执行历史

`service.hello.capabilities` 包含 `execution_history`。新增只读 `execution.list`。请求使用必填的 `task_id`，可选 `project_id` 用于校验项目归属。可选 `state` 接受 `queued`、`running`、`blocked`、`awaiting_review`、`cancelling`、`succeeded`、`failed`、`cancelled`。可选 `before` 是排除自身的正整数批次号。默认页大小 24，上限 60，按批次号倒序。未知状态、无效游标和归属不匹配走常规 RPC 参数错误。

返回 `task_id`、`project_id`、`items` 和 `next_before`。每项包含 Execution ID、批次号、状态、revision、Workflow revision、Worktree、基准 OID、父批次和起止时间。下一页使用原过滤条件及响应的 `next_before`。首屏刷新可以看到新批次。按状态过滤是实时查询，状态迁移可能改变后续页的内容。

`execution.get` 增加 `execution_no`、`parent_execution_id`、`created_ms`、`finished_ms`。 `run.get/list` 增加 `execution_id` 和 `task_id`，供运行详情回到所属节点。字段扩展与原有调用兼容，Schema 仍为 10。GUI 的业务写入沿用既有审批、审查、执行和幂等契约。

```sh
wmcterm execution list TASK_UUID --state succeeded --limit 24
wmcterm execution list TASK_UUID --state succeeded --before EXECUTION_NO --limit 24
wmcterm execution get EXECUTION_UUID
```

### Project GUI M4 定义与运行管理

`service.hello.capabilities` 增加 `definition_management`。SQLite schema 10 保持兼容。

| RPC | 参数及结果 |
| --- | --- |
| `agent_definition.validate` | 使用与 `publish` 相同的 `project_id` 和 JSON 对象或 TOML 输入。返回经过 Provider 校验的 `definition`、字段来源 `sources` 和固定的工具及网络策略。JSON 预览区分显式字段、schema 默认值和 Provider 模型默认值。 |
| `agent_definition.list/get` | `list` 使用 `management=true` 请求定义的最新活动修订，以 `page_token` 继续分页。旧选择器继续使用原列表。 `get` 可附 `project_id` 做归属校验，返回名称、当前修订和最新修订号。 |
| `agent_definition.archive` | `project_id`、`definition_id`、`expected_revision`、`idempotency_key`。正在被生效 Workflow 或未终结 Execution 引用时拒绝。归档保留历史对象并阻止新选版。 |
| `workflow.list/get/archive` | `list` 的 `management=true` 返回每组定义的最新修订。 `get` 可校验项目，并返回 TOML、图与归档时间。归档接受项目 ID、Workflow ID、最新修订和幂等键。未终结 Execution 或启用、暂停的 Schedule 使用时拒绝。旧 `workflow.revoke` 继续提供原修订撤销语义。 |
| `test_recipe.validate/get/delete` | `validate` 使用项目与配方对象，返回归一化对象、指纹和环境策略。`get` 加 `metadata=true` 返回定义、最近版本和 SHA-256。`delete` 接受项目、`reference`、`expected_sha256` 和幂等键。任何已存 Workflow 修订引用该配方时拒绝。 |
| `schedule.validate/get/delete` | `validate` 使用项目、Workflow revision、UTC 首次触发毫秒数、间隔和输入，校验编译图及必需输入。`get` 可附 `project_id`，附 `metadata=true` 时，最近 20 次发生记录提供 Execution 状态。删除需要项目、Schedule ID、revision 和幂等键，只适用于无发生记录且未启用的定义。已有历史时用禁用保留审计。 |
| `provider.catalog` | 返回实际注册的 Provider、协议能力、模型默认识别值和 Agent 资源默认值及上下限。Fake 能力只在测试 fixture 注册。模型 ID 继续通过 Agent 定义设置，生产执行时由 Provider 核对。 |

GUI 的发布编辑生成新修订。Schedule 通过现有 revision 和幂等检查更新规则。发布、管理和归档接口沿用调用方所在的 daemon 和项目权限边界。

### Codex 0.175.0 兼容基线

`wmctermd codex-account capabilities` 返回指定可执行文件实际探测的版本与对应能力。0.175.0 为当前验收基线，0.174.0 继续受支持。Launcher 冻结探测版本，握手须报告同一版本。Thread 创建和恢复显式指定人工审批 reviewer 并校验生效策略。编排 IPC、SQLite schema 及现有任务输入保持原契约。[本机验证记录](wmcterm-gui-project-management-redesign.md#linux-单用户试用签结与-codex-01750)。
