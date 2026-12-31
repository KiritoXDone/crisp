#![forbid(unsafe_code)]

use crisp_core::{Generation, PointI32};
use crisp_document::{AspectPreset, BeautifyPreset};
use crisp_ipc::CaptureCommitAction;
use crisp_ui::{
    editor::{EditorOverlay, Tool, Watermark},
    overlay::Overlay,
};

fn source() -> Overlay {
    let mut d = crisp_ipc::probe::descriptor(Generation(9));
    d.width = 200;
    d.height = 100;
    d.stride = 800;
    d.byte_len = 80_000;
    d.physical_origin = PointI32::default();
    d.color_space = crisp_core::ColorSpaceRef::Srgb;
    let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [125, 211, 51, 255];
    }
    Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap()
}

#[test]
fn decorated_export_only_composes_sanitized_pixels() {
    let mut e = EditorOverlay::from_overlay(source(), vec![]).unwrap();
    e.select_monitor();
    e.set_tool(Tool::RedactBox);
    e.pointer_down(PointI32::default());
    e.pointer_up(PointI32 { x: 199, y: 99 }).unwrap();
    assert!(!e.beautify.spec().enabled);
    e.beautify.preset = Some(BeautifyPreset::Ocean);
    e.beautify.aspect = AspectPreset::Ratio1x1;
    e.beautify.text = "截图".into();
    let mut variants = Vec::new();
    for mark in [Watermark::Off, Watermark::Badge, Watermark::Tiled] {
        e.beautify.watermark = mark;
        let commit = e.export(CaptureCommitAction::CopyImage).unwrap();
        assert_eq!(commit.dto.crop, e.document().canvas());
        let bytes = std::fs::read(commit.dto.sanitized_png_path.as_ref().unwrap()).unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (296, 296));
        assert!(!buf.as_chunks::<4>().0.contains(&[51, 211, 125, 255]));
        // The center of a fully redacted source remains neutral even under white tiled ink.
        let i = 4 * (148 * 296 + 148);
        assert_eq!(buf[i], buf[i + 1]);
        assert_eq!(buf[i], buf[i + 2]);
        variants.push(buf);
    }
    assert_ne!(variants[0], variants[1]);
    assert_ne!(variants[0], variants[2]);
    e.beautify.padding = false;
    e.beautify.rounded = false;
    e.beautify.shadow = false;
    let spec = e.beautify.spec();
    assert_eq!(
        (spec.padding, spec.corner_radius, spec.shadow),
        (0, 0, None)
    );
}

use crisp_ipc::{Message, OcrHighlightDto, PinOpenDto, TranslatedBlockDto};
use crisp_ui::pin::{PinCommand, PinWindowState, Preview};

fn span(x: f64, text: &str) -> OcrHighlightDto {
    OcrHighlightDto {
        x,
        y: 0.1,
        w: 0.3,
        h: 0.2,
        text: text.into(),
        confidence: 0.99,
    }
}

fn pin() -> PinWindowState {
    let image = source();
    let d = EditorOverlay::from_overlay(image.clone(), vec![])
        .unwrap()
        .descriptor();
    PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 31,
            title: "Pin".into(),
            snapshot_desc: Some(d),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(image),
    )
    .unwrap()
}

#[test]
fn pin_selection_translation_edit_and_file_lifetime() {
    let mut pin = pin();
    pin.set_highlights(vec![span(0.1, "One"), span(0.6, "Two")]);
    pin.select_text((0.2, 0.2), (0.2, 0.2));
    assert_eq!(pin.selected_text(), "One");
    pin.select_text((0.8, 0.25), (0.2, 0.2));
    assert_eq!(pin.selected_text(), "One\nTwo");
    pin.set_translation(
        ["One", "```rs", "let x = 1;", "```"]
            .map(|text| TranslatedBlockDto {
                source: text.into(),
                translated: "一".into(),
                x: 0.1,
                y: 0.1,
                w: 0.3,
                h: 0.2,
            })
            .into(),
    );
    assert_eq!(pin.translations().len(), 1);
    assert_eq!(pin.preview(), Preview::InPlace);
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut target = cpui::Offscreen::new_transparent(600., 360., 1.).unwrap();
    for mode in [Preview::InPlace, Preview::SideBySide, Preview::Original] {
        pin.set_preview(mode);
        assert!(ctx.frame(&mut target, &mut pin).drawn);
        assert_eq!(pin.preview(), mode);
    }
    pin.request_reannotation();
    assert_eq!(pin.take_command(), Some(PinCommand::Reannotate));
    let editor = pin.editor().unwrap();
    assert_eq!(Some(editor.descriptor()), pin.descriptor());
    assert_eq!(editor.selection(), Some(editor.document().canvas()));
    let drag = pin.drag_request().unwrap();
    drag.validate().unwrap();
    assert_eq!(drag.mime_type, "image/png");
    pin.close();
    assert!(!drag.file_path.exists());
}

