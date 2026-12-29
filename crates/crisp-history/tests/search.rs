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
