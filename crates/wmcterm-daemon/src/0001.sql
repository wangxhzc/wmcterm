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