#[test]
fn comparison_wraps_translations_only_on_the_second_image() {
    let mut pin = pin();
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut screen = cpui::Offscreen::new_transparent(600., 360., 1.).unwrap();
    for translated in [
        "First line\nSecond line",
        "A long translation that needs multiple lines",
    ] {
        pin.set_translation(vec![TranslatedBlockDto {
            source: "source".into(),
            translated: translated.into(),
            x: 0.1,
            y: 0.1,
            w: 0.7,
            h: 0.8,
        }]);
        pin.set_preview(Preview::SideBySide);
        ctx.frame(&mut screen, &mut pin);
        let snapshot = screen.snapshot();
        let rows: Vec<_> = snapshot
            .pixels
            .as_chunks::<600>()
            .0
            .iter()
            .filter(|row| row[220..360].contains(&0xfffffefa))
            .collect();
        assert_eq!(rows.len(), 80);
        let has_ink =
            |row: &&[u32; 600]| row[220..360].iter().any(|px| px & 0x00ffffff < 0x00808080);
        assert!(rows[..rows.len() / 2].iter().any(has_ink));
        assert!(rows[rows.len() / 2..].iter().any(has_ink));
        assert!(
            rows.iter()
                .all(|row| row[20..160].iter().all(|&px| px == 0xff33d37d))
        );
    }
}

#[cfg(unix)]
#[test]
fn pin_workspaces_roundtrip() {
    use crisp_ipc::{PinWorkspaceRequest, PinWorkspaceResponse};
    let mut pin = pin();
    let (mut client, mut server) = crisp_ipc::Channel::pair().unwrap();
    for request in [
        PinWorkspaceRequest::Save("demo".into()),
        PinWorkspaceRequest::List,
        PinWorkspaceRequest::Restore("demo".into()),
    ] {
        pin.request_workspace(request.clone());
        let Some(PinCommand::Send(message)) = pin.take_command() else {
            panic!()
        };
        crisp_ipc::Frame {
            message,
            session_id: crisp_core::SessionId(1),
            request_id: 31,
        }
        .write(&mut client)
        .unwrap();
        let frame = crisp_ipc::Frame::read(&mut server).unwrap();
        assert_eq!(frame.message, Message::PinWorkspaceRequest(request.clone()));
        let response = if request == PinWorkspaceRequest::List {
            PinWorkspaceResponse::Workspaces(vec!["demo".into()])
        } else {
            PinWorkspaceResponse::Ack("ok".into())
        };
        frame
            .reply(Message::PinWorkspaceResponse(response))
            .write(&mut server)
            .unwrap();
        let Message::PinWorkspaceResponse(reply) =
            crisp_ipc::Frame::read(&mut client).unwrap().message
        else {
            panic!()
        };
        pin.workspace_response(reply);
    }
    assert_eq!(pin.workspaces(), ["demo"]);
}

use crisp_core::EventId;
use crisp_ipc::{HistoryHitDto, HistoryOriginDto};

fn hit(id: u64) -> HistoryHitDto {
    HistoryHitDto {
        event_id: EventId(id),
        origin: HistoryOriginDto::Capture,
        timestamp_ms: 123,
        source_app: None,
        preview_text: "ocr".into(),
        format_names: vec!["image/png".into()],
        favorite: false,
        pinned: false,
        use_count: 0,
        has_image: true,
        thumbnail_path: None,
        ocr_highlights: vec![span(0.1, "ocr")],
    }
}

#[cfg(unix)]
mod history {
    use super::*;
    use crisp_core::SessionId;
    use crisp_ipc::{
        Channel, FolderDto, FormatDetailDto, Frame, HistoryActionDto, HistoryOrgRequest as R,
        HistoryOrgResponse as S, SnippetDto, TimelineNodeDto,
    };
    use crisp_ui::history_view::{Filter, HistoryView, TRANSFORMS};

