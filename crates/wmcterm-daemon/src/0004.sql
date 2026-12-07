CREATE TABLE diff_snapshots (
  id TEXT PRIMARY KEY,
  execution_id TEXT NOT NULL REFERENCES executions(id),
  project_id TEXT NOT NULL REFERENCES projects(id),
  worktree_id TEXT NOT NULL REFERENCES worktrees(id),
  operation_id TEXT NOT NULL UNIQUE REFERENCES operation_intents(id),
  comparison TEXT NOT NULL CHECK(comparison IN ('base','staged','unstaged')),
  include_untracked INTEGER NOT NULL CHECK(include_untracked IN (0,1)),
  base_oid TEXT NOT NULL,
  head_oid TEXT, index_oid TEXT, working_oid TEXT, old_oid TEXT, new_oid TEXT,
  fingerprint TEXT,
  untracked_json TEXT CHECK(untracked_json IS NULL OR json_valid(untracked_json)),
  status TEXT NOT NULL CHECK(status IN ('pending','capturing','ready','failed','expired')),
  reason_code TEXT,
  created_ms INTEGER NOT NULL,
  finished_ms INTEGER,
  UNIQUE(id,execution_id),
  FOREIGN KEY(worktree_id,project_id) REFERENCES worktrees(id,project_id),
  CHECK(status <> 'ready' OR (fingerprint IS NOT NULL AND working_oid IS NOT NULL AND new_oid IS NOT NULL))
) STRICT;
CREATE INDEX snapshots_by_execution ON diff_snapshots(execution_id,created_ms,id);
CREATE INDEX snapshots_active ON diff_snapshots(worktree_id) WHERE status IN ('pending','capturing');
CREATE UNIQUE INDEX one_capture_per_worktree ON diff_snapshots(worktree_id) WHERE status IN ('pending','capturing');

CREATE TABLE diff_files (
  snapshot_id TEXT NOT NULL REFERENCES diff_snapshots(id),
  file_id INTEGER NOT NULL CHECK(file_id > 0),
  path BLOB NOT NULL,
  old_path BLOB,
  change_type TEXT NOT NULL,
  old_mode TEXT NOT NULL,
  new_mode TEXT NOT NULL,
  additions INTEGER,
  deletions INTEGER,
  binary INTEGER NOT NULL CHECK(binary IN (0,1)),
  untracked INTEGER NOT NULL CHECK(untracked IN (0,1)),
  truncated INTEGER NOT NULL CHECK(truncated IN (0,1)),
  patch BLOB NOT NULL CHECK(length(patch) <= 98304),
  patch_digest TEXT NOT NULL,
  PRIMARY KEY(snapshot_id,file_id),
  UNIQUE(snapshot_id,path)
) STRICT;

CREATE TABLE diff_comments (
  id TEXT PRIMARY KEY,
  snapshot_id TEXT NOT NULL,
  file_id INTEGER NOT NULL,
  side TEXT CHECK(side IN ('old','new')),
  line_no INTEGER CHECK(line_no > 0),
  context_digest TEXT NOT NULL,
  body TEXT NOT NULL CHECK(length(body) BETWEEN 1 AND 4096),
  resolved INTEGER NOT NULL DEFAULT 0 CHECK(resolved IN (0,1)),
  revision INTEGER NOT NULL DEFAULT 1,
  created_ms INTEGER NOT NULL,
  updated_ms INTEGER NOT NULL,
  FOREIGN KEY(snapshot_id,file_id) REFERENCES diff_files(snapshot_id,file_id),
  CHECK((side IS NULL)=(line_no IS NULL))
) STRICT;
CREATE INDEX diff_comments_by_file ON diff_comments(snapshot_id,file_id,created_ms,id);

CREATE TABLE diff_review_artifacts (
  snapshot_id TEXT PRIMARY KEY REFERENCES diff_snapshots(id),
  commit_oid TEXT NOT NULL CHECK(length(commit_oid) IN (40,64)),
  pack_digest TEXT NOT NULL,
  pack BLOB NOT NULL CHECK(length(pack) <= 16777216)
) STRICT;

CREATE TABLE reviews (
  id TEXT PRIMARY KEY,
  execution_id TEXT NOT NULL REFERENCES executions(id),
  snapshot_id TEXT NOT NULL,
  node_id TEXT NOT NULL UNIQUE REFERENCES nodes(id),
  run_id TEXT REFERENCES runs(id),
  state TEXT NOT NULL CHECK(state IN ('queued','running','reviewed','failed','uncertain','approved','rejected','changes_requested','stale')),
  revision INTEGER NOT NULL DEFAULT 1,
  output_json TEXT CHECK(output_json IS NULL OR json_valid(output_json)),
  created_ms INTEGER NOT NULL,
  updated_ms INTEGER NOT NULL,
  FOREIGN KEY(snapshot_id,execution_id) REFERENCES diff_snapshots(id,execution_id)
) STRICT;
CREATE INDEX reviews_by_snapshot ON reviews(snapshot_id,created_ms,id);

CREATE TABLE review_decisions (
  id TEXT PRIMARY KEY,
  review_id TEXT NOT NULL REFERENCES reviews(id),
  validation_snapshot_id TEXT NOT NULL UNIQUE REFERENCES diff_snapshots(id),
  expected_revision INTEGER NOT NULL,
  expected_execution_revision INTEGER NOT NULL,
  decision TEXT NOT NULL CHECK(decision IN ('approved','rejected','changes_requested')),
  note TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('pending','applied','failed')),
  reason_code TEXT,
  created_ms INTEGER NOT NULL,
  finished_ms INTEGER
) STRICT;
CREATE UNIQUE INDEX one_pending_review_decision ON review_decisions(review_id) WHERE state='pending';
