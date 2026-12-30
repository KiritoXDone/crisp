//! Optional second view of the clipboard window. Keep the live list, query
//! and selection in place while browsing a separate, chronological snapshot.
use super::*;
use crisp_ipc::{HotkeyActionDto as Tool, UiControlsDto};

struct Capture {
    id: EventId,
    timestamp: i64,
    source: String,
    image: Option<cpui::Bitmap>,
}

#[derive(Default)]
pub(super) struct Launcher {
    gallery: bool,
    bindings_request: Option<u64>,
    bindings: Vec<crisp_ipc::HotkeyBindingDto>,
    loading: Option<u64>,
    captures: Vec<Capture>,
    selected: Option<EventId>,
    pending: Option<u64>,
    failed: bool,
}

impl HistoryView {
    pub(super) fn open_launcher(&mut self) -> io::Result<()> {
        self.launcher = Some(Launcher {
            bindings_request: Some(self.send(Message::HotkeysRequest)?),
            ..Default::default()
        });
        Ok(())
    }

    pub(crate) fn leave_launcher(&mut self) {
        if self.launcher.take().is_some() {
            self.reveal = true;
        }
    }

    pub(super) fn request_recents(&mut self) -> io::Result<()> {
        let Some(view) = self.launcher.as_mut().filter(|view| view.gallery) else {
            return Ok(());
        };
        let id = Self::next_id();
        view.loading = Some(id);
        view.failed = false;
        self.write(id, Message::RecentCaptures)
    }

    pub(crate) fn launcher_bindings(&mut self, keys: &crisp_ipc::HotkeysStateDto) {
        if let Some(view) = &mut self.launcher {
            view.bindings_request = None;
            view.bindings.clone_from(&keys.bindings);
        }
    }

    pub(crate) fn launcher_reply(&mut self, id: u64, message: &Message) -> bool {
        let Some(view) = &mut self.launcher else {
            return false;
        };
        if view.bindings_request == Some(id) {
            view.bindings_request = None;
            if let Message::HotkeysState(keys) = message {
                view.bindings.clone_from(&keys.bindings);
            }
            return true;
        }
        if view.pending == Some(id) {
            view.pending = None;
            if let Message::Error(code) = message {
                self.notify(format!(
                    "{} ({code:?})",
                    t(
                        self.language,
                        "无法打开，请刷新后重试",
                        "Could not open. Refresh and try again."
                    )
                ));
            }
            return true;
        }
        if view.loading != Some(id) {
            return false;
        }
        view.loading = None;
        let Message::HistorySearchResults(page) = message else {
            view.failed = true;
            view.captures.clear();
            return true;
        };
        view.captures = page
            .hits
            .iter()
            .filter(|hit| hit.has_image && hit.origin == crisp_ipc::HistoryOriginDto::Capture)
            .take(usize::from(crisp_ipc::RECENT_CAPTURES))
            .map(|hit| {
                let image = view
                    .captures
                    .iter()
                    .find(|item| item.id == hit.event_id)
                    .and_then(|item| item.image.clone())
                    .or_else(|| {
                        hit.thumbnail_path
                            .as_deref()
                            .and_then(crate::png_input::load_thumbnail)
                    });
                Capture {
                    id: hit.event_id,
                    source: hit.source_app.clone().unwrap_or_else(|| "Crisp".into()),
                    timestamp: hit.timestamp_ms,
                    image,
                }
            })
            .collect();
        if !view
            .captures
            .iter()
            .any(|item| Some(item.id) == view.selected)
        {
            view.selected = None;
        }
        true
    }