    struct Pair {
        agent: Channel,
        client: Channel,
        view: HistoryView,
    }
    impl Pair {
        fn new() -> Self {
            let (agent, client) = Channel::pair().unwrap();
            for c in [&agent, &client] {
                crisp_ipc::set_timeout(c, Some(std::time::Duration::from_secs(2))).unwrap();
            }
            let view = HistoryView::new(&client, SessionId(1)).unwrap();
            let p = Self {
                agent,
                client,
                view,
            };
            assert_eq!(p.read().message, Message::ClipboardStatusRequest);
            assert!(matches!(p.read().message, Message::HistorySearch(_)));
            p
        }
        fn read(&self) -> Frame {
            Frame::read(&self.agent).unwrap()
        }
        fn reply(&mut self, frame: Frame, response: S) {
            frame
                .reply(Message::HistoryOrgResponse(response))
                .write(&self.agent)
                .unwrap();
            self.view
                .handle(Frame::read(&self.client).unwrap())
                .unwrap();
        }
        fn roundtrip(&mut self, request: R, response: S) {
            self.view.organize(request.clone()).unwrap();
            let frame = self.read();
            assert_eq!(frame.message, Message::HistoryOrgRequest(request));
            self.reply(frame, response);
        }
    }

    #[test]
    fn jump_reframes_real_thumbnail_and_late_details_cannot_follow_selection() {
        struct Window(HistoryView, cpui::Rect);
        impl cpui::App for Window {
            fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
                self.0.show(ui).unwrap();
            }
            fn paint(&mut self, _: u32, frame: &mut cpui::Frame<'_>, rect: cpui::Rect) {
                self.1 = rect;
                self.0.draw_preview(frame, rect);
            }
        }
        let png = pin()
            .editor()
            .unwrap()
            .export(CaptureCommitAction::CopyImage)
            .unwrap();
        let mut p = Pair::new();
        let mut first = hit(2);
        first.thumbnail_path = png.dto.sanitized_png_path;
        let mut second = first.clone();
        first.ocr_highlights.clear();
        second.event_id = EventId(3);
        p.view.set_query("ocr".into(), Filter::Semantic).unwrap();
        p.read();
        let search = p.read();
        p.reply(search, S::SemanticHits(vec![first, second]));
        p.view.organize(R::GetTimeline(EventId(2))).unwrap();
        let old = p.read();
        p.view.move_selection(1);
        p.reply(
            old,
            S::Timeline(vec![TimelineNodeDto {
                event_id: EventId(2),
                provenance_parent_id: None,
                origin: HistoryOriginDto::Capture,
                timestamp_ms: 0,
                preview: "old".into(),
            }]),
        );
        assert!(p.view.organization().timeline.is_empty());
        p.view.set_preview_visible(true);
        let mut win = Window(p.view, cpui::Rect::default());
        let mut ctx = cpui::Context::new(cpui::Theme::dark());
        let mut screen = cpui::Offscreen::new(1100., 690., 1.).unwrap();
        ctx.frame(&mut screen, &mut win);
        assert!(screen.snapshot().pixels.contains(&0xff33d37d));
        win.0.jump_ocr(0).unwrap();
        ctx.frame(&mut screen, &mut win);
        assert!(screen.snapshot().pixels.contains(&0xffc93700));

