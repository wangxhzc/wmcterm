# wmcterm 编排数据库详细设计

数据库权威状态由 `wmctermd` 持有。DDL 为候选设计，可按本文顺序在空库执行；SQLite WAL 要求本机文件系统。旧 `state.json` 继续承载交互布局、终端与历史。

## 1. ER 与数据编码

```mermaid
erDiagram
  REPOSITORIES ||--o{ PROJECTS : hosts
  PROJECTS ||--o{ WORKTREES : owns
  PROJECTS ||--o{ TASKS : owns
  PROJECTS ||--o{ AGENT_DEFINITIONS : owns
  PROJECTS ||--o{ WORKFLOWS : owns
  AGENT_DEFINITIONS ||--o{ AGENT_REVISIONS : versions
  WORKFLOWS ||--o{ WORKFLOW_REVISIONS : versions
  TASKS ||--o{ EXECUTIONS : attempts
  WORKFLOW_REVISIONS ||--o{ EXECUTIONS : defines
  EXECUTIONS ||--o{ NODES : instantiates
  NODES ||--o{ NODE_EDGES : precedes
  AGENT_REVISIONS ||--o{ NODES : configures
  NODES ||--o{ RUNS : attempts
  WORKTREES ||--o{ RUNS : hosts
  WORKTREES ||--o| WORKTREE_CLAIMS : guards
  RUNS ||--o{ SESSIONS : owns
  SESSIONS ||--o{ TURNS : holds
  TURNS ||--o{ AGENT_REQUESTS : scopes
  NODES ||--o{ ARTIFACT_LINKS : publishes
  ARTIFACTS ||--o{ ARTIFACT_LINKS : references
  WORKTREES ||--o{ DIFF_SNAPSHOTS : yields
  DIFF_SNAPSHOTS ||--o{ REVIEWS : anchors
  REVIEWS ||--o{ REVIEW_COMMENTS : records
  SCHEDULES ||--o{ SCHEDULE_OCCURRENCES : triggers
  TASKS ||--o| SCHEDULE_OCCURRENCES : results
```

主 ID 使用标准小写 UUID 字符串；跨协议的 Codex ID 为不透明文本。原生路径用 BLOB 与 `path_encoding` 保存，Linux/macOS 为原始字节，Windows 为规范化 UTF-16LE 代码单元。唯一匹配键由平台路径及文件身份规则生成，显示字符串独立生成。时间均为 UTC Unix 毫秒整数；超时在当前进程用单调钟计算，重启用持久的到期时间重建。Git OID 由仓库 object format 验证。名称/状态为文本。冻结文档与支撑元数据使用校验过的 JSON，统一 UTF-8。日志与大工件文件化，数据库保留大小、哈希和引用。项目归档、停用和运行收尾通常更新状态或时间戳，避免级联消除历史。

## 2. DDL

SQLite 最低要求 3.37（STRICT 表），bundled 版本随依赖钉定。启动检验 JSON 函数、WAL 模式、外键状态与 SQLite 版本。DDL 注释划分迁移；应用为每段单独打包与校验。路径字段和跨表约束详见表后。

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 2500;

