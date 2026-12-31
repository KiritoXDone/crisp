use super::*;
use crate::{
    collage_view::CollageView,
    pin::{PinCommand, PinWindowState},
};
use cpui::{App, Context, FrameOutput, Key, Offscreen, Theme};
use crisp_core::SessionId;
use crisp_ipc::{
    Frame, Message, PinWorkspaceRequest as Workspace, PinWorkspaceResponse, UiPreferencesDto,
};

#[test]
fn all_window_bindings_fit_in_one_persisted_control_message() {
    let mut prefs = UiPreferencesDto::default();
    for &(scope, ..) in SCOPES {
        let mut defaults = Vec::new();
        for item in list(scope, Locale::ZhCn) {
            if let Some(key) = item.default {
                assert!(
                    !defaults.contains(&key),
                    "duplicate default for {scope}.{}",
                    item.id
                );
                defaults.push(key);
            }
            prefs
                .controls
                .shortcuts
                .push((format!("{scope}.{}", item.id), None));
        }
    }
    // Validation also rejects overlapping stable ids in the same window.
    let frame = Frame {
        request_id: 8,
        session_id: SessionId(1),
        message: Message::UpdateUiPreferences(prefs),
    };
    let mut bytes = vec![];
    frame.write(&mut bytes).unwrap();
    assert_eq!(Frame::read(bytes.as_slice()).unwrap(), frame);
}

#[test]
fn shelf_shortcuts_reorder_text_and_export_images_in_display_order() {
    use crate::shelf::Shelf;
    use crisp_core::EventId;
    use crisp_ipc::{HistoryActionDto, HistoryHitDto, HistoryOriginDto};
    let mut shelf = Shelf::default();
    let items = (1..=3)
        .map(|n| HistoryHitDto {
            event_id: EventId(n),
            origin: HistoryOriginDto::Clipboard,
            timestamp_ms: 0,
            source_app: None,
            preview_text: format!("item {n}"),
            format_names: vec![],
            favorite: false,
            pinned: false,
            use_count: 0,
            has_image: n != 2,
            thumbnail_path: None,
            ocr_highlights: vec![],
        })
        .collect::<Vec<_>>();
    shelf.set_state(items.clone());
    let mut s = Window::new(
        (shelf, Vec::new()),
        &[
            ("shelf.next", "f1"),
            ("shelf.prev", "f2"),
            ("shelf.move-right", "f3"),
            ("shelf.move-left", "f4"),
            ("shelf.copy", "f5"),
            ("shelf.collage", "f6"),
            ("shelf.select-all", "f7"),
        ],
        |(shelf, messages), ui, controls| {
            let keys = Keys::new(ui, controls, "shelf");
            messages.extend(shelf.with_keys(ui, keys));
        },
    );
    s.press(Key::F1);
    s.press(Key::F1);
    s.press(Key::F4);
    s.app.view.0.set_state(items);
    assert_eq!(s.app.view.0.items()[0].event_id, EventId(2));
    s.press(Key::F5);
    assert_eq!(
        s.app.view.1.pop(),
        Some(Message::HistoryAction(HistoryActionDto::Copy {
            event_id: EventId(2)
        }))
    );
    s.press(Key::F6);
    assert!(s.app.view.1.is_empty());
    s.press(Key::F1);
    s.press(Key::F3);
    s.press(Key::F2);
    s.press(Key::F5);
    assert_eq!(
        s.app.view.1.pop(),
        Some(Message::HistoryAction(HistoryActionDto::Copy {
            event_id: EventId(3)
        }))
    );
    s.press(Key::F7);
    s.press(Key::F4);
    s.press(Key::F6);
    assert_eq!(
        s.app.view.1.pop(),
        Some(Message::CollageOpen(vec![EventId(3), EventId(1)]))
    );
    assert!(s.app.view.1.is_empty());
}

struct Bound<V> {
    view: V,
    controls: UiControlsDto,
    show: fn(&mut V, &mut Ui<'_>, &UiControlsDto),
}

impl<V: 'static> App for Bound<V> {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        crate::i18n::apply_language(ui, crisp_ipc::UiLanguageDto::En);
        (self.show)(&mut self.view, ui, &self.controls);
    }
}

struct Window<V> {
    ctx: Context,
    screen: Offscreen,
    app: Bound<V>,
}