        // A click also zooms an image without OCR, then restores its fit.
        win.0.move_selection(-1);
        ctx.frame(&mut screen, &mut win);
        let area = win.1;
        let count = |screen: &cpui::Offscreen| {
            screen
                .snapshot()
                .pixels
                .iter()
                .filter(|&&p| p == 0xff33d37d)
                .count()
        };
        let fit = count(&screen);
        assert!(fit > 0);
        for zoom in [true, false] {
            ctx.input.pointer = Some((area.x + area.w * 0.5, area.y + area.h * 0.5));
            ctx.input.pressed = true;
            ctx.input.released = true;
            ctx.frame(&mut screen, &mut win);
            ctx.frame(&mut screen, &mut win);
            if zoom {
                assert!(count(&screen) > fit);
            } else {
                assert_eq!(count(&screen), fit);
            }
        }
    }

    #[test]
    fn organization_search_and_inspection_share_the_private_channel() {
        let mut p = Pair::new();
        let event_id = EventId(42);
        let name = String::from("Rust");
        let folder = FolderDto {
            id: 9,
            parent_id: None,
            name: name.clone(),
        };
        p.roundtrip(R::ListFolders, S::Folders(vec![folder.clone()]));
        p.roundtrip(
            R::CreateFolder {
                parent_id: Some(9),
                name: name.clone(),
            },
            S::Folders(vec![
                FolderDto {
                    id: 10,
                    parent_id: Some(9),
                    name: name.clone(),
                },
                folder,
            ]),
        );
        assert_eq!(p.view.organization().tree()[1].0, 1);
        p.roundtrip(R::DeleteFolder(10), S::Folders(vec![]));
        p.view.set_group(Some(9), Some(name.clone())).unwrap();
        assert_eq!(p.read().message, Message::HistorySearchCancel);
        assert!(
            matches!(p.read().message,Message::HistorySearch(q) if q.folder_id==Some(9) && q.tag.as_ref()==Some(&name))
        );
        for request in [
            R::MoveToFolder {
                event_id,
                folder_id: Some(9),
            },
            R::AddTag {
                event_id,
                tag: name.clone(),
            },
            R::RemoveTag {
                event_id,
                tag: name.clone(),
            },
        ] {
            p.roundtrip(request, S::Ack("ok".into()));
            assert_eq!(p.read().message, Message::HistorySearchCancel);
            assert!(matches!(p.read().message, Message::HistorySearch(_)));
        }
        p.roundtrip(
            R::SetSnippet {
                event_id,
                shortcut: name.clone(),
            },
            S::Snippets(vec![SnippetDto {
                event_id,
                shortcut: name.clone(),
                preview: "Hello".into(),
            }]),
        );
        assert_eq!(p.view.organization().snippets[0].shortcut, name);
        p.roundtrip(R::ListSnippets, S::Snippets(vec![]));
        p.roundtrip(R::RemoveSnippet(event_id), S::Snippets(vec![]));
        p.view.set_query("old".into(), Filter::Semantic).unwrap();
        assert_eq!(p.read().message, Message::HistorySearchCancel);
        let old = p.read();
        p.view.set_query("截图".into(), Filter::Semantic).unwrap();
        assert_eq!(p.read().message, Message::HistorySearchCancel);
        let search = p.read();
        assert!(
            matches!(&search.message,Message::HistoryOrgRequest(R::SemanticSearch{query,..}) if query=="截图")
        );
        p.reply(search, S::SemanticHits(vec![hit(42)]));
        p.reply(old, S::SemanticHits(vec![]));
        assert_eq!(p.view.jump_ocr(0).unwrap().text, "ocr");
        assert!(p.view.jump_ocr(1).is_none());
        p.roundtrip(
            R::GetFormats(event_id),
            S::Formats(vec![FormatDetailDto {
                platform: "macOS".into(),
                format_name: "public.png".into(),
                item_order: 0,
                transfer_semantics: "copy".into(),
                byte_len: 1234,
            }]),
        );
        assert_eq!(p.view.organization().formats[0].byte_len, 1234);
        let nodes = ["capture", "edit", "pin", "ocr", "clipboard"]
            .into_iter()
            .enumerate()
            .rev()
            .map(|(i, label)| TimelineNodeDto {
                event_id: EventId(38 + i as u64),
                provenance_parent_id: (i > 0).then_some(EventId(37 + i as u64)),
                origin: HistoryOriginDto::Capture,
                timestamp_ms: 0,
                preview: label.into(),
            })
            .collect();
        p.roundtrip(R::GetTimeline(event_id), S::Timeline(nodes));
        assert_eq!(p.view.organization().timeline[4].preview, "clipboard");
        for (transform, label) in TRANSFORMS {
            p.roundtrip(
                R::ApplyTransform {
                    event_id,
                    transform,
                },
                S::Transformed {
                    event_id,
                    preview: label.into(),
                },
            );
            assert_eq!(p.view.organization().transformed.as_ref().unwrap().1, label);
        }
        p.roundtrip(R::QueueEnqueue(event_id), S::Queue(vec![event_id]));
        assert_eq!(p.view.organization().queue, [event_id]);
        p.roundtrip(R::QueueClear, S::Queue(vec![]));
        p.roundtrip(R::QueueStatus, S::Queue(vec![event_id]));
        p.roundtrip(R::QueuePopNext, S::QueueNext(Some(event_id)));
        assert!(p.view.closed());
        // The next frame must come from the new window, with no second copy.
        p.view = HistoryView::new(&p.client, SessionId(1)).unwrap();
        assert_eq!(p.read().message, Message::ClipboardStatusRequest);
    }

    #[test]
    fn late_queue_reply_cannot_close_a_reopened_window_or_trigger_a_copy() {
        let mut p = Pair::new();
        let event_id = EventId(42);
        let paste = HistoryActionDto::Paste {
            event_id,
            plain_text: false,
        };
        p.view.organize(R::QueuePopNext).unwrap();
        let pop = p.read();
        assert_eq!(pop.message, Message::HistoryOrgRequest(R::QueuePopNext));
        p.view.organize(R::QueuePopNext).unwrap();
        p.view.act(paste).unwrap();
        p.view.close().unwrap();
        assert_eq!(p.read().message, Message::HistorySearchCancel);
        p.view.organize(R::QueuePopNext).unwrap();
        p.view = HistoryView::new(&p.client, SessionId(1)).unwrap();
        assert_eq!(p.read().message, Message::ClipboardStatusRequest);
        assert!(matches!(p.read().message, Message::HistorySearch(_)));
        p.reply(pop, S::QueueNext(Some(event_id)));
        assert!(!p.view.closed());
        p.view.act(paste).unwrap();
        assert_eq!(p.read().message, Message::HistoryAction(paste));
        p.roundtrip(R::QueueStatus, S::Queue(vec![event_id]));
    }
}

