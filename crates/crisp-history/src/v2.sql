-- Upgrade both empty and existing v1 stores in one transaction. The last
-- column of this index is the implicit rowid (= event_id).
DROP INDEX children;
CREATE INDEX children ON events(provenance_parent_id, timestamp_ms);

CREATE TABLE semantic_vectors (
    event_id INTEGER PRIMARY KEY REFERENCES events ON DELETE CASCADE,
    sketch BLOB NOT NULL CHECK(length(sketch) = 256)
) STRICT;
-- Compressed posting lists only. No positions or second copy of the text.
CREATE VIRTUAL TABLE semantic_terms USING fts5(
    features, content='', contentless_delete=1, detail=none
);
CREATE TRIGGER unindex_vector AFTER DELETE ON semantic_vectors BEGIN
    DELETE FROM semantic_terms WHERE rowid=old.event_id;
END;

CREATE TABLE paste_queue (
    position INTEGER PRIMARY KEY,
    event_id INTEGER NOT NULL REFERENCES events ON DELETE CASCADE
) STRICT;
CREATE INDEX queued_events ON paste_queue(event_id);
CREATE TABLE staging_shelf (
    position INTEGER PRIMARY KEY,
    event_id INTEGER NOT NULL UNIQUE REFERENCES events ON DELETE CASCADE
) STRICT;

CREATE TABLE pin_workspaces (
    name TEXT PRIMARY KEY CHECK(length(trim(name)) > 0)
) STRICT, WITHOUT ROWID;
-- Serialize the vector element by element so a deleted event takes its
-- saved text with it without invalidating other pins in the same workspace.
CREATE TABLE workspace_pins (
    name TEXT NOT NULL REFERENCES pin_workspaces ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    event_id INTEGER NOT NULL REFERENCES events ON DELETE CASCADE,
    pin BLOB NOT NULL,
    PRIMARY KEY(name,ordinal)
) STRICT, WITHOUT ROWID;
CREATE INDEX saved_events ON workspace_pins(event_id);

CREATE TABLE action_rules (
    id TEXT PRIMARY KEY CHECK(length(trim(id)) > 0),
    trigger TEXT NOT NULL,
    match_pattern TEXT NOT NULL,
    action TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK(enabled IN (0,1)),
    priority INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 2;