impl<V: 'static> Window<V> {
    fn new(
        view: V,
        bindings: &[(&str, &str)],
        show: fn(&mut V, &mut Ui<'_>, &UiControlsDto),
    ) -> Self {
        let controls = UiControlsDto {
            shortcuts: bindings
                .iter()
                .map(|&(id, chord)| (id.into(), Some(chord.into())))
                .collect(),
            ..Default::default()
        };
        let mut window = Self {
            ctx: Context::new(Theme::light()),
            screen: Offscreen::new(920., 640., 1.).unwrap(),
            app: Bound {
                view,
                controls,
                show,
            },
        };
        window.frame();
        window
    }
    fn frame(&mut self) -> FrameOutput {
        self.ctx.frame(&mut self.screen, &mut self.app)
    }
    fn press(&mut self, key: Key) -> FrameOutput {
        self.ctx.input.push_shortcut(Shortcut::new(key));
        self.frame()
    }
    fn click(&mut self, label: &str) {
        let rect = self
            .ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(_, n)| {
                (n.label() == Some(label) || n.value() == Some(label))
                    .then(|| n.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("missing button {label}"));
        self.ctx.input.pointer = Some((
            ((rect.x0 + rect.x1) / 2.) as f32,
            ((rect.y0 + rect.y1) / 2.) as f32,
        ));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.frame();
        self.frame();
    }
}

#[test]
fn a_workspace_shortcut_prompts_for_a_name_and_reuses_the_selected_workspace() {
    let pin = PinWindowState::new(
        crisp_ipc::PinOpenDto {
            pin_id: 11,
            title: String::new(),
            snapshot_desc: None,
            text_snippet: Some("example".into()),
            qr_payloads: vec![],
        },
        None,
    )
    .unwrap();
    let mut s = Window::new(
        pin,
        &[
            ("pin.workspace-save", "f6"),
            ("pin.workspace-list", "f7"),
            ("pin.workspace-restore", "f8"),
            ("pin.close", "f9"),
        ],
        |pin, ui, controls| {
            {
                let keys = Keys::new(ui, controls, "pin");
                pin.declare(ui, 0, keys)
            };
        },
    );
    let action = |req| Some(PinCommand::Send(Message::PinWorkspaceRequest(req)));
    s.ctx.set_window_focused(false);
    s.press(Key::F7);
    assert!(s.app.view.take_command().is_none());
    s.ctx.set_window_focused(true);
    s.press(Key::F6);
    assert!(s.app.view.take_command().is_none());
    assert!(s.frame().ime);
    s.ctx.input.preedit = "设计".into();
    s.press(Key::F6);
    assert!(s.app.view.take_command().is_none());
    s.ctx.input.preedit.clear();
    s.ctx.input.text = "  设计稿  ".into();
    s.frame();
    assert!(!s.press(Key::F9).close_window);
    s.ctx.input.push_key(Key::Enter);
    s.frame();
    assert_eq!(
        s.app.view.take_command(),
        action(Workspace::Save("设计稿".into()))
    );
    s.press(Key::F7);
    assert_eq!(s.app.view.take_command(), action(Workspace::List));
    s.app
        .view
        .workspace_response(PinWorkspaceResponse::Workspaces(vec!["Review".into()]));
    s.frame();
    s.click("Review");
    s.press(Key::F8);
    assert_eq!(
        s.app.view.take_command(),
        action(Workspace::Restore("Review".into()))
    );
    s.frame();
    assert!(s.app.view.take_command().is_none());
}

#[test]
fn collage_removes_only_the_chosen_file_and_never_the_next_one_on_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let mut collage = CollageView::default();
    let mut paths = vec![];
    for width in [4, 6, 8] {
        let path = dir.path().join(format!("{width}.png"));
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(file, width, 4);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![0xff; width as usize * 16])
            .unwrap();
        collage.add_path(&path).unwrap();
        paths.push(path.canonicalize().unwrap().to_str().unwrap().to_owned());
    }
    let mut s = Window::new(
        collage,
        &[
            ("collage.prev", "f5"),
            ("collage.next", "f6"),
            ("collage.remove", "f7"),
            ("collage.split", "f8"),
            ("collage.vertical-cuts", "f9"),
        ],
        |view, ui, controls| {
            {
                let keys = Keys::new(ui, controls, "collage");
                view.with_keys(ui, 0, keys)
            };
        },
    );
    let export_paths = |studio: &CollageView| {
        let file = dir.path().join("out.png").to_str().unwrap().to_owned();
        let Message::CollageExport { paths, .. } = studio.export_request(file).unwrap() else {
            panic!()
        };
        paths
    };
    s.press(Key::F7);
    assert_eq!(export_paths(&s.app.view), paths);
    s.click("1 · 4 × 4");
    s.press(Key::F6);
    s.press(Key::F7);
    s.press(Key::F7);
    assert_eq!(
        export_paths(&s.app.view),
        [paths[0].clone(), paths[2].clone()]
    );
    s.press(Key::F5);
    s.press(Key::F7);
    assert_eq!(export_paths(&s.app.view), paths[..1]);
    s.press(Key::F8);
    s.press(Key::F9);
    assert_eq!(s.app.view.split, Some((2, true)));
}