use crisp_ui::{
    interactive::{WarmIdle, WindowActivity},
    settings::SettingsView,
    shelf::Shelf,
};
use std::time::{Duration, Instant};

#[test]
fn shelf_stays_below_the_notch_and_waits_for_agent_state() {
    let r = Shelf::placement(cpui::Rect::new(-1600., -240., 1600., 900.), 38.);
    assert_eq!(r.x + r.w / 2., -800.);
    assert!(r.y >= -202.);
    let options = Shelf::options(r, 0.);
    assert!(options.always_on_top && options.nonactivating && !options.focused);
    let mut shelf = Shelf::default();
    assert_eq!(Shelf::add(EventId(1)), Message::ShelfAdd(EventId(1)));
    shelf.set_state(vec![hit(1), hit(2)]);
    assert_eq!(Shelf::remove(EventId(1)), Message::ShelfRemove(EventId(1)));
    assert_eq!(shelf.items().len(), 2);
    shelf.set_state(vec![hit(2)]);
    assert_eq!(shelf.items()[0].event_id, EventId(2));
    assert_eq!(Shelf::clear(), Message::ShelfClear);
    shelf.set_state(vec![]);
    assert!(shelf.items().is_empty());
}

#[test]
fn every_open_window_resets_the_idle_interval() {
    let ttl = Duration::from_secs(25);
    let mut idle = WarmIdle::default();
    let mut now = Instant::now();
    for windows in [
        WindowActivity {
            overlays: 1,
            ..Default::default()
        },
        WindowActivity {
            pins: 1,
            ..Default::default()
        },
        WindowActivity {
            history: true,
            ..Default::default()
        },
        WindowActivity {
            shelf: true,
            ..Default::default()
        },
        WindowActivity {
            draw: true,
            ..Default::default()
        },
        WindowActivity {
            trim_preview: true,
            ..Default::default()
        },
        WindowActivity {
            viewfinder: true,
            ..Default::default()
        },
        WindowActivity {
            hud: true,
            ..Default::default()
        },
        WindowActivity {
            collage: true,
            ..Default::default()
        },
        WindowActivity {
            settings: true,
            ..Default::default()
        },
    ] {
        assert_eq!(
            idle.deadline_for(now, ttl, Default::default()),
            Some(now + ttl)
        );
        now += ttl;
        assert_eq!(idle.deadline_for(now, ttl, windows), None);
    }
    assert_eq!(
        idle.deadline_for(now, ttl, Default::default()),
        Some(now + ttl)
    );
}