    pub(super) fn show_launcher(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
        controls: &UiControlsDto,
    ) -> io::Result<()> {
        let Some(view) = &mut self.launcher else {
            return Ok(());
        };
        let p = crate::palette(ui);
        let bar = ui.title_bar_insets();
        let client = crate::theme::client_title_bar(bar);
        let captions = crate::theme::captions(ui);
        let gallery = view.gallery;
        let ready = view.pending.is_none();
        let mut back = ui.take_key(Key::Escape);
        let mut clipboard = keys.on("launcher");
        let mut refresh = gallery && keys.on("refresh");
        let mut command = keys.on("settings").then_some(Message::SettingsOpen);
        ui.column().fill().gap(0).bg(p.card_bg).children(|ui| {
            ui.row()
                .w_fill()
                .h(if client { 52. } else { bar.height.max(48.) })
                .pl(if client { 12. } else { bar.left.max(16.) })
                .pr(if client { 12. } else { bar.right.max(16.) })
                .gap(6)
                .drag_window()
                .items_center()
                .children(|ui| {
                    captions.left.show(ui, l);
                    if gallery {
                        back |= ui
                            .button(t(l, "启动器", "Launcher"))
                            .icon(IconName::ArrowLeft)
                            .ghost()
                            .small()
                            .clicked();
                    }
                    ui.spacer();
                    if gallery {
                        refresh |= icon_button(
                            ui,
                            IconName::Refresh,
                            t(l, "刷新最近截图", "Refresh recent captures"),
                            false,
                            view.loading.is_some(),
                        );
                    }
                    if icon_button(
                        ui,
                        IconName::Settings,
                        t(l, "设置", "Settings"),
                        false,
                        !ready,
                    ) {
                        command = Some(Message::SettingsOpen);
                    }
                    captions.right.show(ui, l);
                });
            if !gallery {
                if let Some(tool) = view.shortcuts(ui, l, controls, ready) {
                    match tool {
                        Tool::ClipboardHistory => clipboard = true,
                        _ => command = Some(Message::LauncherAction(tool)),
                    }
                }
                refresh |= view.gallery;
                return;
            }
            let width = (ui.window_size().0 - 76.).min(672.);
            ui.scroll().fill().items_center().children(|ui| {
                ui.column().w(width).pt(12).pb(24).gap(14).children(|ui| {
                    ui.text(t(l, "最近截图", "Recent captures"))
                        .text_size(18)
                        .font_semibold();
                    if view.captures.is_empty() {
                        let text = if view.failed {
                            t(l, "无法读取最近截图", "Could not load recent captures")
                        } else if view.loading.is_some() {
                            t(l, "正在读取…", "Loading…")
                        } else {
                            t(l, "暂无截图", "No recent captures")
                        };
                        ui.column()
                            .w_fill()
                            .h(180)
                            .items_center()
                            .justify_center()
                            .gap(8)
                            .children(|ui| {
                                ui.icon(IconName::Image).size(26).text_color(p.dim);
                                ui.text(text).muted();
                            });
                    } else if let Some(id) = view.grid(ui, l, width) {
                        command = Some(Message::ReopenCapture(id));
                    }
                });
            });
        });
        if ready && back && gallery {
            view.gallery = false;
            view.loading = None;
            view.captures.clear();
            ui.clear_focus();
            ui.request_repaint();
        } else if ready && (back || clipboard) {
            self.leave_launcher();
            ui.clear_focus();
            ui.request_repaint();
        } else if ready && let Some(Message::ReopenCapture(event)) = command {
            let id = Self::next_id();
            view.pending = Some(id);
            self.write(id, Message::ReopenCapture(event))?;
        } else if ready && let Some(message) = command {
            let id = Self::next_id();
            if !matches!(message, Message::SettingsOpen) {
                view.pending = Some(id);
            }
            self.open_view = Some((id, message));
            ui.waker().wake();
        } else if refresh {
            self.request_recents()?;
        }
        self.show_notice(ui, 0.);
        Ok(())
    }
}

impl Launcher {
    fn shortcut(&self, tool: Tool, controls: &UiControlsDto) -> Option<Shortcut> {
        if controls.disable_global_shortcuts
            || controls.hide_key_hints
            || (controls.disable_capture && tool.requires_capture())
        {
            return None;
        }
        let binding = self.bindings.iter().find(|entry| entry.action == tool)?;
        crate::commands::global_key(binding.shortcut.as_deref()?)
    }

