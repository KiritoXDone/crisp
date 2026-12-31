#![forbid(unsafe_code)]

mod common;

use crisp_history::*;

fn text(s: &str) -> NewEvent<'static> {
    let mut e = NewEvent::new(100, Origin::Clipboard);
    e.derived.push(DerivedRepresentation {
        searchable_text: s.into(),
        ..Default::default()
    });
    e
}

fn ids(h: &mut History, query: &str) -> Result<Vec<EventId>> {
    Ok(h.search(Search::new(query))?
        .into_iter()
        .map(|hit| hit.event_id)
        .collect())
}

#[test]
fn hybrid_terms_are_contiguous_and_literal() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let target = h.insert(&text(
        "微信截图OCR 解析 ScreenCaptureKit phys_footprint /Users/test.rs",
    ))?;
    let other = h.insert(&text("信截 微信 - 截图 测试"))?;
    let jp = h.insert(&text("ひらがなとカタカナ"))?;
    let kr = h.insert(&text("여기에서 캡처하기"))?;
    assert_eq!(ids(&mut h, "微信")?, [target, other]);
    for q in ["图", "截图"] {
        assert_eq!(ids(&mut h, q)?, [other, target], "{q}");
    }
    for q in [
        "微信截图 OCR",
        "微信截图",
        "微信截图OCR",
        "ScreenCaptureKit",
        "screencap",
        "phys_footprint",
        "/Users/test.rs",
    ] {
        assert_eq!(ids(&mut h, q)?, [target], "{q}");
    }
    for q in ["がな", "カタカ", "とカタ"] {
        assert_eq!(ids(&mut h, q)?, [jp], "{q}");
    }
    assert_eq!(ids(&mut h, "캡처")?, [kr]);
    assert!(ids(&mut h, "截图 OR *")?.is_empty());
    for q in ["CaptureKit", "re", "test.rs", "图", "微信"] {
        let hits = h.search(Search {
            mode: SearchMode::Substring,
            ..Search::new(q)
        })?;
        assert!(hits.iter().any(|hit| hit.event_id == target), "{q}");
    }
    assert!(h.delete(target)?);
    assert!(ids(&mut h, "微信截图")?.is_empty());
    assert!(
        h.search(Search {
            mode: SearchMode::Substring,
            ..Search::new("CaptureKit")
        })?
        .is_empty()
    );
    Ok(())
}

fn region(s: &str, x: f64) -> OcrSpan {
    OcrSpan {
        text: s.into(),
        x,
        y: 0.25,
        w: 0.25,
        h: 0.125,
        confidence: 0.975,
    }
}

#[test]
fn ocr_only_matches_return_precise_regions_in_source_order() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut event = NewEvent::new(100, Origin::Capture);
    let first = region("微信截图", 0.125);
    let second = region("OCR results", 0.75);
    event.derived.push(DerivedRepresentation {
        ocr: vec![first.clone(), region("mockOCR", 0.5)],
        ..Default::default()
    });
    event.derived.push(DerivedRepresentation {
        ocr: vec![second.clone()],
        ..Default::default()
    });
    let id = h.insert(&event)?;
    let hits = h.search(Search::new("微信截图 OCR"))?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].event_id, id);
    assert_eq!(
        hits[0].highlights,
        [(0, first.clone()), (1, second.clone())]
    );
    assert_eq!(h.search(Search::new("图"))?[0].highlights, [(0, first)]);
    assert_eq!(h.search(Search::new("oc"))?[0].highlights, [(1, second)]);
    let substring = h.search(Search {
        mode: SearchMode::Substring,
        ..Search::new("ckOC")
    })?;
    assert_eq!(substring[0].highlights, [(0, region("mockOCR", 0.5))]);
    assert_eq!(h.get(id)?.unwrap().derived[0].ocr, event.derived[0].ocr);
    Ok(())
}

#[test]
fn reject_nonfinite_and_out_of_bounds_geometry_before_indexing() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let base = region("invisible", 0.);
    for span in [
        region("invisible", -0.1),
        region("invisible", 0.8),
        OcrSpan {
            y: f64::NAN,
            ..base.clone()
        },
        OcrSpan {
            w: 0.,
            ..base.clone()
        },
        OcrSpan {
            h: 1.,
            ..base.clone()
        },
        OcrSpan {
            confidence: 1.01,
            ..base
        },
    ] {
        let mut event = text("bad");
        event.derived[0].ocr.push(span);
        assert!(matches!(h.insert(&event), Err(Error::Invalid(_))));
    }
    assert!(ids(&mut h, "invisible")?.is_empty());
    Ok(())
}

#[test]
fn keysets_cover_exact_prefix_usage_recency_and_id_ties_once() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let exact = h.insert(&text("crisp"))?;
    let prefix = h.insert(&text("Crisp release"))?;
    let mut common = text("build crisp");
    common.timestamp_ms = 200;
    let tied = h.insert_batch(&vec![common; 45])?;
    h.record_use(tied[0], 300)?;
    h.record_use(tied[0], 400)?;
    h.record_use(tied[1], 500)?;
    let expected: Vec<_> = [exact, prefix, tied[0], tied[1]]
        .into_iter()
        .chain(tied[2..].iter().rev().copied())
        .collect();
    let mut search = Search {
        limit: 3,
        ..Search::new("crisp")
    };
    let mut all = Vec::new();
    loop {
        let page = h.search(search.clone())?;
        let Some(last) = page.last() else { break };
        search.after = Some(last.cursor);
        all.extend(page.iter().map(|hit| hit.event_id));
        assert!(all.len() <= expected.len());
    }
    assert_eq!(all, expected);
    Ok(())
}