-- 0001 P1
CREATE TABLE schema_migrations (
  version INTEGER PRIMARY KEY, checksum TEXT NOT NULL, applied_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE service_meta (
  singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
  database_id TEXT NOT NULL, daemon_epoch TEXT NOT NULL,
  event_floor_seq INTEGER NOT NULL DEFAULT 0 CHECK (event_floor_seq >= 0)
) STRICT;
CREATE TABLE repositories (
  id TEXT PRIMARY KEY, identity_key BLOB NOT NULL UNIQUE, common_dir BLOB NOT NULL,
  path_encoding TEXT NOT NULL CHECK (path_encoding IN ('unix_bytes','utf16le')),
  object_format TEXT NOT NULL CHECK (object_format IN ('sha1','sha256')),
  created_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE projects (
  id TEXT PRIMARY KEY, repository_id TEXT NOT NULL REFERENCES repositories(id) UNIQUE,
  name TEXT NOT NULL, checkout_path BLOB NOT NULL, base_ref TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('enabled','paused','archived')),
  policy_json TEXT NOT NULL CHECK (json_valid(policy_json)),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE worktrees (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  path BLOB NOT NULL, path_key BLOB NOT NULL, branch_ref TEXT,
  base_oid TEXT NOT NULL, origin TEXT NOT NULL CHECK (origin IN ('managed','external')),
  state TEXT NOT NULL CHECK (state IN ('planned','creating','ready','removing','removed','needs_attention')),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE (id, project_id), CHECK (origin = 'external' OR branch_ref IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX worktrees_live_path ON worktrees(path_key) WHERE state <> 'removed';
CREATE UNIQUE INDEX worktrees_live_branch ON worktrees(project_id,branch_ref)
  WHERE state <> 'removed' AND origin = 'managed';
CREATE INDEX worktrees_by_project ON worktrees(project_id,state,id);
CREATE TABLE operation_intents (
  id TEXT PRIMARY KEY, kind TEXT NOT NULL, resource_type TEXT NOT NULL, resource_id TEXT NOT NULL,
  daemon_epoch TEXT NOT NULL, generation INTEGER,
  state TEXT NOT NULL CHECK (state IN ('planned','dispatching','done','failed','uncertain')),
  input_json TEXT NOT NULL CHECK (json_valid(input_json)),
  outcome_json TEXT CHECK (outcome_json IS NULL OR json_valid(outcome_json)),
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX intents_recovery ON operation_intents(state,updated_ms,id)
  WHERE state IN ('planned','dispatching','uncertain');
CREATE INDEX intents_by_resource ON operation_intents(resource_type,resource_id,created_ms);
CREATE TABLE command_dedup (
  principal TEXT NOT NULL, client_namespace TEXT NOT NULL, idempotency_key TEXT NOT NULL,
  request_hash TEXT NOT NULL, result_json TEXT NOT NULL CHECK (json_valid(result_json)),
  created_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL,
  PRIMARY KEY (principal,client_namespace,idempotency_key)
) STRICT;
CREATE INDEX dedup_expiry ON command_dedup(expires_ms);
CREATE TABLE events (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, time_ms INTEGER NOT NULL, kind TEXT NOT NULL,
  object_type TEXT NOT NULL, object_id TEXT NOT NULL, object_revision INTEGER,
  project_id TEXT, event_json TEXT NOT NULL CHECK (json_valid(event_json))
) STRICT;
CREATE INDEX events_project_seq ON events(project_id,seq);

-- 0002 P2
CREATE TABLE scheduler_control (
  singleton INTEGER PRIMARY KEY CHECK (singleton=1),
  paused INTEGER NOT NULL CHECK (paused IN (0,1)),
  revision INTEGER NOT NULL CHECK (revision>=1),
  updated_ms INTEGER NOT NULL
) STRICT;
INSERT INTO scheduler_control VALUES (1,0,1,0);

CREATE TABLE agent_definitions (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  key TEXT NOT NULL, name TEXT NOT NULL, archived_ms INTEGER,
  UNIQUE (project_id,key), UNIQUE (id,project_id)
) STRICT;
CREATE TABLE agent_revisions (
  id TEXT PRIMARY KEY, definition_id TEXT NOT NULL REFERENCES agent_definitions(id),
  version INTEGER NOT NULL CHECK (version >= 1), schema_version INTEGER NOT NULL,
  digest TEXT NOT NULL, source_commit TEXT,
  definition_json TEXT NOT NULL CHECK (json_valid(definition_json)),
  created_ms INTEGER NOT NULL, published_ms INTEGER, revoked_ms INTEGER,
  UNIQUE (definition_id,version)
) STRICT;
CREATE TABLE workflows (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  key TEXT NOT NULL, name TEXT NOT NULL, archived_ms INTEGER, UNIQUE (project_id,key)
) STRICT;
CREATE TABLE workflow_revisions (
  id TEXT PRIMARY KEY, workflow_id TEXT NOT NULL REFERENCES workflows(id),
  version INTEGER NOT NULL CHECK (version >= 1), schema_version INTEGER NOT NULL,
  digest TEXT NOT NULL, source_commit TEXT, toml_source TEXT NOT NULL,
  ir_json TEXT NOT NULL CHECK (json_valid(ir_json)),
  created_ms INTEGER NOT NULL, published_ms INTEGER, revoked_ms INTEGER,
  UNIQUE (workflow_id,version)
) STRICT;
CREATE TABLE tasks (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  title TEXT NOT NULL, spec TEXT NOT NULL,
  requested_worktree_id TEXT,
  priority INTEGER NOT NULL CHECK (priority BETWEEN 1 AND 5),
  state TEXT NOT NULL CHECK (state IN ('draft','queued','running','blocked','awaiting_review','cancelling','succeeded','failed','cancelled')),
  desired_state TEXT NOT NULL CHECK (desired_state IN ('idle','run','cancel')),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE (id,project_id),
  FOREIGN KEY (requested_worktree_id,project_id) REFERENCES worktrees(id,project_id)
) STRICT;
CREATE INDEX task_project_state ON tasks(project_id,state,updated_ms,id);
CREATE TABLE task_dependencies (
  task_id TEXT NOT NULL REFERENCES tasks(id), requires_task_id TEXT NOT NULL REFERENCES tasks(id),
  CHECK (task_id <> requires_task_id), PRIMARY KEY (task_id,requires_task_id)
) STRICT;
CREATE INDEX task_dependants ON task_dependencies(requires_task_id,task_id);
CREATE TABLE executions (
  id TEXT PRIMARY KEY, task_id TEXT NOT NULL REFERENCES tasks(id),
  workflow_revision_id TEXT NOT NULL REFERENCES workflow_revisions(id),
  execution_no INTEGER NOT NULL CHECK (execution_no >= 1),
  primary_worktree_id TEXT REFERENCES worktrees(id),
  parent_execution_id TEXT REFERENCES executions(id),
  base_oid TEXT NOT NULL, frozen_json TEXT NOT NULL CHECK (json_valid(frozen_json)),
  state TEXT NOT NULL CHECK (state IN ('queued','running','blocked','awaiting_review','cancelling','succeeded','failed','cancelled')),
  desired_state TEXT NOT NULL CHECK (desired_state IN ('run','cancel')),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  not_before_ms INTEGER NOT NULL, created_ms INTEGER NOT NULL, finished_ms INTEGER,
  UNIQUE (task_id,execution_no)
) STRICT;
CREATE UNIQUE INDEX one_active_execution ON executions(task_id)
  WHERE state IN ('queued','running','blocked','awaiting_review','cancelling');
CREATE TABLE nodes (
  id TEXT PRIMARY KEY, execution_id TEXT NOT NULL REFERENCES executions(id),
  node_key TEXT NOT NULL, worktree_id TEXT REFERENCES worktrees(id),
  agent_revision_id TEXT REFERENCES agent_revisions(id),
  kind TEXT NOT NULL CHECK (kind IN ('agent','check','review','gate','integrate')),
  state TEXT NOT NULL CHECK (state IN ('pending','ready','running','waiting_input','retry_wait','blocked','cancelling','succeeded','failed','cancelled','skipped')),
  config_json TEXT NOT NULL CHECK (json_valid(config_json)),
  result_json TEXT CHECK (result_json IS NULL OR json_valid(result_json)),
  inherited_node_id TEXT REFERENCES nodes(id),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  ready_at_ms INTEGER NOT NULL, finished_ms INTEGER,
  UNIQUE (execution_id,node_key), UNIQUE (execution_id,id)
) STRICT;
CREATE INDEX nodes_ready ON nodes(ready_at_ms,execution_id,id) WHERE state IN ('ready','retry_wait');
CREATE TABLE node_edges (
  execution_id TEXT NOT NULL, parent_id TEXT NOT NULL, child_id TEXT NOT NULL,
  PRIMARY KEY (execution_id,parent_id,child_id), CHECK (parent_id <> child_id),
  FOREIGN KEY (execution_id,parent_id) REFERENCES nodes(execution_id,id),
  FOREIGN KEY (execution_id,child_id) REFERENCES nodes(execution_id,id)
) STRICT;
CREATE INDEX node_edges_in ON node_edges(execution_id,child_id);
CREATE TABLE runs (
  id TEXT PRIMARY KEY, node_id TEXT NOT NULL REFERENCES nodes(id),
  worktree_id TEXT REFERENCES worktrees(id), attempt_no INTEGER NOT NULL CHECK (attempt_no >= 1),
  generation INTEGER NOT NULL CHECK (generation >= 1), daemon_epoch TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  state TEXT NOT NULL CHECK (state IN ('claimed','starting','running','waiting_input','stopping','completed','failed','interrupted','cancelled','uncertain')),
  effective_json TEXT NOT NULL CHECK (json_valid(effective_json)),
  process_json TEXT CHECK (process_json IS NULL OR json_valid(process_json)),
  reason_code TEXT, created_ms INTEGER NOT NULL, deadline_ms INTEGER NOT NULL, finished_ms INTEGER,
  UNIQUE (node_id,attempt_no), UNIQUE (id,generation)
) STRICT;
CREATE UNIQUE INDEX one_active_run ON runs(node_id)
  WHERE state IN ('claimed','starting','running','waiting_input','stopping');
CREATE INDEX runs_worktree ON runs(worktree_id,state);
CREATE TABLE worktree_claims (
  worktree_id TEXT PRIMARY KEY REFERENCES worktrees(id), claim_id TEXT NOT NULL UNIQUE,
  run_id TEXT REFERENCES runs(id) UNIQUE, owner_kind TEXT NOT NULL CHECK (owner_kind IN ('run','shell')),
  epoch TEXT NOT NULL, acquired_ms INTEGER NOT NULL,
  owner_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(owner_json)),
  CHECK ((owner_kind = 'run' AND run_id IS NOT NULL)
      OR (owner_kind = 'shell' AND run_id IS NULL))
) STRICT;
CREATE TABLE sessions (
  id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id),
  parent_id TEXT REFERENCES sessions(id), provider_key TEXT NOT NULL,
  provider_profile TEXT NOT NULL, provider_thread_id TEXT,
  state TEXT NOT NULL CHECK (state IN ('created','attached','detached','closed','missing')),
  connection_epoch TEXT, capability_json TEXT NOT NULL CHECK (json_valid(capability_json)),
  created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE (run_id,id), UNIQUE (run_id,provider_thread_id)
) STRICT;
CREATE UNIQUE INDEX one_root_session ON sessions(run_id) WHERE parent_id IS NULL;
CREATE TABLE turns (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id),
  intent_id TEXT REFERENCES operation_intents(id) UNIQUE, provider_turn_id TEXT,
  client_message_id TEXT, input_digest TEXT,
  state TEXT NOT NULL CHECK (state IN ('prepared','dispatching','running','completed','failed','interrupted','uncertain')),
  created_ms INTEGER NOT NULL, finished_ms INTEGER,
  UNIQUE (session_id,provider_turn_id), UNIQUE (session_id,id)
) STRICT;
CREATE UNIQUE INDEX one_pending_turn ON turns(session_id)
  WHERE state IN ('prepared','dispatching','running');
CREATE TABLE agent_requests (
  id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES sessions(id), turn_id TEXT NOT NULL,
  connection_epoch TEXT NOT NULL, wire_id_type TEXT NOT NULL CHECK (wire_id_type IN ('s','n')),
  wire_id TEXT NOT NULL, method TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('pending','decided','sent','resolved','expired','uncertain')),
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  summary_json TEXT NOT NULL CHECK (json_valid(summary_json)),
  decision_json TEXT CHECK (decision_json IS NULL OR json_valid(decision_json)),
  deadline_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL,
  UNIQUE (session_id,connection_epoch,wire_id_type,wire_id),
  FOREIGN KEY (session_id,turn_id) REFERENCES turns(session_id,id)
) STRICT;
CREATE INDEX requests_due ON agent_requests(state,deadline_ms);
CREATE TABLE turn_usage (
  turn_id TEXT PRIMARY KEY REFERENCES turns(id),
  input_tokens INTEGER CHECK (input_tokens >= 0),
  cached_input_tokens INTEGER CHECK (cached_input_tokens >= 0),
  output_tokens INTEGER CHECK (output_tokens >= 0),
  reasoning_tokens INTEGER CHECK (reasoning_tokens >= 0),
  total_tokens INTEGER CHECK (total_tokens >= 0), quality TEXT NOT NULL CHECK (quality IN ('reported','estimated','unknown')),
  updated_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE run_usage (
  run_id TEXT PRIMARY KEY REFERENCES runs(id),
  cpu_usec INTEGER CHECK (cpu_usec >= 0), peak_rss_bytes INTEGER CHECK (peak_rss_bytes >= 0),
  peak_processes INTEGER CHECK (peak_processes >= 0), wall_ms INTEGER CHECK (wall_ms >= 0),
  quality TEXT NOT NULL CHECK (quality IN ('reported','estimated','unknown')),
  updated_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE artifacts (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id), media_type TEXT NOT NULL,
  digest TEXT NOT NULL, bytes INTEGER NOT NULL CHECK (bytes >= 0),
  storage_key TEXT NOT NULL UNIQUE, created_ms INTEGER NOT NULL, UNIQUE (project_id,digest,media_type)
) STRICT;
CREATE TABLE artifact_links (
  node_id TEXT NOT NULL REFERENCES nodes(id), name TEXT NOT NULL,
  artifact_id TEXT NOT NULL REFERENCES artifacts(id),
  PRIMARY KEY (node_id,name)
) STRICT;
CREATE INDEX artifact_references ON artifact_links(artifact_id);

-- P3 的实际 DDL 见 crates/wmcterm-daemon/src/0004.sql。
-- P4 预留示例。迁移版本在 P4 实施时编号。
CREATE TABLE schedules (
  id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id),
  workflow_revision_id TEXT NOT NULL REFERENCES workflow_revisions(id),
  enabled INTEGER NOT NULL CHECK (enabled IN (0,1)), interval_ms INTEGER NOT NULL CHECK (interval_ms >= 60000),
  inputs_json TEXT NOT NULL CHECK (json_valid(inputs_json)),
  next_at_ms INTEGER NOT NULL, revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1)
) STRICT;
CREATE INDEX schedules_due ON schedules(next_at_ms,id) WHERE enabled = 1;
CREATE TABLE schedule_occurrences (
  schedule_id TEXT NOT NULL REFERENCES schedules(id), due_at_ms INTEGER NOT NULL,
  task_id TEXT NOT NULL REFERENCES tasks(id) UNIQUE, created_ms INTEGER NOT NULL,
  PRIMARY KEY (schedule_id,due_at_ms)
) STRICT;
```

`frozen_json` 持有入队时的 Task revision/文本、输入、精确 base、项目策略上限和能力要求；解析到各 Node 的 agent revision 经 FK 保持稳定。`effective_json` 记录本次尝试生效策略、能力与 limits，`process_json` 记录 containment ID、启动时刻和 boot 标识；Worktree claim 的 `owner_json` 为写 shell 保留同类证据和 GUI 审计引用。Request 的 `summary_json` 为脱敏后的问答/权限摘要，`decision_json` 只存决定种类及审计摘要。非秘密答案也可仅存摘要，在原连接内存发送；崩溃后没有可靠负载与连接时按过期或不确定处置。Event 的 `object_type/id` 是多态的，历史事件可独立于对象生存。P5 外部 tracker 映射另行在审计后添加，暂不建立表。

数据库保障单活 Execution、单活动 Run、单 Worktree 认领、请求作用域、依赖边同批次和审查快照归属。业务事务另查 Task 与 Workflow/Agent 的项目作用域、Node 与 Worktree 的项目匹配、scope/epoch、父子 Session 同 Run、Artifact 同项目、依赖可达性以及外部结果证据。每条写路径都有 SQL 约束与领域检查的联合测试。活动 Run 终态未知时，由持久 Worktree 认领先挡住第二写者；没有直接按 Run 状态删除认领的操作。

## 3. 事务与异常恢复

| 边界 | 同一事务 | 事务提交后的操作 |
| --- | --- | --- |
| 用户写命令 | 校验幂等哈希和 expected revision；应用领域命令；写 Event、去重结果及可选 Intent | 按记录启动工作，重连返回同一最初结果 |
| Worktree 准备/移除 | 记录操作计划、预期 path/ref/OID 与资源 revision，将状态变为 creating/removing | 另一次提交标记 dispatching 后执行受控 Git。读取 Git 实际状态，匹配后事务兑现结果或标记 needs_attention |
| 入队及认领 | 入队生成冻结 Execution、Node/Edge；认领时检查任务期望、依赖、配额、能力、write claim；写 Run 和启动意图 | 启动前记录 containment 意图，工作进程创建于受控范围内，再绑定 Session |
| Turn 与审批 | 先记录 Turn/决定及 operation intent；开始管道写前确认 epoch、作用域与取消状态并标记 dispatching | 原连接写入。成功收到匹配回调后补记 sent/resolved 或 terminal。无确认按矩阵协调 |
| 作业完成 | Run 终结、证据、artifact links、Node/Execution/Task 投影、事件，以及已证明可释放的认领 | 唤醒调度器。任意已准备但尚未引用的工件进入对账 |
| 人审 | 核验 task/review revision、snapshot 和最近验证证据，记录评审状态、事件及 gate 结果 | 唤醒流程；变更导致新审查或使当前结果 stale |
| 事件游标及裁剪 | 同一读事务获取项目快照、`high_watermark` 和 `event_floor_seq`；裁剪事务同步提高 floor | 新客户端从 watermark 续读。恢复备份时轮换数据库流 ID |
| 定时 | 对所选 due_at 创建 task 与 occurrence、推进 plan 的 next_at | 发布队列事件并唤醒调度器 |

写线程采用短 `BEGIN IMMEDIATE`，Git、provider 及文件 I/O 发生在事务之外。run claim 检查读写都在同一事务内。持久派发状态按 `planned → dispatching → done/failed/uncertain`，出现“发送与回执之间”的崩溃按外部事实解决。事件根据提交次序读回，游标允许空洞。事件 seq 不在 DB 轮转后继承；读 API 提供 stream ID。

## 4. 迁移、备份、保存期

- daemon 持实例锁完成迁移，以 `schema_migrations` 的顺序和 checksum 检验版本；每段 DDL 加记录均在一个事务，诊断报告版本、失败迁移和 backup id。对未来 schema 或被修改过的已知迁移拒绝写入。
- 升级前 drain，SQLite backup API 备份一致状态，复制有引用工件并验证 digest；恢复时同时还原 Git 审查 refs 或将缺失对象标为需协调。热复制单个 DB 文件会遗漏 WAL，禁止作为备份路径。
- 删列/强约束变更按建新表、复制、校验、原子替换执行，迁移后检查 `integrity_check` 或重型定期任务和 `foreign_key_check`。回退到兼容版本或恢复对应备份。恢复备份总是生成新的 RPC stream ID，并重新核验孤儿进程与工作目录。
- 30 天默认保留期适用于可过期事件及无引用工件，不删除活动对象、审查锚点和待对账意图。幂等记录对已接受命令至少保留 30 天，客户端自动重试窗口 24h。资源软配额按[路线图](agent-orchestration-roadmap.md#3-验证预算与分级)。

## 5. 可执行设计验证

将本文 SQL 代码块保存到临时 `schema.sql`，执行 `sqlite3 <tmp>/design.db < <tmp>/schema.sql`，再执行 `PRAGMA integrity_check; PRAGMA foreign_key_check;`。也可用 Python 标准库 `sqlite3.Connection.executescript`。本阶段已用 SQLite 3.37.2 执行完整 DDL 与 integrity/foreign key 检查，并通过下列 5 个约束和两类 `SIGKILL` 事务探针。Git 成功后留在 dispatching 的意图由探针手工验证 path/ref/OID 并兑现。P2 会将该路径替换为 daemon 的自动对账。

- 为任务创建第二个活动 Execution、通过同一 execution 创建第二个同 key 节点、为节点创建第二个活动 Run、为 Worktree 二次认领、跨 Execution 插入边，断言均是 `SQLITE_CONSTRAINT`。
- 连接 A `BEGIN IMMEDIATE`、写意图、提交后被杀；B 验证意图仍在，检查 fixture 中的外部效果再兑现。第二组在提交前被杀，B 验证事务和事件回滚。
- 后续在故障注入中验证损坏或缺表的备份阻止派发，以及快照和 watermark 在并发提交下的一致视图。

[SQLite 事务](https://sqlite.org/lang_transaction.html) · [SQLite WAL](https://sqlite.org/wal.html)

### SQL 与 Git 意图复现实例

在仓库根目录运行以下临时脚本，要求 Linux、Python 3 和 Git，数据库及仓库均创建在临时目录。

```python
import os,re,sqlite3,subprocess,sys,tempfile
from pathlib import Path
sql=re.search(r'^```sql\n(.*?)^```$',Path('docs/agent-orchestration-database.md').read_text(),re.M|re.S).group(1)
def impossible(db, q, a=()):
    try:
        db.execute(q,a)
    except sqlite3.IntegrityError as e:
        assert e.sqlite_errorcode if hasattr(e,'sqlite_errorcode') else str(e)
    else:
        raise AssertionError(q)