    fn shortcuts(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        controls: &UiControlsDto,
        ready: bool,
    ) -> Option<Tool> {
        let mut command = None;
        let p = crate::palette(ui);
        // The tile owns the hover. Keep its keyboard-accessible button clear.
        let mut tile_theme = ui.theme();
        if let Some(a) = &mut tile_theme.actions {
            a.ghost_hover = a.ghost_hover.alpha(0.);
        }
        let tiles = [
            (
                Tool::CaptureRegion,
                IconName::Crop,
                t(l, "截图", "Capture Region"),
            ),
            (
                Tool::ClipboardHistory,
                IconName::Clipboard,
                t(l, "剪贴板", "Clipboard History"),
            ),
            (
                Tool::ScrollCapture,
                IconName::ListOrdered,
                t(l, "长截图", "Scroll Capture"),
            ),
            (
                Tool::RecordRegion,
                IconName::Video,
                t(l, "录屏", "Record Region"),
            ),
        ];
        let enabled = |tool: Tool| {
            ready
                && !(controls.disable_capture && tool.requires_capture())
                && (tool != Tool::RecordRegion || cfg!(feature = "media"))
        };
        ui.column()
            .fill()
            .pb(36)
            .items_center()
            .justify_center()
            .gap(14)
            .children(|ui| {
                ui.row().items_center().gap(10).children(|ui| {
                    ui.column()
                        .w(40)
                        .h(40)
                        .bg(cpui::Color::hex(0x242831))
                        .rounded(11)
                        .justify_center()
                        .items_center()
                        .children(|ui| {
                            ui.icon(IconName::Crop)
                                .size(24)
                                .text_color(cpui::Color::hex(0xfafafb));
                        });
                    ui.text("Crisp").text_size(22).font_semibold();
                });
                ui.column().w(414).gap(8).children(|ui| {
                    ui.grid_cols(2).w_fill().gap(7).children(|ui| {
                        for (tool, icon, label) in tiles {
                            let active = enabled(tool);
                            let bg = if tool == Tool::CaptureRegion && active {
                                p.selected
                            } else {
                                p.rail_bg
                            };
                            let (clicked, tile) = ui
                                .row()
                                .w_fill()
                                .h(52)
                                .px(6)
                                .items_center()
                                .gap(2)
                                .rounded(9)
                                .bg(bg)
                                .when(active, |row| row.hover(|s| s.bg(p.hover_on(bg))))
                                .disabled(!active)
                                .children_with_response(|ui| {
                                    let click = ui.with_theme(tile_theme, |ui| {
                                        ui.button(label).icon(icon).ghost().small().clicked()
                                    });
                                    ui.spacer();
                                    if active && let Some(key) = self.shortcut(tool, controls) {
                                        crate::theme::keycap(ui, &key.to_string());
                                    }
                                    click
                                });
                            if active && (clicked || tile.clicked()) {
                                command = Some(tool);
                            }
                        }
                    });
                    ui.separator();
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_center()
                        .gap(14)
                        .children(|ui| {
                            for (tool, icon, label) in [
                                (
                                    Some(Tool::CaptureFullDisplay),
                                    IconName::Monitor,
                                    t(l, "全屏截图", "Full screen"),
                                ),
                                (None, IconName::History, t(l, "最近截图", "Recent captures")),
                                (
                                    Some(Tool::QuickTranslate),
                                    IconName::Globe,
                                    t(l, "划屏翻译", "Translate"),
                                ),
                                (
                                    Some(Tool::Shelf),
                                    IconName::Layers,
                                    t(l, "暂存架", "Staging Shelf"),
                                ),
                                (
                                    Some(Tool::Collage),
                                    IconName::SplitView,
                                    t(l, "拼图", "Collage"),
                                ),
                                (
                                    Some(Tool::Draw),
                                    IconName::Brush,
                                    t(l, "屏幕书写", "Whiteboard"),
                                ),
                            ] {
                                if tool == Some(Tool::QuickTranslate) && !cfg!(feature = "vision") {
                                    continue;
                                }
                                let active = tool.map_or(ready, enabled);
                                let tip =
                                    tool.and_then(|a| self.shortcut(a, controls)).map_or_else(
                                        || label.to_owned(),
                                        |key| format!("{label}  {key}"),
                                    );
                                if ui
                                    .button(label)
                                    .icon(icon)
                                    .icon_only()
                                    .tooltip(tip)
                                    .small()
                                    .ghost()
                                    .disabled(!active)
                                    .clicked()
                                {
                                    if let Some(tool) = tool {
                                        command = Some(tool);
                                    } else {
                                        self.gallery = true;
                                        ui.clear_focus();
                                        ui.request_repaint();
                                    }
                                }
                            }
                        });
                });
            });
        command
    }

