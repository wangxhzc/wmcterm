CREATE TABLE workflow_node_control (
  node_id TEXT PRIMARY KEY REFERENCES nodes(id),
  paused_ms INTEGER NOT NULL
) STRICT;
