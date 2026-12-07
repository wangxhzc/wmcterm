CREATE TABLE workflow_execution_control (
  execution_id TEXT PRIMARY KEY REFERENCES executions(id),
  paused_ms INTEGER NOT NULL CHECK (paused_ms >= 0)
) STRICT;
