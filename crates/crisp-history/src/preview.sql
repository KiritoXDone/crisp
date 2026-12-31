-- The WITHOUT ROWID primary keys include potentially large inline data.
-- Keep the list view on small records, even when SQLite seeks by event ID.
CREATE INDEX IF NOT EXISTS native_formats ON native(event_id,item_order,ordinal,format_name);
CREATE INDEX IF NOT EXISTS native_images ON native(event_id,format_name) WHERE {image_format};
CREATE INDEX IF NOT EXISTS favorite_events ON events(
    use_count DESC, coalesce(last_used_ms,timestamp_ms) DESC, event_id DESC
) WHERE favorite;
CREATE TABLE IF NOT EXISTS event_previews (
    event_id INTEGER PRIMARY KEY REFERENCES events ON DELETE CASCADE,
    preview_text TEXT NOT NULL CHECK (length(CAST(preview_text AS BLOB)) <= 2048),
    thumbnail_hash BLOB CHECK (length(thumbnail_hash) = 32)
) STRICT;