#[test]
fn first_translation_in_a_pin_keeps_the_original_input_and_escape_only_cancels() {
    use crisp_ipc::{FirstTranslationChoice, OcrHighlightDto, PinOpenDto, TranslationInputDto};
    let input = TranslationInputDto {
        spans: vec![OcrHighlightDto {
            text: "selected text".into(),
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
            confidence: 1.,
        }],
        target_lang: "zh".into(),
        side_by_side: true,
    };
    for (width, height) in [(300., 160.), (420., 250.), (920., 640.)] {
        let pin = PinWindowState::new(
            PinOpenDto {
                pin_id: 12,
                title: String::new(),
                snapshot_desc: None,
                text_snippet: Some("example".into()),
                qr_payloads: vec![],
            },
            None,
        )
        .unwrap();
        let mut s = Window::new(pin, &[], |pin, ui, controls| {
            let keys = Keys::new(ui, controls, "pin");
            pin.declare(ui, 0, keys);
        });
        s.screen = Offscreen::new(width, height, 1.).unwrap();
        for (label, choice) in [
            ("", None),
            ("Cancel", None),
            ("Always offline", Some(FirstTranslationChoice::Offline)),
            ("Use Bilibili", Some(FirstTranslationChoice::Bilibili)),
        ] {
            s.app
                .view
                .prompt_translation(crate::vision_prompt::TranslationPrompt::service(
                    input.clone(),
                ));
            s.frame();
            s.frame();
            assert!(s.app.view.take_command().is_none());
            if label.is_empty() {
                s.press(Key::Escape);
                s.frame();
            } else {
                s.click(label);
            }
            if let Some(choice) = choice {
                assert!(
                    matches!(
                        s.app.view.take_command(), Some(PinCommand::Send(Message::TranslateFirst { input: request, choice: sent }))
                        if request == input && sent == choice
                    ),
                    "{label} at {width} × {height}"
                );
            }
            assert!(s.app.view.take_command().is_none());
            assert!(s.app.view.is_open());
            assert!(
                !s.ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("Use Bilibili"))
            );
        }
    }
}

#[test]
fn pin_scopes_text_selection_translation_and_quick_annotation_to_the_focused_image() {
    use crisp_ipc::{OcrHighlightDto, PinOpenDto, TranslatedBlockDto};
    let mut desc = crisp_ipc::probe::descriptor(crisp_core::Generation(4));
    desc.width = 320;
    desc.height = 160;
    desc.stride = 1280;
    desc.byte_len = u64::from(desc.stride * desc.height);
    let image = crate::overlay::Overlay::fixture_for(desc).unwrap();
    let mut pin = PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 12,
            title: String::new(),
            snapshot_desc: Some(desc),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(image),
    )
    .unwrap();
    let line = |text: &str, y| OcrHighlightDto {
        text: text.into(),
        x: 0.,
        y,
        w: 1.,
        h: 0.2,
        confidence: 0.93,
    };
    pin.set_highlights(vec![line("selected", 0.), line("other", 0.65)]);
    pin.select_text((0., 0.), (0.1, 0.1));
    let mut s = Window::new(
        pin,
        &[
            ("pin.translate-selection", "f6"),
            ("pin.clear-selection", "f7"),
            ("pin.original", "f8"),
            ("pin.in-place", "f9"),
            ("pin.mosaic", "f10"),
        ],
        |pin, ui, controls| {
            let keys = Keys::new(ui, controls, "pin");
            pin.declare(ui, 0, keys)
        },
    );
    s.press(Key::F6);
    assert!(
        matches!(s.app.view.take_command(),Some(PinCommand::Send(Message::TranslateRequest{spans,..})) if spans==[line("selected",0.)])
    );
    s.press(Key::F7);
    s.press(Key::F6);
    assert!(s.app.view.take_command().is_none());
    s.app.view.set_translation(vec![TranslatedBlockDto {
        source: "selected".into(),
        translated: "已选中".into(),
        x: 0.,
        y: 0.,
        w: 1.,
        h: 0.2,
    }]);
    s.press(Key::F8);
    assert_eq!(s.app.view.preview(), crate::pin::Preview::Original);
    s.press(Key::F9);
    assert_eq!(s.app.view.preview(), crate::pin::Preview::InPlace);
    s.press(Key::F10);
    assert!(s.app.view.is_annotating());
}

