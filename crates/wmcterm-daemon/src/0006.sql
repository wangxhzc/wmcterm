CREATE TABLE schedules (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  workflow_revision_id TEXT NOT NULL REFERENCES workflow_revisions(id),
  state TEXT NOT NULL CHECK (state IN ('enabled','paused','disabled')),
  interval_ms INTEGER NOT NULL CHECK (interval_ms >= 60000),
  first_due_ms INTEGER NOT NULL CHECK (first_due_ms >= 0),
  next_due_ms INTEGER NOT NULL CHECK (next_due_ms >= first_due_ms),
  last_due_ms INTEGER CHECK (last_due_ms IS NULL OR last_due_ms < next_due_ms),
  inputs_json TEXT NOT NULL CHECK (json_valid(inputs_json) AND json_type(inputs_json)='object'),
  reason_code TEXT,
  retry_after_ms INTEGER NOT NULL DEFAULT 0,
  revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
  created_ms INTEGER NOT NULL,
  updated_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX schedules_due ON schedules(next_due_ms,id) WHERE state='enabled';
CREATE INDEX schedules_project ON schedules(project_id,id);

CREATE TABLE schedule_occurrences (
  schedule_id TEXT NOT NULL REFERENCES schedules(id),
  due_at_ms INTEGER NOT NULL,
  task_id TEXT NOT NULL REFERENCES tasks(id) UNIQUE,
  execution_id TEXT NOT NULL REFERENCES executions(id) UNIQUE,
  created_ms INTEGER NOT NULL,
  PRIMARY KEY (schedule_id,due_at_ms)
) STRICT;
