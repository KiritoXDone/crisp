//! Keep this test in its own executable. SQLite's hard heap limit applies to
//! every connection in the process and cannot be raised again through SQL.
#![forbid(unsafe_code)]

mod common;

use crisp_history::*;
use rusqlite::{Connection, ErrorCode, OptionalExtension};

#[test]
fn list_preview_fits_below_the_size_of_one_inline_field() -> Result<()> {
    let dir = common::private_tempdir()?;
    let id = {
        let mut history = History::with_blob_threshold(dir.path(), usize::MAX)?;
        let html = "x".repeat(8 << 20);
        let mut event = NewEvent::new(1, Origin::Clipboard);
        event.native.push(NativeRepresentation {
            platform: "X11".into(),
            format_name: "text/html".into(),
            item_order: 0,
            transfer_semantics: "Immediate".into(),
            payload: html.as_bytes(),
        });
        event.derived.push(DerivedRepresentation {
            searchable_text: "preview".into(),
            html_preview: Some(html.clone()),
            thumbnail: Some(b"thumb"),
            ..Default::default()
        });
        history.insert(&event)?
    };

    // Reopen with a cold page cache. Even a primary-key seek in a WITHOUT
    // ROWID table can allocate the entire record, including unselected fields.
    let control = Connection::open_in_memory()?;
    let limit: Option<i64> = control
        .query_row("PRAGMA hard_heap_limit=4194304", [], |r| r.get(0))
        .optional()?;
    let history = History::open(dir.path())?;
    let preview = history.preview(id, History::PREVIEW_CHARS, 1)?.unwrap();
    assert_eq!(preview.text, "preview");
    assert_eq!(preview.thumbnail, Some(blake3::hash(b"thumb")));
    assert_eq!(preview.format_names, ["text/html"]);
    // Some system SQLite builds omit the pragma or disable memory tracking.
    // Keep checking the projection there, without claiming a measured limit.
    if matches!(limit, None | Some(0)) {
        eprintln!("SQLite hard_heap_limit unavailable, verified preview contents only");
        return Ok(());
    }
    assert_eq!(limit, Some(4 << 20));
    // Verify the budget actually excludes a full event read.
    assert!(matches!(history.get(id), Err(Error::Database(e))
        if e.sqlite_error_code() == Some(ErrorCode::OutOfMemory)));
    Ok(())
}