#[cfg(unix)]
#[test]
fn history_fallback_shortcuts_retry_the_query_only_after_no_matches() {
    use crate::history_view::{Filter, HistoryView};
    use crisp_ipc::{Channel, HistoryOrgRequest, HistorySearchResultsDto};
    let (agent, client) = Channel::pair().unwrap();
    crisp_ipc::set_timeout(&agent, Some(std::time::Duration::from_secs(1))).unwrap();
    let read = || Frame::read(&agent).unwrap();
    let history = HistoryView::new(&client, SessionId(1)).unwrap();
    assert_eq!(read().message, Message::ClipboardStatusRequest);
    let empty = Message::HistorySearchResults(HistorySearchResultsDto {
        hits: vec![],
        total_events: 0,
        next_cursor: None,
        paused: false,
    });
    let mut s = Window::new(
        history,
        &[("history.substring", "f5"), ("history.semantic", "f6")],
        |history, ui, controls| history.show_with_tag(ui, 0, controls).unwrap(),
    );
    s.app.view.handle(read().reply(empty.clone())).unwrap();
    s.press(Key::F6);
    for key in [Key::F5, Key::F6] {
        s.app.view.set_query("文档".into(), Filter::All).unwrap();
        let search = read();
        assert!(
            matches!(&search.message, Message::HistorySearch(q) if !q.substring && q.query == "文档")
        );
        s.press(key);
        s.app.view.handle(search.reply(empty.clone())).unwrap();
        s.frame();
        s.press(key);
        let retry = read();
        if key == Key::F5 {
            assert!(
                matches!(&retry.message, Message::HistorySearch(q) if q.substring && q.query == "文档")
            );
            s.app.view.handle(retry.reply(empty.clone())).unwrap();
        } else {
            assert!(
                matches!(retry.message, Message::HistoryOrgRequest(HistoryOrgRequest::SemanticSearch{query,..}) if query == "文档")
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn history_shortcuts_use_the_current_entry_and_honor_snippet_rebinding() {
    use crate::history_view::HistoryView;
    use crisp_core::EventId;
    use crisp_ipc::{
        Channel, HistoryActionDto as Action, HistoryHitDto, HistoryOrgRequest as Request,
        HistoryOrgResponse as Reply, HistoryOriginDto, HistorySearchResultsDto, SnippetDto,
    };
    let (agent, client) = Channel::pair().unwrap();
    crisp_ipc::set_timeout(&agent, Some(std::time::Duration::from_secs(1))).unwrap();
    let read = || Frame::read(&agent).unwrap();
    let mut view = HistoryView::new(&client, SessionId(1)).unwrap();
    assert_eq!(read().message, Message::ClipboardStatusRequest);
    let search = read();
    let event_id = EventId(58);
    let hit = HistoryHitDto {
        event_id,
        origin: HistoryOriginDto::Clipboard,
        timestamp_ms: 1,
        source_app: None,
        preview_text: "#123456ab".into(),
        format_names: vec!["public.text".into()],
        favorite: false,
        pinned: false,
        use_count: 0,
        has_image: false,
        thumbnail_path: None,
        ocr_highlights: vec![],
    };
    view.handle(
        search.reply(Message::HistorySearchResults(HistorySearchResultsDto {
            hits: vec![hit],
            total_events: 1,
            next_cursor: None,
            paused: false,
        })),
    )
    .unwrap();
    let mut s = Window::new(
        view,
        &[
            ("history.hex", "f5"),
            ("history.tag-add", "f6"),
            ("history.snippets", "f7"),
            ("history.paste", "f8"),
            ("history.snippet-remove", "f9"),
            ("history.secondary", "f10"),
            ("history.preview", "f11"),
        ],
        |history, ui, controls| history.show_with_tag(ui, 0, controls).unwrap(),
    );
    let has = |s: &Window<HistoryView>, label: &str| {
        s.ctx
            .accessibility()
            .nodes
            .into_iter()
            .any(|(_, node)| node.label() == Some(label))
    };
    s.click("#123456ab");
    s.press(Key::Space);
    s.frame();
    assert!(!has(&s, "Hide preview"));
    s.press(Key::F11);
    s.frame();
    assert!(has(&s, "Hide preview"));
    s.press(Key::F11);
    s.frame();
    assert!(!has(&s, "Hide preview"));
    assert_eq!(s.press(Key::F5).clipboard.as_deref(), Some("#123456AB"));
    s.press(Key::F6);
    assert!(s.frame().ime);
    for _ in 0..3 {
        assert!(matches!(read().message, Message::HistoryOrgRequest(_)));
    }
    assert!(has(&s, "Copy & close F8") && !has(&s, "Copy RGB"));
    let menu_hint = |s: &Window<HistoryView>| {
        s.ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(_, n)| {
                (n.label() == Some("Copy RGB")).then(|| n.keyboard_shortcut().map(str::to_owned))
            })
            .unwrap()
    };
    s.click("More actions");
    assert_eq!(menu_hint(&s).as_deref(), Some("F10"));
    s.app.controls.hide_key_hints = true;
    s.frame();
    assert!(has(&s, "Copy & close") && menu_hint(&s).is_none());
    s.ctx.input.push_key(Key::Escape);
    s.frame();
    s.frame();
    assert!(!has(&s, "Copy RGB"));
    s.app.controls.hide_key_hints = false;
    s.press(Key::F6);
    assert!(s.frame().ime);
    s.ctx.input.text = "待整理".into();
    s.frame();
    s.ctx.input.preedit = "拼音".into();
    s.press(Key::F6);
    s.ctx.input.preedit.clear();
    s.press(Key::F6);
    assert_eq!(
        read().message,
        Message::HistoryOrgRequest(Request::AddTag {
            event_id,
            tag: "待整理".into()
        })
    );
    s.press(Key::F7);
    let snippets = read();
    assert_eq!(
        snippets.message,
        Message::HistoryOrgRequest(Request::ListSnippets)
    );
    let selected = EventId(59);
    s.app
        .view
        .handle(
            snippets.reply(Message::HistoryOrgResponse(Reply::Snippets(vec![
                SnippetDto {
                    event_id,
                    shortcut: "first".into(),
                    preview: "First".into(),
                },
                SnippetDto {
                    event_id: selected,
                    shortcut: "second".into(),
                    preview: "Second".into(),
                },
            ]))),
        )
        .unwrap();
    s.frame();
    s.ctx.input.push_key(Key::Down);
    s.frame();
    assert!(has(&s, "Copy & close F8") && !has(&s, "Copy & close ↵"));
    s.ctx.input.push_key(Key::Enter);
    s.frame();
    // The old Enter binding must not have copied or closed the window.
    s.press(Key::F9);
    assert_eq!(
        read().message,
        Message::HistoryOrgRequest(Request::RemoveSnippet(selected))
    );
    s.press(Key::F8);
    assert_eq!(
        read().message,
        Message::HistoryAction(Action::Paste {
            event_id: selected,
            plain_text: false
        })
    );
}

#[test]
fn command_hint_shows_the_first_complete_sequence_even_with_a_single_stroke_alias() {
    let mut controls = UiControlsDto::default();
    controls
        .shortcuts
        .push(("history.search".into(), Some("mod-k mod-s || f7".into())));
    let hint = binding(&controls, "history", "search", Some(Shortcut::command('f')));
    assert_eq!(
        hint,
        Some(Chord(Shortcut::command('k'), Some(Shortcut::command('s'))))
    );
}

#[test]
fn window_chords_respect_shared_prefixes_ime_timeout_and_aliases() {
    let mut window = Window::new(
        Vec::<String>::new(),
        &[
            ("shelf.copy", "f7 || mod-k mod-c"),
            ("shelf.next", "mod-k mod-n"),
            ("draw.clear", "f8"),
        ],
        |out, ui, controls| {
            let keys = Keys::new(ui, controls, "shelf");
            if let Some(command) = keys.command {
                out.push(command.to_owned());
            }
        },
    );
    let time = std::time::Instant::now();
    window.ctx.input.time = Some(time);
    window.press(Key::F7);
    assert_eq!(window.app.view, ["copy"]);
    window.app.view.clear();
    let press = |w: &mut Window<Vec<String>>, c| {
        w.ctx.input.push_shortcut(Shortcut::command(c));
        w.frame();
    };
    press(&mut window, 'k');
    window.frame();
    assert!(window.app.view.is_empty());
    press(&mut window, 'n');
    press(&mut window, 'k');
    press(&mut window, 'c');
    assert_eq!(window.app.view, ["next", "copy"]);
    window.app.view.clear();
    press(&mut window, 'k');
    window.ctx.input.time = Some(time + CHORD_TIMEOUT);
    press(&mut window, 'c');
    press(&mut window, 'k');
    window.ctx.input.preedit = "测试".into();
    window.frame();
    window.ctx.input.preedit.clear();
    press(&mut window, 'n');
    press(&mut window, 'k');
    window.ctx.input.pressed = true;
    window.frame();
    press(&mut window, 'c');
    window.press(Key::F8);
    assert!(window.app.view.is_empty());
}

#[cfg(feature = "vision")]
mod pack_setup;
