#![forbid(unsafe_code)]

mod common;

use crisp_history::*;

#[test]
fn chain_orders_ready_nodes_and_inspects_formats_without_blob_reads() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 4)?;
    let mut capture = NewEvent::new(90, Origin::Capture);
    for (item_order, format, payload) in
        [(1, "public.html", &b"abc"[..]), (0, "image/png", b"abcd")]
    {
        capture.native.push(NativeRepresentation {
            platform: "x11".into(),
            format_name: format.into(),
            item_order,
            transfer_semantics: "immediate".into(),
            payload,
        });
    }
    let root = h.insert(&capture)?;
    std::fs::remove_dir_all(dir.path().join("blobs"))?;
    let formats = h.native_format_details(root)?;
    assert_eq!(formats.len(), 2);
    assert_eq!(
        formats[0],
        NativeFormatInfo {
            platform: "x11".into(),
            format_name: "image/png".into(),
            item_order: 0,
            transfer_semantics: "immediate".into(),
            byte_len: 4,
            stored_as_blob: true,
        }
    );
    assert!(!formats[1].stored_as_blob);
    let mut pin = NewEvent::new(1, Origin::Pin);
    pin.provenance_parent_id = Some(root);
    let selected = h.insert(&pin)?;
    let _sibling = h.insert(&pin)?;
    let mut copy = NewEvent::new(30, Origin::Clipboard);
    copy.provenance_parent_id = Some(selected);
    let late = h.insert(&copy)?;
    copy.timestamp_ms = 10;
    let first = h.insert(&copy)?;
    let second = h.insert(&copy)?;
    copy.timestamp_ms = 0;
    copy.provenance_parent_id = Some(first);
    copy.derived.push(DerivedRepresentation {
        ocr: vec![OcrSpan {
            text: "OCR 中文".into(),
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
            confidence: 1.,
        }],
        ..Default::default()
    });
    let ocr = h.insert(&copy)?;
    let chain = h.timeline_chain(selected)?;
    assert_eq!(
        chain.iter().map(|n| n.event_id).collect::<Vec<_>>(),
        [root, selected, first, ocr, second, late]
    );
    assert!(chain[0].has_image);
    assert_eq!(chain[3].preview, "OCR 中文");
    assert_eq!(chain[3].ocr_count, 1);
    assert_eq!(chain[3].parent_id, Some(first));
    assert!(h.timeline_chain(EventId(999))?.is_empty());
    Ok(())
}

#[test]
fn expiry_cuts_links_and_hides_formats() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut event = NewEvent::new(1, Origin::Pin);
    event.expiry_ms = Some(1);
    event.native.push(NativeRepresentation {
        platform: "windows".into(),
        format_name: "PNG".into(),
        item_order: 0,
        transfer_semantics: "copy".into(),
        payload: b"secret",
    });
    let expired = h.insert(&event)?;
    event.expiry_ms = None;
    event.provenance_parent_id = Some(expired);
    let live = h.insert(&event)?;
    assert!(h.native_format_details(expired)?.is_empty());
    assert!(h.timeline_chain(expired)?.is_empty());
    assert_eq!(h.timeline_chain(live)?[0].parent_id, None);
    Ok(())
}

#[test]
fn damaged_cycles_and_deep_chains_are_bounded() -> Result<()> {
    let dir = common::private_tempdir()?;
    drop(History::open(dir.path())?);
    let db = rusqlite::Connection::open(dir.path().join("history.sqlite3"))?;
    db.execute_batch(
        "WITH RECURSIVE ids(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM ids WHERE id<1050)
         INSERT INTO events(event_id,timestamp_ms,origin,allow_history,allow_sync,search_text,provenance_parent_id)
         SELECT id,id,'pin',1,0,'',nullif(id-1,0) FROM ids;
         PRAGMA ignore_check_constraints=ON;
         UPDATE events SET provenance_parent_id=2 WHERE event_id=1;"
    )?;
    drop(db);
    let h = History::open(dir.path())?;
    let down = h.timeline_chain(EventId(1))?;
    assert_eq!(down.len(), 1024);
    assert_eq!(down[0].parent_id, None);
    let up = h.timeline_chain(EventId(1050))?;
    assert_eq!(up.len(), 1024);
    assert_eq!(up.last().unwrap().event_id, EventId(1050));
    Ok(())
}