    fn grid(&mut self, ui: &mut Ui<'_>, l: Locale, width: f32) -> Option<EventId> {
        let mut open = None;
        let cell = ((width - 28.) / 3.).floor();
        let height = (cell * 0.56).round();
        let now = feed::now();
        ui.request_repaint_after(Duration::from_secs(60));
        let p = crate::palette(ui);
        for (key, delta) in [
            (Key::Left, -1),
            (Key::Right, 1),
            (Key::Up, -3),
            (Key::Down, 3),
        ] {
            if ui.take_key(key) {
                let index = self
                    .captures
                    .iter()
                    .position(|s| Some(s.id) == self.selected)
                    .map_or(0, |i| {
                        i.saturating_add_signed(delta).min(self.captures.len() - 1)
                    });
                self.selected = Some(self.captures[index].id);
            }
        }
        if self.selected.is_some() && ui.take_key(Key::Enter) {
            open = self.selected;
        }
        for row in self.captures.chunks(3) {
            ui.row().w_fill().gap(14).children(|ui| {
                for shot in row {
                    let label = t(l, "重新编辑截图", "Edit capture");
                    let (thumbnail, response) = ui.key(shot.id.0, |ui| {
                        ui.column().w(cell).gap(6).children_with_response(|ui| {
                            // The hoverable thumbnail owns pointer presses over the image.
                            let (_, thumbnail) = ui
                                .column()
                                .w_fill()
                                .h(height)
                                .rounded(9)
                                .bg(p.rail_bg)
                                .items_center()
                                .justify_center()
                                .when(self.selected == Some(shot.id), |s| s.border(1.5, p.accent))
                                .when(self.selected != Some(shot.id), |tile| {
                                    tile.hover(|s| {
                                        s.bg(p.hover_on(p.rail_bg)).border(1, p.hairline)
                                    })
                                })
                                .children_with_response(|ui| {
                                    if let Some(image) = &shot.image {
                                        let (w, h) = image.size();
                                        let scale = ((cell - 12.) / w as f32)
                                            .min((height - 12.) / h as f32);
                                        ui.image(image)
                                            .size(
                                                (w as f32 * scale).round().max(1.),
                                                (h as f32 * scale).round().max(1.),
                                            )
                                            .alt(label);
                                    } else {
                                        ui.icon(IconName::Image).size(22).text_color(p.dim);
                                    }
                                });
                            ui.row()
                                .w_fill()
                                .px(3)
                                .items_center()
                                .gap(6)
                                .children(|ui| {
                                    ui.text(&shot.source).w_fill().truncate().text_size(12);
                                    ui.text(feed::relative(shot.timestamp, now, l))
                                        .text_color(p.dim)
                                        .text_size(12);
                                });
                            thumbnail
                        })
                    });
                    if thumbnail.clicked() || response.clicked() {
                        self.selected = Some(shot.id);
                        open = self.selected;
                    }
                }
            });
        }
        open
    }
}
