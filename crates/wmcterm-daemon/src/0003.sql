CREATE INDEX events_transcript_output ON events(seq) WHERE kind='run.output' AND object_type='run';
CREATE INDEX events_run_transcript ON events(object_id,seq) WHERE kind IN ('run.output','run.tool') AND object_type='run';