def git(repo,*a):
    return subprocess.check_output(['git','-C',str(repo),*a])
with tempfile.TemporaryDirectory(prefix='wmcterm-ddl-fixture-') as t:
    p=Path(t)
    db=sqlite3.connect(p/'state.db')
    db.executescript(sql)
    assert db.execute('pragma journal_mode').fetchone()==('wal',)
    assert db.execute('pragma foreign_key_check').fetchall()==[]
    assert db.execute('pragma integrity_check').fetchone()==('ok',)
    db.executescript("""
INSERT INTO repositories VALUES ('repo',x'01',x'02','unix_bytes','sha1',0);
INSERT INTO projects VALUES ('proj','repo','fixture',x'03','HEAD','enabled','{}',1,0,0);
INSERT INTO worktrees VALUES ('tree','proj',x'04',x'04','refs/heads/task','base','managed','creating',1,0,0);
INSERT INTO workflows VALUES ('w','proj','w','fixture',NULL);
INSERT INTO workflow_revisions VALUES ('rev','w',1,1,'hash',NULL,'','{}',0,0,NULL);
INSERT INTO tasks (id,project_id,title,spec,priority,state,desired_state,revision,created_ms,updated_ms) VALUES ('task','proj','fixture','fixture',1,'queued','run',1,0,0);
INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,parent_execution_id,base_oid,frozen_json,state,desired_state,revision,not_before_ms,created_ms,finished_ms) VALUES ('historic','task','rev',1,NULL,'base','{}','failed','run',1,0,0,1);
INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,parent_execution_id,base_oid,frozen_json,state,desired_state,revision,not_before_ms,created_ms,finished_ms) VALUES ('live','task','rev',2,'historic','base','{}','queued','run',1,0,0,NULL);
INSERT INTO nodes (id,execution_id,node_key,agent_revision_id,kind,state,config_json,result_json,inherited_node_id,revision,ready_at_ms,finished_ms) VALUES ('current','live','root',NULL,'agent','running','{}',NULL,NULL,1,0,NULL);
INSERT INTO nodes (id,execution_id,node_key,agent_revision_id,kind,state,config_json,result_json,inherited_node_id,revision,ready_at_ms,finished_ms) VALUES ('old','historic','root',NULL,'agent','failed','{}',NULL,NULL,1,0,1);
INSERT INTO runs (id,node_id,worktree_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms)
 VALUES ('r','current','tree',1,1,'epoch','running','{}',0,100);
INSERT INTO worktree_claims (worktree_id,claim_id,run_id,owner_kind,epoch,acquired_ms) VALUES ('tree','claim','r','run','epoch',0);
""")
    impossible(db,"INSERT INTO executions (id,task_id,workflow_revision_id,execution_no,parent_execution_id,base_oid,frozen_json,state,desired_state,revision,not_before_ms,created_ms,finished_ms) VALUES ('dup','task','rev',3,NULL,'base','{}','running','run',1,0,0,NULL)")
    impossible(db,"INSERT INTO nodes (id,execution_id,node_key,agent_revision_id,kind,state,config_json,result_json,inherited_node_id,revision,ready_at_ms,finished_ms) VALUES ('dup','live','root',NULL,'agent','pending','{}',NULL,NULL,1,0,NULL)")
    impossible(db,"INSERT INTO runs (id,node_id,attempt_no,generation,daemon_epoch,state,effective_json,created_ms,deadline_ms) VALUES ('dup','current',2,2,'epoch','claimed','{}',0,100)")
    impossible(db,"INSERT INTO worktree_claims (worktree_id,claim_id,run_id,owner_kind,epoch,acquired_ms) VALUES ('tree','other',NULL,'shell','epoch',0)")
    impossible(db,"INSERT INTO node_edges VALUES ('live','old','current')")
    db.close()
    repo=p/'repo'; repo.mkdir()
    git(repo,'init','-q')
    git(repo,'-c','user.name=Fixture','-c','user.email=fixture@invalid','commit','--allow-empty','-qm','init')
    oid=git(repo,'rev-parse','HEAD').decode().strip()
    child_code="""import sqlite3,subprocess,sys,time
db,repo,path,oid,mode=sys.argv[1:]
conn=sqlite3.connect(db)
conn.execute('BEGIN IMMEDIATE')
conn.execute('INSERT INTO operation_intents VALUES (?,?,?,?,?,?,?,?,?,?,?)',
 ('op-'+mode,'worktree_create','worktree','tree','epoch',None,'dispatching','{}',None,1,1))
conn.execute('INSERT INTO events (time_ms,kind,object_type,object_id,event_json) VALUES (1, ?, ?, ?, ?)',(mode,'worktree','tree','{}'))
if mode=='commit':
 conn.commit()
 subprocess.run(['git','-C',repo,'worktree','add','-qb','wmcterm/design-fixture',path,oid],check=True)
print('ready',flush=True)
time.sleep(20)
"""
    for mode in ['uncommitted','commit']:
        child=subprocess.Popen([sys.executable,'-c',child_code,str(p/'state.db'),str(repo),str(p/'worktree'),oid,mode],stdout=subprocess.PIPE,text=True)
        assert child.stdout.readline().strip()=='ready'
        child.kill()
        child.wait(timeout=3)
    with sqlite3.connect(p/'state.db') as db:
        found=db.execute('select id from operation_intents').fetchall()
        assert found==[('op-commit',)],found
        assert db.execute('select kind from events').fetchall()==[('commit',)]
        worktree_list=git(repo,'worktree','list','--porcelain')
        assert os.fsencode(p/'worktree') in worktree_list and b'branch refs/heads/wmcterm/design-fixture' in worktree_list
        assert git(p/'worktree','rev-parse','HEAD').decode().strip()==oid
        db.execute("update operation_intents set state='done' where id='op-commit' and state='dispatching'")
        assert db.execute("select state from operation_intents").fetchone()==('done',)
    print(f'SQLite {sqlite3.sqlite_version}: DDL, integrity, 5 conflict constraints, SIGKILL WAL rollback/commit and Git intent reconciliation PASS')
