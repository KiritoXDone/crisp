#![forbid(unsafe_code)]
use cpui::{Context, Offscreen, Theme};
use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::{AnnotationDocument, Quality, Snapshot, render_frame};
use crisp_ipc::{Message, OcrHighlightDto, PinOpenDto, QrDto};
use crisp_ui::{interactive::WarmIdle, pin::PinWindowState};
use std::time::{Duration, Instant};

fn codes() -> Vec<QrDto> {
    [
        ("URL", "https://example.test"),
        ("Wi-Fi", "WIFI:S:Guest;T:nopass;;"),
    ]
    .map(|(kind, raw)| QrDto {
        kind: kind.into(),
        summary: kind.into(),
        raw: raw.into(),
        x: 0.1,
        y: if kind == "URL" { 0.1 } else { 0.6 },
        w: 0.25,
        h: 0.25,
    })
    .into()
}

fn highlight() -> OcrHighlightDto {
    OcrHighlightDto {
        text: "截图文字".into(),
        x: 0.4,
        y: 0.3,
        w: 0.4,
        h: 0.1,
        confidence: 0.96,
    }
}

#[test]
fn frameless_pin_state_clamps_and_releases_once() {
    let mut pin = PinWindowState::new(
        PinOpenDto {
            pin_id: 52,
            title: "Color".into(),
            snapshot_desc: None,
            text_snippet: Some("#FF00AA".into()),
            qr_payloads: codes(),
        },
        None,
    )
    .unwrap();
    pin.set_zoom(10.);
    pin.set_opacity(-1.);
    assert_eq!((pin.zoom(), pin.opacity()), (4., 0.25));
    pin.set_zoom(0.01);
    pin.set_opacity(1.25);
    assert_eq!((pin.zoom(), pin.opacity()), (0.25, 1.));
    pin.set_click_through(true);
    let opts = pin.options();
    assert!(opts.always_on_top && opts.nonactivating && !opts.decorations && !opts.focused);
    assert!(opts.click_through && pin.click_through());
    pin.set_click_through(false);
    assert!(!pin.options().click_through);
    assert_eq!(pin.qr_pills(), codes());
    let mut ctx = Context::new(Theme::dark());
    let mut screen = Offscreen::new_transparent(480., 240., 1.).unwrap();
    assert!(ctx.frame(&mut screen, &mut pin).drawn);
    assert_eq!(pin.close(), Some(Message::PinClose(52)));
    assert_eq!(pin.close(), None);
    assert!(!pin.is_open());
    assert!(pin.qr_pills().is_empty());
}

#[test]
fn image_pin_handles_zoom_opacity_ocr_and_multiple_codes() {
    let bounds = RectI32 {
        origin: PointI32::default(),
        size: SizeU32 {
            width: 240,
            height: 120,
        },
    };
    let mut pixels = memmap2::MmapMut::map_anon(240 * 120 * 4).unwrap();
    for p in pixels.as_chunks_mut::<4>().0.iter_mut() {
        *p = [10, 20, 230, 255];
    }
    let source = Snapshot::new(
        bounds,
        960,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        1,
        &pixels,
    )
    .unwrap();
    let doc = AnnotationDocument::new(bounds).unwrap();
    let image = render_frame(&doc, source, Quality::Full).unwrap();
    let mut pin = PinWindowState::from_image(9, "Preview".into(), image, codes());
    pin.set_highlights(vec![highlight()]);
    assert_eq!(pin.highlights(), [highlight()]);
    let mut screen = Offscreen::new_transparent(500., 340., 1.).unwrap();
    let mut ctx = Context::new(Theme::dark());
    for factor in [1., 2., 0.5, 4.] {
        pin.set_zoom(factor);
        assert!(ctx.frame(&mut screen, &mut pin).drawn);
        assert!(screen.snapshot().pixels.contains(&0xffe6140a));
    }
    pin.set_opacity(0.5);
    ctx.frame(&mut screen, &mut pin);
    assert!(!screen.snapshot().pixels.contains(&0xffe6140a));
    assert_eq!(pin.close(), Some(Message::PinClose(9)));
    assert!(pin.highlights().is_empty());
}

