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