#[test]
fn cancellation_before_execution_does_not_poison_next_request() -> Result<()> {
    use std::sync::{Arc, atomic::AtomicBool};
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let id = h.insert(&text("cancel"))?;
    let mut request = Search::new("can");
    request.cancel = Some(Arc::new(AtomicBool::new(true)));
    assert!(matches!(h.search(request), Err(Error::Cancelled)));
    assert_eq!(ids(&mut h, "can")?, [id]);
    Ok(())
}

#[test]
fn browse_resumes_after_a_deleted_cursor_and_retention_spans_transactions() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let events = vec![text("old"); 100];
    let mut expected = h.insert_batch(&events)?;
    expected.extend(h.insert_batch(&events)?);
    expected.reverse();
    let mut browse = Search {
        limit: 10,
        ..Search::new("")
    };
    let page = h.search(browse.clone())?;
    let last = page.last().unwrap();
    assert_eq!(last.event_id, expected[9]);
    browse.after = Some(last.cursor);
    h.delete(last.event_id)?;
    let second = h.search(browse)?;
    assert_eq!(
        second.iter().map(|h| h.event_id).collect::<Vec<_>>(),
        expected[10..20]
    );
    assert_eq!(h.prune(0, Some(101))?, 199);
    assert!(ids(&mut h, "old")?.is_empty());
    Ok(())
}

#[test]
fn scopes_filter_before_pagination_and_queue_preserves_repetitions() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut picture = text("older 截图");
    picture.native.push(NativeRepresentation {
        platform: "Windows".into(),
        format_name: "CF_DIBV5".into(),
        item_order: 1,
        transfer_semantics: "Immediate".into(),
        payload: b"pixels",
    });
    let old = h.insert(&picture)?;
    let recent = *h.insert_batch(&vec![text("截图"); 128])?.last().unwrap();
    let unrelated = h.insert(&text("notes"))?;
    let mut request = Search {
        scope: SearchScope::Images,
        limit: 1,
        ..Search::new("截图")
    };
    assert_eq!(h.search(request.clone())?[0].event_id, old);
    request.scope = SearchScope::Text;
    assert_eq!(h.search(request.clone())?[0].event_id, recent);
    for id in [old, unrelated, recent, old] {
        h.enqueue(id)?;
    }
    h.record_use(recent, 300)?;
    for (query, expected) in [
        ("", vec![old, unrelated, recent, old]),
        ("截图", vec![old, recent, old]),
    ] {
        request.scope = SearchScope::Queue;
        request.text = query;
        request.after = None;
        for id in expected {
            let hits = h.search(request.clone())?;
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].event_id, id);
            request.after = Some(hits[0].cursor);
        }
        assert!(h.search(request.clone())?.is_empty());
    }
    Ok(())
}

#[test]
fn image_timeline_keeps_one_row_per_event_across_the_sparse_cutoff() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut picture = text("mixed");
    picture.native = (0..128)
        .map(|item_order| NativeRepresentation {
            platform: "Linux".into(),
            format_name: "image/png".into(),
            item_order,
            transfer_semantics: "Immediate".into(),
            payload: b"pixels".as_slice(),
        })
        .collect();
    let mut photos = h.insert_batch(&vec![picture.clone(); 16])?;
    h.record_use(photos[0], 150)?;
    for count in [16, 17] {
        if count == 17 {
            photos.push(h.insert(&picture)?);
        }
        h.insert(&text("newer text"))?;
        let mut search = Search {
            scope: SearchScope::Images,
            limit: 5,
            ..Search::new("")
        };
        let mut got = Vec::new();
        loop {
            let hits = h.search(search.clone())?;
            let Some(last) = hits.last() else { break };
            search.after = Some(last.cursor);
            got.extend(hits.into_iter().map(|hit| hit.event_id));
            assert!(got.len() <= photos.len());
        }
        let mut expected = photos.clone();
        expected[1..].reverse();
        assert_eq!(got, expected);
    }
    Ok(())
}

#[test]
fn cancelling_between_rows_drops_the_visitor_and_leaves_the_db_usable() -> Result<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    h.insert_batch(&[text("one"), text("two")])?;
    let cancel = Arc::new(AtomicBool::new(false));
    let request = Search {
        cancel: Some(cancel.clone()),
        ..Search::new("")
    };
    let mut seen = Vec::new();
    let result = h.visit_search(request, |_, hit| {
        seen.push(hit.event_id);
        cancel.store(true, Ordering::Relaxed);
        Ok(std::ops::ControlFlow::Continue(()))
    });
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(seen, [EventId(2)]);
    assert_eq!(h.count()?, 2);
    assert_eq!(ids(&mut h, "")?, [EventId(2), EventId(1)]);
    Ok(())
}
