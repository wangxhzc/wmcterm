CREATE TABLE workflow_candidate_artifacts (
  id TEXT PRIMARY KEY,
  execution_id TEXT NOT NULL,
  node_id TEXT NOT NULL,
  name TEXT NOT NULL,
  snapshot_id TEXT NOT NULL,
  operation_id TEXT REFERENCES operation_intents(id),
  run_id TEXT REFERENCES runs(id),
  payload BLOB NOT NULL CHECK (length(payload) BETWEEN 1 AND 262144),
  sha256 TEXT NOT NULL CHECK (length(sha256)=64),
  created_ms INTEGER NOT NULL,
  FOREIGN KEY (execution_id,node_id) REFERENCES nodes(execution_id,id),
  FOREIGN KEY (snapshot_id,execution_id) REFERENCES diff_snapshots(id,execution_id),
  UNIQUE (node_id,name),
  CHECK ((operation_id IS NOT NULL) <> (run_id IS NOT NULL))
) STRICT;
CREATE INDEX workflow_candidate_artifact_page ON workflow_candidate_artifacts(execution_id,node_id,name);
CREATE TRIGGER workflow_candidate_artifact_provenance BEFORE INSERT ON workflow_candidate_artifacts
WHEN (NEW.run_id IS NOT NULL AND NOT EXISTS (
  SELECT 1 FROM runs WHERE id=NEW.run_id AND node_id=NEW.node_id
)) OR (NEW.operation_id IS NOT NULL AND NOT EXISTS (
  SELECT 1 FROM operation_intents WHERE id=NEW.operation_id AND resource_type='node' AND resource_id=NEW.node_id
))
BEGIN
  SELECT RAISE(ABORT,'workflow candidate artifact producer mismatch');
END;
