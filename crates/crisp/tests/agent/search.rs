//! Exercise the same private reader and agent page builder as Clipboard History.
use super::*;
use crate::agent::{Event, Peer, history::private_tempdir};
use crisp_core::SessionId;
use db::Origin;
use ipc::Frame;
use std::{path::Path, sync::mpsc, time::Duration};

#[test]
fn cancelled_search_does_not_block_or_cancel_the_next_page() -> io::Result<()> {
    const TEST: &str =
        "agent::search::tests::cancelled_search_does_not_block_or_cancel_the_next_page";
    const ROLE: &str = "CRISP_TEST_HISTORY_WINDOW";
    if std::env::var_os(ROLE).is_some() {
        let channel = ipc::inherited()?;
        ipc::set_timeout(&channel, Some(Duration::from_secs(10)))?;
        Frame {
            request_id: 0,
            session_id: SessionId(0),
            message: Message::Hello(std::process::id()),
        }
        .write(&channel)?;
        let hello = Frame::read(&channel)?;
        let send = |request_id, message| {
            Frame {
                request_id,
                message,
                ..hello
            }
            .write(&channel)
        };
        let query = || Message::HistorySearch(crate::cli::clip::query("截图", &[]).unwrap());
        send(21, query())?;
        send(
            22,
            Message::HistoryBrowse {
                scope: ipc::HistoryScopeDto::Text,
                search: crate::cli::clip::query("截图", &[])?,
            },
        )?;
        send(21, Message::HistorySearchCancel)?;
        // An unrelated frame acts as a barrier after the reader has seen Cancel.
        send(23, Message::HistoryClose)?;
        let result = Frame::read(&channel)?;
        assert_eq!(
            (result.session_id, result.request_id),
            (hello.session_id, 22)
        );
        let Message::HistorySearchResults(page) = result.message else {
            panic!("expected the surviving search result")
        };
        assert_eq!(page.hits[0].preview_text, "微信截图");
        for (id, collection, count) in [
            (25, db::HistoryCollection::Images, 0),
            (26, db::HistoryCollection::Text, 1),
        ] {
            send(
                id,
                Message::HistorySemantic {
                    collection,
                    query: "截图".into(),
                    limit: 1,
                },
            )?;
            let frame = Frame::read(&channel)?;
            assert_eq!(frame.request_id, id);
            let Message::HistoryOrgResponse(ipc::HistoryOrgResponse::SemanticHits(hits)) =
                frame.message
            else {
                panic!("expected a scoped semantic response")
            };
            assert_eq!(hits.len(), count);
        }
        send(
            24,
            Message::HistoryOrgRequest(ipc::HistoryOrgRequest::SemanticSearch {
                query: "截图".into(),
                limit: 64,
            }),
        )?;
        return Ok(());
    }

    let root = private_tempdir()?;
    let (events, replies) = mpsc::sync_channel(8);
    let mut agent = Agent::new(Default::default(), events, root.path().to_owned());
    let mut host = Peer::spawn_with(["--exact", TEST], Some((ROLE, Path::new("1"))))?;
    host.negotiate(agent.config, agent.events.clone())?;
    let session = host.session;
    agent.desktop.host = Some(host);
    let next = || replies.recv_timeout(Duration::from_secs(10)).unwrap();
    let search = |expected| {
        let Event::HistorySearch(request, cancel) = next() else {
            panic!("expected a cancellable query")
        };
        assert_eq!(
            (request.session_id, request.request_id),
            (session, expected)
        );
        (request, cancel)
    };
    let (first, cancelled) = search(21);
    let (second, active) = search(22);
    assert!(matches!(
        next(),
        Event::Reply(_, Frame { request_id: 23, .. })
    ));
    assert!(cancelled.load(Ordering::Relaxed));
    assert!(!active.load(Ordering::Relaxed));
    agent.desktop_search(&first, cancelled)?;
    assert!(!root.path().join("history.sqlite3").exists());
    let mut entry = db::NewEvent::new(1, Origin::Clipboard);
    entry.derived.push(db::DerivedRepresentation {
        searchable_text: "微信截图".into(),
        ..Default::default()
    });
    agent.history()?.insert(&entry).map_err(io::Error::other)?;
    agent.desktop_search(&second, active)?;
    for id in [25, 26] {
        let (frame, active) = search(id);
        agent.desktop_search(&frame, active)?;
    }
    let (_, pending) = search(24);
    assert!(matches!(next(), Event::Disconnected(id) if id == session));
    assert!(pending.load(Ordering::Relaxed));
    agent.stop_desktop(None);
    assert_eq!(agent.stats.clean_exits, 1);
    Ok(())
}