#[test]
fn settings_report_capabilities_and_only_confirmed_sync_state() {
    use crisp_core::{Availability::*, PlatformCapabilities};
    use crisp_ipc::{SettingsResponse, SyncControlResponse};
    let c = PlatformCapabilities {
        screen_capture: NeedsPermission,
        fullscreen_overlay: NeedsCompositorIntegration,
        clipboard_monitor: NeedsUserGesture,
        global_hotkeys: Unsupported,
        smart_terminal_paste: Available,
        offline_ocr: Unsupported,
    };
    let mut view = SettingsView::new(c, Duration::from_secs(25));
    assert_eq!(
        view.matrix().map(|(_, a)| a),
        [
            NeedsPermission,
            NeedsCompositorIntegration,
            NeedsUserGesture,
            Unsupported,
            Available,
            Unsupported
        ]
    );
    assert!(view.status.is_none());
    view.handle(Message::SettingsResponse(SettingsResponse::ActionRules(
        vec![crisp_ipc::ActionRuleDto {
            id: "a".into(),
            trigger: "copy".into(),
            match_pattern: "text".into(),
            action: "trim".into(),
            enabled: true,
        }],
    )));
    assert_eq!(view.rules.len(), 1);
    let status = SyncControlResponse::Status {
        enabled: false,
        device_id_hex: "a".repeat(64),
        listen_addr: None,
        paired_count: 0,
        tailscale_available: false,
    };
    view.handle(Message::SyncControlResponse(status.clone()));
    assert_eq!(view.status, Some(status));
}

use crisp_ui::{
    draw_canvas::{DrawCanvas, FADE, TOOLS},
    hud::Hud,
};

#[test]
fn live_ink_history_click_through_fade_and_snapshot() {
    let mut draw = DrawCanvas::default();
    let options = DrawCanvas::options(cpui::Rect::new(-800., 0., 800., 600.));
    assert!(options.nonactivating && options.transparent && options.always_on_top);
    assert_eq!(options.position, Some((-800., 0.)));
    for (tool, _) in TOOLS {
        draw.tool = tool;
        draw.begin((10., 20.));
        draw.extend((100., 60.));
        draw.end();
    }
    assert_eq!(draw.stroke_count(), 8);
    draw.undo();
    assert_eq!(draw.stroke_count(), 7);
    draw.redo();
    assert_eq!(draw.stroke_count(), 8);
    draw.set_click_through(true);
    draw.begin((5., 5.));
    draw.end();
    assert_eq!(draw.stroke_count(), 8);
    draw.tick(Instant::now() + Duration::from_secs(16));
    assert!(!draw.click_through());
    draw.clear();
    draw.redo();
    assert_eq!(draw.stroke_count(), 0);
    draw.fade = true;
    draw.begin((5., 5.));
    draw.end();
    draw.tick(Instant::now() + FADE);
    assert_eq!(draw.stroke_count(), 0);
    draw.quick_snapshot();
    assert_eq!(
        draw.tick(Instant::now() + Duration::from_secs(1)),
        Some(Message::CaptureWithMode(
            crisp_ipc::CaptureMode::FullMonitor
        ))
    );
}

#[test]
fn hud_status_ink_validation_and_single_stop() {
    let status = |active| Message::RecordStatus {
        active,
        frames: 240,
        duration_ms: 4000,
        output_path: None,
    };
    let mut hud = Hud::new(&status(true)).unwrap();
    assert!(hud.options().nonactivating);
    for (tool, _) in TOOLS {
        hud.toggle_ink(tool);
        assert_eq!(hud.ink, Some(tool));
        hud.toggle_ink(tool);
        assert!(hud.ink.is_none());
    }
    assert!(hud.stop(Some(300), Some(200)).is_none());
    assert!(hud.stop(None, Some(4001)).is_none());
    assert_eq!(
        hud.stop(Some(100), Some(3500)),
        Some(Message::RecordStop {
            trim_start_ms: Some(100),
            trim_end_ms: Some(3500)
        })
    );
    assert!(hud.stop(None, None).is_none());
    hud.update(&status(false));
    assert!(!hud.active && !hud.stopping);
    let mut scroll = Hud::new(&Message::ScrollCaptureStatus {
        active: true,
        frames: 5,
        height: 2800,
        output_path: None,
    })
    .unwrap();
    assert_eq!(scroll.stop(None, None), Some(Message::ScrollCaptureStop));
    assert!(scroll.stop(None, None).is_none());
}

