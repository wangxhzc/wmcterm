CREATE TABLE workflow_artifact_payloads (
  node_id TEXT NOT NULL,
  name TEXT NOT NULL,
  producer_run_id TEXT NOT NULL REFERENCES runs(id),
  created_ms INTEGER NOT NULL,
  payload BLOB NOT NULL CHECK (length(payload) BETWEEN 1 AND 8192),
  PRIMARY KEY (node_id,name),
  FOREIGN KEY (node_id,name) REFERENCES artifact_links(node_id,name)
) STRICT;
CREATE TRIGGER workflow_artifact_producer BEFORE INSERT ON workflow_artifact_payloads
WHEN NOT EXISTS (
  SELECT 1 FROM runs r
  JOIN nodes n ON n.id=r.node_id
  JOIN executions e ON e.id=n.execution_id
  JOIN tasks t ON t.id=e.task_id
  JOIN artifact_links l ON l.node_id=n.id AND l.name=NEW.name
  JOIN artifacts a ON a.id=l.artifact_id AND a.project_id=t.project_id
  WHERE r.id=NEW.producer_run_id AND r.node_id=NEW.node_id AND a.bytes=length(NEW.payload)
)
BEGIN
  SELECT RAISE(ABORT,'artifact producer or scope mismatch');
END;