#[test]
fn idle_deadline_only_begins_when_the_last_window_closes() {
    let mut idle = WarmIdle::default();
    let start = Instant::now();
    let ttl = Duration::from_secs(25);
    assert_eq!(idle.deadline(start, ttl, 0, 0, false), Some(start + ttl));
    for (a, b, c) in [(2, 1, true), (1, 0, false), (0, 0, true), (0, 1, false)] {
        assert_eq!(idle.deadline(start + ttl, ttl, a, b, c), None);
    }
    let closed = start + ttl * 3;
    assert_eq!(idle.deadline(closed, ttl, 0, 0, false), Some(closed + ttl));
    assert_eq!(
        idle.deadline(closed + ttl, ttl, 0, 0, false),
        Some(closed + ttl)
    );
}

#[cfg(unix)]
mod history {
    use super::*;
    use cpui::{App, Key, Ui};
    use crisp_core::{ClipboardProjectionMode, EventId, SessionId};
    use crisp_ipc::{
        Channel, ClipboardStatusDto, Frame, HistoryActionDto as Action, HistoryActionResultDto,
        HistoryCursorDto, HistoryHitDto, HistoryOriginDto, HistorySearchResultsDto,
    };
    use crisp_ui::history_view::{Filter, HistoryView};

    const SESSION: SessionId = SessionId(72);
    struct Window(HistoryView);
    impl App for Window {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.0.show(ui).unwrap();
        }
    }

    fn receive(agent: &Channel) -> Frame {
        let frame = Frame::read(agent).unwrap();
        assert_eq!(frame.session_id, SESSION);
        frame
    }

    fn reply(
        agent: &Channel,
        client: &Channel,
        view: &mut HistoryView,
        request: &Frame,
        message: Message,
    ) {
        request.reply(message).write(agent).unwrap();
        view.handle(receive(client)).unwrap();
    }

    fn page(id: u64, next_cursor: Option<HistoryCursorDto>) -> Message {
        Message::HistorySearchResults(HistorySearchResultsDto {
            hits: vec![HistoryHitDto {
                event_id: EventId(id),
                origin: HistoryOriginDto::Capture,
                timestamp_ms: 10,
                source_app: Some("Editor".into()),
                preview_text: format!("微信截图 {id}\nSecond line"),
                format_names: vec!["public.png".into(), "public.utf8-plain-text".into()],
                favorite: false,
                pinned: false,
                use_count: 1,
                has_image: true,
                thumbnail_path: None,
                ocr_highlights: vec![highlight()],
            }],
            next_cursor,
            paused: false,
            total_events: 2,
        })
    }

    fn action(
        agent: &Channel,
        client: &Channel,
        view: &mut HistoryView,
        expected: Action,
        paused: bool,
    ) {
        let frame = receive(agent);
        assert_eq!(frame.message, Message::HistoryAction(expected));
        reply(
            agent,
            client,
            view,
            &frame,
            Message::HistoryActionResult(HistoryActionResultDto {
                ok: true,
                paused,
                message: "Done".into(),
            }),
        );
    }

    fn open() -> (Channel, Channel, HistoryView, Frame) {
        let (agent, client) = Channel::pair().unwrap();
        for c in [&agent, &client] {
            crisp_ipc::set_timeout(c, Some(Duration::from_secs(2))).unwrap();
        }
        let mut view = HistoryView::new(&client, SESSION).unwrap();
        let status = receive(&agent);
        assert_eq!(status.message, Message::ClipboardStatusRequest);
        reply(
            &agent,
            &client,
            &mut view,
            &status,
            Message::ClipboardStatusResponse(ClipboardStatusDto {
                total_events: 2,
                paused: true,
                smart_paste_owned: false,
                projection: ClipboardProjectionMode::ImageOnly,
                last_app: None,
            }),
        );
        assert!(view.paused());
        let initial = receive(&agent);
        assert!(
            matches!(&initial.message,Message::HistorySearch(s) if s.query.is_empty() && s.cursor.is_none())
        );
        (agent, client, view, initial)
    }

    #[test]
    fn cjk_search_ignores_cancelled_pages_and_uses_exact_keyset() {
        let (agent, client, mut view, initial) = open();
        view.set_query("微信截图".into(), Filter::Favorites)
            .unwrap();
        assert_eq!(receive(&agent), initial.reply(Message::HistorySearchCancel));
        let search = receive(&agent);
        assert!(
            matches!(&search.message,Message::HistorySearch(s) if s.query=="微信截图" && s.favorites_only && !s.substring)
        );
        let cursor = HistoryCursorDto {
            quality: 12,
            uses: 5,
            recency: 123,
            id: EventId(9),
        };
        reply(&agent, &client, &mut view, &search, page(9, Some(cursor)));
        reply(&agent, &client, &mut view, &initial, page(1, None));
        assert_eq!(view.next_cursor(), Some(cursor));
        assert_eq!(view.selected().unwrap().event_id, EventId(9));
        assert_eq!(view.selected().unwrap().ocr_highlights, [highlight()]);
        assert_eq!(view.selected().unwrap().format_names.len(), 2);
        view.load_more().unwrap();
        let more = receive(&agent);
        assert!(
            matches!(&more.message,Message::HistorySearch(s) if s.cursor==Some(cursor) && s.query=="微信截图" && s.favorites_only)
        );
        reply(&agent, &client, &mut view, &more, page(8, None));
        assert_eq!(view.hits().len(), 2);
        let mut win = Window(view);
        let mut ctx = Context::new(Theme::dark());
        let mut target = Offscreen::new(920., 590., 1.).unwrap();
        ctx.frame(&mut target, &mut win);
        ctx.input.push_key(Key::Down);
        ctx.frame(&mut target, &mut win);
        assert_eq!(win.0.selected().unwrap().event_id, EventId(8));
        win.0
            .act(Action::CopyPath {
                event_id: EventId(8),
            })
            .unwrap();
        action(
            &agent,
            &client,
            &mut win.0,
            Action::CopyPath {
                event_id: EventId(8),
            },
            false,
        );
        win.0.act(Action::SetPaused(true)).unwrap();
        action(&agent, &client, &mut win.0, Action::SetPaused(true), true);
        assert!(win.0.paused());
        win.0.act(Action::SetPaused(false)).unwrap();
        action(&agent, &client, &mut win.0, Action::SetPaused(false), false);
        assert!(!win.0.paused());
        win.0.set_query("OCR".into(), Filter::Substring).unwrap();
        let search = receive(&agent);
        assert!(
            matches!(&search.message,Message::HistorySearch(s) if s.substring && !s.favorites_only && s.cursor.is_none())
        );
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut win);
        assert!(!win.0.closed());
        assert_eq!(receive(&agent), search.reply(Message::HistorySearchCancel));
        let cleared = receive(&agent);
        assert!(
            matches!(&cleared.message, Message::HistorySearch(q) if q.query.is_empty() && !q.substring)
        );
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut win);
        assert!(win.0.closed());
        assert_eq!(receive(&agent), cleared.reply(Message::HistorySearchCancel));
    }

    #[test]
    fn enter_and_shift_enter_send_distinct_paste_actions_over_the_channel() {
        for plain_text in [false, true] {
            let (agent, client, mut view, initial) = open();
            let Message::HistorySearchResults(mut text) = page(41, None) else {
                unreachable!()
            };
            text.hits[0].has_image = false;
            text.hits[0].ocr_highlights.clear();
            reply(
                &agent,
                &client,
                &mut view,
                &initial,
                Message::HistorySearchResults(text),
            );
            let mut win = Window(view);
            let mut ctx = Context::new(Theme::dark());
            let mut target = Offscreen::new(920., 590., 1.).unwrap();
            ctx.frame(&mut target, &mut win);
            ctx.input.shift = plain_text;
            ctx.input.push_key(Key::Enter);
            ctx.frame(&mut target, &mut win);
            action(
                &agent,
                &client,
                &mut win.0,
                Action::Paste {
                    event_id: EventId(41),
                    plain_text,
                },
                false,
            );
            assert!(win.0.closed());
        }
    }
}
