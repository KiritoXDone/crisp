#![forbid(unsafe_code)]

mod common;

use crisp_history::*;
use rusqlite::Connection;

fn event(body: &str) -> NewEvent<'static> {
    let mut event = NewEvent::new(100, Origin::Clipboard);
    event.derived.push(DerivedRepresentation {
        searchable_text: body.into(),
        ..Default::default()
    });
    event
}

#[test]
fn v1_is_upgraded_in_place_including_search_projections() -> Result<()> {
    let dir = common::private_tempdir()?;
    let path = dir.path().join("history.sqlite3");
    let db = Connection::open(&path)?;
    db.execute_batch(include_str!("../src/schema.sql"))?;
    db.execute_batch(
        "INSERT INTO events VALUES (42,1,'pin',NULL,NULL,NULL,1,0,NULL,NULL,1,0,2,NULL,NULL,'quick screenshot');
         INSERT INTO terms(rowid,words,grams) VALUES (42,'quick screenshot','');
         INSERT INTO substrings(rowid,body) VALUES (42,'quick screenshot');
         INSERT INTO tags VALUES (42,'keep');"
    )?;
    drop(db);
    for _ in 0..2 {
        let mut h = History::open(dir.path())?;
        assert_eq!(h.get(EventId(42))?.unwrap().tags, ["keep"]);
        assert_eq!(h.search(Search::new("quick"))?[0].event_id, EventId(42));
        assert_eq!(h.semantic_search("fast snapshot", 1)?[0].0, EventId(42));
    }
    let db = Connection::open(&path)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
        2
    );
    assert_eq!(
        db.query_row("SELECT length(sketch) FROM semantic_vectors", [], |r| r
            .get::<_, u32>(0))?,
        256
    );
    db.execute_batch("PRAGMA user_version=99")?;
    drop(db);
    assert!(matches!(History::open(dir.path()), Err(Error::Schema(99))));
    Ok(())
}

#[test]
fn typos_reordering_concepts_and_ocr_rank_above_unrelated_text() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut ocr = event("");
    ocr.derived[0].ocr.push(OcrSpan {
        text: "请查找会议截图".into(),
        x: 0.,
        y: 0.,
        w: 1.,
        h: 1.,
        confidence: 1.,
    });
    let ids = h.insert_batch(&[
        event("Quick clipboard screenshots"),
        event("clipboard unrelated"),
        event("weather forecast"),
        ocr,
        event("Delete old photos"),
    ])?;
    for (q, idx) in [
        ("clipbord screnshot", 0),
        ("screenshots quick clipboard", 0),
        ("fast capture", 0),
        ("搜索会议截屏", 3),
        ("会议截图", 3),
        ("remove image", 4),
    ] {
        let hits = h.semantic_search(q, 3)?;
        assert_eq!(hits[0].0, ids[idx], "{q} {hits:?}");
        assert!(hits.iter().all(|(_, s)| *s > 0. && *s <= 1.));
        assert_eq!(hits, h.semantic_search(q, 3)?);
    }
    assert!(h.semantic_search("", 3)?.is_empty());
    assert!(h.semantic_search("x", 0).is_err());
    assert!(h.semantic_search(&"x".repeat(1025), 1).is_err());
    Ok(())
}

#[test]
fn expired_postings_do_not_crowd_out_live_matches() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let live = h.insert(&event("needle"))?;
    let mut expired = event("needle");
    expired.expiry_ms = Some(1);
    for batch in vec![expired; 350].chunks(128) {
        h.insert_batch(batch)?;
    }
    let hits = h.semantic_search("needle", 10)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, live);
    Ok(())
}

#[test]
fn vectors_follow_expiry_deletion_and_transaction_rollback() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut hidden = event("needle");
    hidden.expiry_ms = Some(1);
    let ids = h.insert_batch(&[event("needle"), event("needle"), hidden])?;
    assert_eq!(h.semantic_search("needle", 1)?[0].0, ids[1]);
    h.delete(ids[1])?;
    assert_eq!(h.semantic_search("needle", 10)?.len(), 1);
    h.delete(ids[0])?;
    assert!(h.semantic_search("needle", 10)?.is_empty());
    h.prune(1, None)?;
    let mut invalid = event("invalid");
    invalid.provenance_parent_id = Some(EventId(9999));
    assert!(h.insert_batch(&[event("needle"), invalid]).is_err());
    drop(h);
    let db = Connection::open(dir.path().join("history.sqlite3"))?;
    for table in ["semantic_terms", "semantic_vectors"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, u32>(0))?,
            0
        );
    }
    Ok(())
}