#[test]
fn large_ocr_pages_resume_after_the_last_returned_event() -> Result<(), Box<dyn std::error::Error>>
{
    let root = private_tempdir()?;
    let (events, _replies) = mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_owned());
    let span = db::OcrSpan {
        text: format!("截图 {}", "x".repeat(9_000)),
        x: 0.,
        y: 0.,
        w: 0.5,
        h: 0.5,
        confidence: 1.,
    };
    let mut event = db::NewEvent::new(1, Origin::Capture);
    event.derived.push(db::DerivedRepresentation {
        ocr: vec![span; 64],
        ..Default::default()
    });
    // Each record fits a control frame, but two records exceed the wire limit.
    let ids = agent.history()?.insert_batch(&[event.clone(), event])?;
    let mut query = crate::cli::clip::query("截图", &[])?;
    for expected in ids.into_iter().rev() {
        let page = agent.search(&query)?;
        assert_eq!(page.total_events, 2);
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].event_id, expected);
        assert_eq!(page.hits[0].ocr_highlights.len(), 64);
        assert_eq!(
            page.hits[0].preview_text.chars().count(),
            ipc::HISTORY_PREVIEW_CHARS
        );
        query.cursor = page.next_cursor;
        let frame = Frame {
            session_id: SessionId(1),
            request_id: 1,
            message: Message::HistorySearchResults(page),
        };
        let mut bytes = Vec::new();
        frame.write(&mut bytes)?;
        assert!(bytes.len() <= ipc::MAX_FRAME);
        assert_eq!(Frame::read(&bytes[..])?, frame);
    }
    assert!(query.cursor.is_none());
    Ok(())
}

#[test]
fn unusual_format_names_cannot_break_shelf_or_detail_replies()
-> Result<(), Box<dyn std::error::Error>> {
    let root = private_tempdir()?;
    let (events, _replies) = mpsc::sync_channel(2);
    let mut agent = Agent::new(Default::default(), events, root.path().to_owned());
    let mut event = db::NewEvent::new(1, Origin::Clipboard);
    event.source_app.exe = Some("🖼".repeat(400));
    let name = "app.\n".to_owned() + &"图".repeat(400);
    for item in 0..ipc::MAX_FORMATS {
        event.native.push(db::NativeRepresentation {
            platform: "MacOs".into(),
            format_name: if item == 0 {
                name.clone()
            } else {
                "public.utf8-plain-text".into()
            },
            item_order: item as u32,
            transfer_semantics: "Immediate".into(),
            payload: b"keep",
        });
    }
    let id = agent.history()?.insert(&event)?;
    // Stress a full unpaginated response, including repeated native formats.
    let hits = agent.hits([id; ipc::MAX_HITS])?;
    assert_eq!(hits.len(), ipc::MAX_HITS);
    assert!(
        hits.iter()
            .all(|h| h.event_id == id && !h.format_names.is_empty())
    );
    let formats = agent.organize(&ipc::HistoryOrgRequest::GetFormats(id))?;
    let Message::HistoryOrgResponse(ipc::HistoryOrgResponse::Formats(items)) = &formats else {
        panic!()
    };
    assert_eq!(items.len(), ipc::MAX_FORMATS);
    assert!(items[0].format_name.ends_with('…'));
    for message in [formats, Message::ShelfState(hits)] {
        let frame = Frame {
            request_id: 9,
            session_id: SessionId(8),
            message,
        };
        let mut bytes = Vec::new();
        frame.write(&mut bytes)?;
        assert!(bytes.len() <= ipc::MAX_FRAME);
        assert_eq!(Frame::read(&bytes[..])?, frame);
    }
    let stored = agent.history()?.get(id)?.unwrap();
    assert_eq!(stored.native[0].format_name, name);
    assert_eq!(stored.source_app, event.source_app);
    Ok(())
}
