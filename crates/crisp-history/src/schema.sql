CREATE TABLE folders (
    id INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES folders(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0)
) STRICT;
CREATE UNIQUE INDEX siblings ON folders(ifnull(parent_id, 0), name);

CREATE TABLE events (
    event_id INTEGER PRIMARY KEY AUTOINCREMENT,
    timestamp_ms INTEGER NOT NULL,
    origin TEXT NOT NULL CHECK (origin IN ('capture', 'clipboard', 'pin', 'remote')),
    bundle_id TEXT, exe TEXT, title TEXT,
    allow_history INTEGER NOT NULL CHECK (allow_history = 1),
    allow_sync INTEGER NOT NULL CHECK (allow_sync IN (0,1)),
    expiry_ms INTEGER,
    provenance_parent_id INTEGER REFERENCES events ON DELETE SET NULL
        CHECK (provenance_parent_id < event_id),
    favorite INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    use_count INTEGER NOT NULL DEFAULT 0,
    last_used_ms INTEGER,
    folder_id INTEGER REFERENCES folders ON DELETE SET NULL,
    search_text TEXT NOT NULL
) STRICT;
CREATE INDEX children ON events(provenance_parent_id);
CREATE INDEX expiry ON events(expiry_ms) WHERE expiry_ms IS NOT NULL;
CREATE INDEX created ON events(timestamp_ms);
CREATE INDEX folder_events ON events(folder_id);
CREATE INDEX timeline ON events(use_count DESC, coalesce(last_used_ms,timestamp_ms) DESC, event_id DESC);

CREATE TABLE native (
    event_id INTEGER NOT NULL REFERENCES events ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    platform TEXT NOT NULL,
    format_name TEXT NOT NULL CHECK (length(trim(format_name)) > 0),
    item_order INTEGER NOT NULL,
    transfer_semantics TEXT NOT NULL,
    inline_bytes BLOB,
    blob_hash BLOB,
    byte_len INTEGER NOT NULL CHECK (byte_len >= 0),
    CHECK ((inline_bytes IS NULL) <> (blob_hash IS NULL)),
    CHECK (length(blob_hash) = 32),
    CHECK (length(inline_bytes) = byte_len),
    PRIMARY KEY(event_id, item_order, ordinal)
) STRICT, WITHOUT ROWID;
CREATE INDEX blob_refs ON native(blob_hash) WHERE blob_hash IS NOT NULL;

CREATE TABLE derived (
    event_id INTEGER NOT NULL REFERENCES events ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    searchable_text TEXT NOT NULL,
    plain_text TEXT,
    html_preview TEXT,
    thumbnail_hash BLOB CHECK (length(thumbnail_hash) = 32),
    PRIMARY KEY(event_id, ordinal)
) STRICT, WITHOUT ROWID;
CREATE INDEX thumbnail_refs ON derived(thumbnail_hash) WHERE thumbnail_hash IS NOT NULL;

CREATE TABLE ocr (
    event_id INTEGER NOT NULL,
    derived_ordinal INTEGER NOT NULL,
    ordinal INTEGER NOT NULL,
    text TEXT NOT NULL,
    x REAL NOT NULL CHECK (x BETWEEN 0 AND 1),
    y REAL NOT NULL CHECK (y BETWEEN 0 AND 1),
    w REAL NOT NULL CHECK (w > 0 AND x + w <= 1),
    h REAL NOT NULL CHECK (h > 0 AND y + h <= 1),
    confidence REAL NOT NULL CHECK (confidence BETWEEN 0 AND 1),
    FOREIGN KEY(event_id, derived_ordinal) REFERENCES derived ON DELETE CASCADE,
    PRIMARY KEY(event_id, derived_ordinal, ordinal)
) STRICT, WITHOUT ROWID;

CREATE TABLE tags (
    event_id INTEGER NOT NULL REFERENCES events ON DELETE CASCADE,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    PRIMARY KEY(event_id, name)
) STRICT, WITHOUT ROWID;
CREATE INDEX tagged_events ON tags(name, event_id);

-- A shortcut reuses the event's original representations and lifetime.
CREATE TABLE snippets (
    event_id INTEGER PRIMARY KEY REFERENCES events ON DELETE CASCADE,
    shortcut TEXT NOT NULL UNIQUE CHECK (length(trim(shortcut)) > 0)
) STRICT;

-- One document per event, including OCR. No second copy of text in FTS.
CREATE VIRTUAL TABLE terms USING fts5(
    words, grams, tokenize = "unicode61 remove_diacritics 0 tokenchars '_'",
    prefix = '2 3', content = '', contentless_delete = 1
);
CREATE VIRTUAL TABLE substrings USING fts5(
    body, tokenize = 'trigram', content = '', contentless_delete = 1
);
CREATE TRIGGER unindex_event AFTER DELETE ON events BEGIN
    DELETE FROM terms WHERE rowid = old.event_id;
    DELETE FROM substrings WHERE rowid = old.event_id;
END;
PRAGMA user_version = 1;