```


P2 的 `scheduler_control` 保存全局暂停与 revision，项目暂停复用 `projects.state`。同一事务写控制值与事件，认领和派发前复核。暂停阻止新 claim 和未发送的 turn，已经开始的 turn、收尾及审批仍可完成。进程重启保持暂停。Transcript 的已确认条目和工具结果摘要作为按 Run/Turn 索引的受控工件，业务结论和坐标写表，热增量可丢失或合并。Codex rollout 仍由 Codex 保管并通过其协议查证；服务日志有限期、脱敏，不能用于推定执行成功或重放输入。

### P3 实施迁移 0004

迁移顺序保留实际 P1/P2 的 `0001`、`0002`、`0003` 及其校验和。迁移 0004 在同一 SQLite 事务创建 Diff、评论、审查工件、Review 和决定表，再写入迁移账本。旧项目、任务和执行批次保持可读。升级前按 P2 流程离线备份。回退使用迁移前备份；旧二进制拒绝打开较新 schema。

| 表 | 内容与一致性 |
| --- | --- |
| `diff_snapshots` | 关联 Project、Worktree、Execution 和操作意图；同一 Worktree 只有一个活动采集，存储 Git OID、指纹及完成状态。过期后保留身份与时间 |
| `diff_files`、`diff_comments` | 原始路径 BLOB、文件 mode、统计、有界 patch 和摘要；评论外键锚定同一快照内的文件，行锚含 side、行号、摘要和 revision |
| `diff_review_artifacts` | 合成 commit、Git pack 和 SHA-256，随快照发布，快照引用限制回收 |
| `reviews`、`review_decisions` | 同一 Execution 的独立 Reviewer Node 与 Run；每个 Review 最多一个待处理决定。决定持有两项预期 revision 和验证快照 |

完整 DDL、外键和索引见 [0004.sql](../crates/wmcterm-daemon/src/0004.sql)。Git 捕获期间事务已释放，发布事务写入全部快照证据、过时状态、决定和事件。

### P4 首批实际迁移

`0005` 新增 `workflow_execution_control`，按 Execution ID 保存暂停时间，冻结数据保持原样。`0006` 增加计划和发生记录，保存首个 UTC 时刻、下次时刻、最近时刻、状态、输入和修订。发生记录以 `(schedule_id,due_at_ms)` 为主键，引用本次 Task 与 Execution。计划生成、控制值推进和事件在同一事务提交，失败的入队通过 savepoint 回滚。旧迁移脚本及其 checksum 沿用，部署以 SQLite 备份作为回退边界。

### P4 并行节点及迁移 0007

`0007` 增加 `workflow_artifact_payloads`，以 `(node_id,name)` 外键关联原有 `artifact_links`。记录生产 Run、生成时间及长度为 1 到 8192 字节的 SQLite BLOB。触发器核对 Run 到 Node、Execution、Task 和 Project 的归属以及长度。Run 终态、租约释放、工件内容、绑定、事件及 DAG 推进在一个事务提交。迁移使用 checksum 校验，`0001` 至 `0006` 字节保持原样。

`branch_write` 的 Worktree、P1 创建意图和 Node 在入队事务一同写入。外部 Git 创建按照原有意图恢复。终结前未派发的创建意图记录 `node_ended_before_dispatch`，已发出的意图进入原有 Git 对账路径。SQL 继续以 Run 活动唯一索引和 Worktree 主键租约约束排他性。

### 迁移 0008 与写租约资源预留

`0008` 新增 `workflow_node_control(node_id, paused_ms)`。节点暂停与 revision、事件同事务写入。迁移 `0001` 至 `0007` 保留原 checksum。工作流资源随 Execution 冻结，预留由 `worktree_claims` 和 `runs.effective_json.resources` 联合计算，包含仍持有租约的 uncertain Run。

`workflow.commit` 归属 Run，登记 Base、源分支和私有 ref，结算后产生 JSON 工件。`workflow.integrate` 归属 Node，记录两路固定 OID 输入和输出 ref。Git 操作开始前持久化意图。失去结算回执时保留操作意图和外部证据。

### 迁移 0009

`workflow_candidate_artifacts` 以联合外键约束 Execution、Node 和 Snapshot。生产者为同一 Node 的操作意图或 Run，触发器校验归属。SQLite BLOB、SHA-256 和长度上限随候选、测试或审查结算提交。历史 P3 快照继续使用原有保留规则；活动工作流引用的快照受额外保留保护。迁移 `0001` 至 `0008` 保持原样。

冲突编辑使用既有操作意图持久化目录租约、提交与取消。提交捕获原登记冲突路径的受限内容和摘要，再由 Worker 在新私有目录重放。SQLite 事务提交前不发布候选。重放时崩溃会保留旧证据，并将已派发操作隔离。

### 迁移 0010

`project_test_recipes` 以项目、配方标识和版本为主键，存储规范化定义和 SHA-256。执行批次将具体配方冻结到节点配置。`workflow_file_artifacts` 关联 Execution、生产节点、Snapshot 和可信检查意图。确定性 Tester 通过 `workflow.check` 意图记录进程来源，Agent Run 继续使用既有工件模型。

检查结算在同一事务写入文件 BLOB、测试报告、意图、节点终态及下游就绪投影。发布前的私有暂存文件与正式工件由意图及事务区分。单文件 256 KiB、全库有效载荷 64 MiB。已终结批次中超过 30 天且未被 DAG 引用的载荷可分批清理。摘要、来源、大小及过期时间仍可查询。迁移 0001 至 0009 保留原有校验和。

### Linux 一致性备份与恢复

发布候选使用当前 schema 10。格式 1 备份清单记录版本、来源根目录、大小和 SHA-256。通过 SQLite Backup API 在独占 daemon 锁内复制已提交状态。恢复验证摘要、SQLite 完整性、外键、迁移及工件载荷，在私有暂存数据库中暂停 Scheduler，使用同文件系统无覆盖重命名发布。旧数据库、WAL、SHM 和回滚日志在恢复前由操作员成组封存。

数据库保留仓库身份和受管引用。恢复核查同路径原仓库、就绪 Worktree 和持久化 Git 引用。仓库对象、Worktree 文件、业务外部副作用及后台进程需要独立处置。显式选项可随包保存标准 GUI 配置。Codex 账户目录与服务覆盖配置不进入备份。