#[test]
fn collage_layout_preview_split_and_ipc_export() {
    use crisp_document::{Align, CollageLayout};
    use crisp_ui::collage_view::CollageView;
    let png = pin()
        .editor()
        .unwrap()
        .export(CaptureCommitAction::CopyImage)
        .unwrap();
    let path = png.dto.sanitized_png_path.unwrap();
    let mut item = hit(1);
    item.thumbnail_path = Some(path.clone());
    let mut view = CollageView::from_events(vec![EventId(1)], &[item]);
    view.add_path(path.as_ref()).unwrap();
    for (layout, w, h) in [
        (
            CollageLayout::HorizontalStrip {
                align: Align::Center,
            },
            400,
            100,
        ),
        (
            CollageLayout::VerticalStrip {
                align: Align::Center,
            },
            200,
            200,
        ),
        (
            CollageLayout::Grid {
                columns: 2,
                uniform_cell: true,
            },
            400,
            100,
        ),
        (CollageLayout::BentoHeroLeft, 300, 100),
    ] {
        view.layout = layout;
        let size = view.preview().unwrap().bounds().size;
        assert_eq!((size.width, size.height), (w, h));
    }
    view.gap = 8;
    view.padding = 16;
    view.radius = 8;
    view.backdrop = Some(BeautifyPreset::Sunset);
    let image = view.compose(None).unwrap();
    assert_eq!(image.bounds().size.width, 340);
    let message = view.export_request("out.png".into()).unwrap();
    assert!(
        matches!(&message,Message::CollageExport { paths,layout,.. } if paths.len()==2 && layout.contains("Sunset"))
    );
    let mut control = Vec::new();
    crisp_ipc::Frame {
        message,
        request_id: 2,
        session_id: crisp_core::SessionId(7),
    }
    .write(&mut control)
    .unwrap();
    assert!(control.len() < 1024);
    view.split = Some((3, true));
    let pieces = view.slices().unwrap();
    assert_eq!(pieces[0].bounds().size.width, 67);
    assert_eq!(pieces[2].bounds().size.width, 66);
    assert_eq!(
        view.export_request("out".into()).unwrap(),
        Message::SplitImageRequest {
            input: std::fs::canonicalize(path)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned(),
            slices: 3,
            vertical: true,
            output_dir: "out".into()
        }
    );
    view.split = Some((101, false));
    assert!(view.export_request("out".into()).is_err());
}

#[test]
fn pin_pointer_drag_then_copy_uses_zoomed_image_coordinates() {
    let mut pin = pin();
    pin.set_highlights(vec![span(0.1, "Hello"), span(0.6, "世界")]);
    pin.set_zoom(2.);
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut target = cpui::Offscreen::new_transparent(600., 360., 1.).unwrap();
    ctx.frame(&mut target, &mut pin);
    ctx.input.pointer = Some((80., 40.));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut target, &mut pin);
    assert_eq!(pin.selected_text(), "Hello");
    ctx.input.pointer = Some((280., 40.));
    ctx.frame(&mut target, &mut pin);
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(&mut target, &mut pin);
    assert_eq!(pin.selected_text(), "Hello\n世界");
    ctx.input.push_shortcut(cpui::Shortcut::command('c'));
    assert_eq!(
        ctx.frame(&mut target, &mut pin).clipboard.as_deref(),
        Some("Hello\n世界")
    );
}

#[test]
fn editor_style_panel_consumes_keys_without_committing_the_crop() {
    let mut d = crisp_ipc::probe::descriptor(Generation(5));
    d.width = 900;
    d.height = 520;
    d.stride = 3600;
    d.byte_len = u64::from(d.stride * d.height);
    let pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    let mut editor = EditorOverlay::from_overlay(
        Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap(),
        vec![],
    )
    .unwrap();
    editor.select_monitor();
    let mut ctx = cpui::Context::new(cpui::Theme::dark());
    let mut target = cpui::Offscreen::new(900., 520., 1.).unwrap();
    ctx.frame(&mut target, &mut editor);
    // More → Style → the secondary capsule's options gear.
    for at in [(776., 488.), (670., 323.), (876., 442.)] {
        ctx.input.pointer = Some(at);
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut editor);
    }
    assert!(editor.beautify.open);
    ctx.input.push_key(cpui::Key::Enter);
    ctx.frame(&mut target, &mut editor);
    assert!(!editor.has_outcome());
    ctx.input.push_key(cpui::Key::Escape);
    ctx.frame(&mut target, &mut editor);
    assert!(!editor.beautify.open && !editor.has_outcome());
}
