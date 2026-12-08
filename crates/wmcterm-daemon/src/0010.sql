CREATE TABLE project_test_recipes (
    project_id TEXT NOT NULL REFERENCES projects(id),
    recipe_key TEXT NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    definition_json TEXT NOT NULL CHECK (json_valid(definition_json)),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    published_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, recipe_key, version)
) STRICT;

CREATE TRIGGER project_test_recipes_immutable BEFORE UPDATE ON project_test_recipes
BEGIN
    SELECT RAISE(ABORT, 'test recipe revision is immutable');
END;

CREATE TABLE workflow_file_artifacts (
    id TEXT PRIMARY KEY,
    execution_id TEXT NOT NULL REFERENCES executions(id),
    node_id TEXT NOT NULL REFERENCES nodes(id),
    snapshot_id TEXT NOT NULL REFERENCES diff_snapshots(id),
    operation_id TEXT NOT NULL REFERENCES operation_intents(id),
    name TEXT NOT NULL,
    media_type TEXT NOT NULL,
    payload BLOB CHECK (length(payload) <= 262144),
    bytes INTEGER NOT NULL CHECK (bytes BETWEEN 0 AND 262144),
    sha256 TEXT NOT NULL CHECK (length(sha256) = 64),
    created_ms INTEGER NOT NULL,
    expired_ms INTEGER,
    CHECK ((expired_ms IS NULL AND payload IS NOT NULL AND length(payload)=bytes)
       OR (expired_ms IS NOT NULL AND payload IS NULL)),
    UNIQUE (execution_id, node_id, name)
) STRICT;

CREATE TRIGGER workflow_file_artifact_scope BEFORE INSERT ON workflow_file_artifacts
BEGIN
    SELECT CASE WHEN NOT EXISTS (
        SELECT 1 FROM nodes n JOIN diff_snapshots s ON s.execution_id=n.execution_id
        JOIN operation_intents o ON o.resource_id=n.id AND o.resource_type='node'
        WHERE n.id=NEW.node_id AND n.execution_id=NEW.execution_id AND s.id=NEW.snapshot_id
        AND o.id=NEW.operation_id AND o.kind='workflow.check' AND o.state='done'
        AND json_extract(o.input_json,'$.snapshot_id')=s.id
    ) THEN RAISE(ABORT, 'file artifact lineage mismatch') END;
    SELECT CASE WHEN coalesce((SELECT sum(length(payload)) FROM workflow_file_artifacts),0)
        + length(NEW.payload) > 67108864 THEN RAISE(ABORT, 'file artifact storage capacity exceeded') END;
END;

CREATE TRIGGER workflow_file_artifact_immutable BEFORE UPDATE ON workflow_file_artifacts
WHEN NOT (OLD.expired_ms IS NULL AND NEW.expired_ms IS NOT NULL AND NEW.payload IS NULL
    AND OLD.id=NEW.id AND OLD.execution_id=NEW.execution_id AND OLD.node_id=NEW.node_id
    AND OLD.snapshot_id=NEW.snapshot_id AND OLD.operation_id=NEW.operation_id
    AND OLD.name=NEW.name AND OLD.media_type=NEW.media_type AND OLD.bytes=NEW.bytes
    AND OLD.sha256=NEW.sha256 AND OLD.created_ms=NEW.created_ms)
BEGIN
    SELECT RAISE(ABORT, 'file artifact is immutable');
END;
