//! Floating controls live outside the scroll viewport. Opening a menu must
//! never change the coordinates used for OCR, comparison or dragging.
use super::*;
use crate::{
    editor::Tool,
    i18n::{Action, Locale, action_label, t, tool_label},
    icon_button,
};
use cpui::{Align, IconName, Place, Response};

pub(super) const WORKSPACE: &str = "pin-workspace";
const QUICK_TOOLS: [(Tool, &str); 4] = [
    (Tool::Arrow, "arrow"),
    (Tool::FreehandPen, "pen"),
    (Tool::Highlighter, "highlight"),
    (Tool::Mosaic, "mosaic"),
];

pub(super) fn locale(ui: &Ui<'_>) -> Locale {
    if ui.locale() == cpui::Locale::zh_cn() {
        Locale::ZhCn
    } else {
        Locale::En
    }
}

pub(super) fn button(ui: &mut Ui<'_>, icon: IconName, label: &str) -> Response {
    ui.button(label)
        .small()
        .ghost()
        .icon(icon)
        .icon_only()
        .tooltip(label)
        .response()
}

impl PinWindowState {
    pub(super) fn save_feedback(&mut self, ui: &mut Ui<'_>, lang: Locale) {
        let Some(until) = self.saved_until else {
            return;
        };
        let left = until.saturating_duration_since(ui.input().time.unwrap_or_else(Instant::now));
        if left.is_zero() || !self.notice.is_empty() {
            self.saved_until = None;
            return;
        }
        ui.request_repaint_after(left);
        if self.panel_open || self.click_through {
            return;
        }
        let border = ui.theme().border_strong;
        let px = 1. / ui.scale_factor();
        let y = (ui.window_size().1 - 44.).max(0.);
        ui.overlay(Place::At(8., y))
            .bg_surface()
            .rounded(crate::theme::CAPSULE_RADIUS)
            .border(px, border)
            .px(12)
            .py(7)
            .children(|ui| {
                ui.text(t(lang, "PNG 已保存", "PNG saved")).text_sm();
            });
    }

    pub(super) fn eyedropper(
        &mut self,
        ui: &mut Ui<'_>,
        lang: Locale,
        (x, y): (f32, f32),
        rgb: [u8; 3],
    ) {
        use crate::editor::ColorFormat;
        let hex = ColorFormat::Hex.format(rgb);
        if self.copied_color != Some(rgb) {
            self.copied_color = None;
        }
        if ui.window_focused()
            && ui.input().preedit.is_empty()
            && (ui.shortcut_pressed(Shortcut::new('c').alt())
                || ui.shortcut_pressed(Shortcut::new('c'))
                || ui.input().text.eq_ignore_ascii_case("c"))
        {
            ui.copy_text(&hex);
            self.copied_color = Some(rgb);
        }
        let (w, h) = ui.window_size();
        let left = (x + 14.).min((w - 236.).max(0.));
        let top = if y + 70. <= h {
            y + 14.
        } else {
            (y - 70.).max(0.)
        };
        let colors = ui.theme();
        let px = 1. / ui.scale_factor();
        // Keep the pill outside the image and scroll nodes. CPUI repairs
        // only the old and new overlay bounds as it moves or disappears.
        ui.overlay(Place::At(left, top))
            .w(230)
            .h(54)
            .p(7)
            .gap(2)
            .bg(colors.surface)
            .border(px, colors.border_strong)
            .rounded(crate::theme::CAPSULE_RADIUS)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let [r, g, b] = rgb;
                    ui.column()
                        .w(16)
                        .h(16)
                        .rounded_sm()
                        .border(px, colors.border_strong)
                        .bg(Color::hex(u32::from_be_bytes([0, r, g, b])))
                        .children(|_| {});
                    ui.text(hex).mono().text_sm().w_fill();
                    if self.copied_color.is_some() {
                        ui.text(crate::i18n::color_copied(lang)).text_sm().muted();
                    } else {
                        ui.text(t(lang, "C 复制", "C Copy")).text_sm().muted();
                    }
                });
                ui.text(ColorFormat::Oklch.format(rgb))
                    .mono()
                    .text_size(12.)
                    .muted();
            });
    }

    pub(super) fn keyboard(
        &mut self,
        ui: &mut Ui<'_>,
        image: bool,
        keys: crate::commands::Keys<'_>,
    ) -> bool {
        if !ui.window_focused() || !ui.input().preedit.is_empty() || ui.dialog_dismissed(WORKSPACE)
        {
            return false;
        }
        if !matches!(self.content, Some(PinContent::File(_)))
            && matches!(
                keys.command,
                Some("workspace-list" | "workspace-save" | "workspace-restore")
            )
        {
            let list = keys.on("workspace-list");
            self.workspace_save = keys.on("workspace-save");
            if !list && self.submit_workspace(self.workspace_save) {
                if ui.is_dialog_open(WORKSPACE) {
                    ui.close_dialog(WORKSPACE);
                }
            } else {
                if !self.workspace_save {
                    self.request_workspace(PinWorkspaceRequest::List);
                }
                if !self.panel_open {
                    ui.open_dialog(WORKSPACE);
                }
            }
            return false;
        }
        if self.panel_open || ui.is_dialog_open(WORKSPACE) {
            return false;
        }
        if keys.on("close") {
            return true;
        }
        if image {
            match keys.command {
                Some("annotate") => self.toggle_annotation(),
                Some("edit") => self.request_reannotation(),
                Some("ocr" | "qr") if self.scan.is_none() => {
                    if let Err(e) = self.scan(ui, keys.command == Some("qr")) {
                        self.notice = e.to_string();
                    }
                }
                Some("translate") if !self.highlights.is_empty() && self.valid_target() => {
                    self.translate(self.highlights.clone())
                }
                Some("translate-selection") if !self.selected.is_empty() && self.valid_target() => {
                    self.translate_selection()
                }
                Some("clear-selection") => self.clear_selection(),
                Some("live-text") if !self.highlights.is_empty() => {
                    self.live_text = !self.live_text;
                    self.clear_selection();
                    self.revision += 1;
                }
                Some("original") => self.set_preview(Preview::Original),
                Some("in-place") if !self.translations.is_empty() => {
                    self.set_preview(Preview::InPlace)
                }
                Some("compare") if !self.translations.is_empty() => {
                    self.set_preview(Preview::SideBySide)
                }
                Some("clear-annotations") if self.is_annotating() => self.clear_annotations(),
                _ => {}
            }
            if let Some((tool, _)) = QUICK_TOOLS.into_iter().find(|(_, id)| keys.on(id)) {
                if !self.is_annotating() {
                    self.toggle_annotation();
                }
                if let Some(edit) = self.edit.as_mut() {
                    edit.tool = tool;
                }
            }
        }
        if keys.on("pass") {
            self.set_click_through(true);
            ui.request_repaint();
        }
        if self.is_annotating() {
            if ui.key_pressed(Key::Escape) {
                self.toggle_annotation();
            } else if keys.hit(
                "undo",
                ui.key_pressed(Key::Undo) || ui.shortcut_pressed(Shortcut::command('z')),
            ) {
                self.edit_history(Action::Undo);
            } else if keys.hit(
                "redo",
                ui.key_pressed(Key::Redo) || ui.shortcut_pressed(Shortcut::command('z').shift()),
            ) {
                self.edit_history(Action::Redo);
            }
        } else if ui.key_pressed(Key::Escape) {
            return true;
        }
        if image && keys.hit("save", ui.shortcut_pressed(Shortcut::command('s'))) {
            self.save_png = crate::png_save::PngSave::Requested;
        }
        if keys.command.is_some() || (!ui.input().alt && !ui.input().command) {
            let pressed =
                |c: char| ui.shortcut_pressed(Shortcut::new(c)) || ui.input().text.chars().eq([c]);
            if keys.hit(
                "in",
                pressed('+') || pressed('=') || ui.shortcut_pressed(Shortcut::new('=').shift()),
            ) {
                self.set_zoom(self.zoom * 1.25);
            } else if keys.hit("out", pressed('-')) {
                self.set_zoom(self.zoom / 1.25);
            } else if keys.hit("reset", pressed('0')) {
                self.set_zoom(1.);
            } else if keys.hit("lighter", pressed('[')) {
                self.set_opacity(self.opacity - 0.05);
            } else if keys.hit("darker", pressed(']')) {
                self.set_opacity(self.opacity + 0.05);
            }
        }
        false
    }

    pub(super) fn poll_scan(&mut self, lang: Locale) -> bool {
        let Some(rx) = &self.scan else { return false };
        let reply = match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            result => result,
        };
        self.scan = None;
        if let Ok(Ok(Message::VisionResponse(result))) = reply {
            let count = result.spans.len();
            let codes = result.qrs.len();
            self.notice = if self.qr_only && codes == 0 {
                t(lang, "未识别到二维码", "No QR codes found").into()
            } else if codes > 0 {
                match lang {
                    Locale::En => format!("{codes} codes · click to copy"),
                    Locale::ZhCn => format!("识别到 {codes} 个码 · 点击复制"),
                }
            } else {
                match lang {
                    Locale::En => format!("{count} text regions"),
                    Locale::ZhCn => format!("识别到 {count} 个文本区域"),
                }
            };
            if !self.qr_only {
                self.set_highlights(result.spans);
            }
            self.set_qrs(result.qrs);
            count > 0 || codes > 0
        } else {
            self.notice = if self.qr_only {
                t(lang, "二维码识别不可用", "QR scanning unavailable")
            } else {
                t(lang, "文字识别不可用", "Text recognition unavailable")
            }
            .into();
            false
        }
    }

    pub(super) fn copy_selection(&mut self, ui: &mut Ui<'_>) {
        ui.copy_text(self.selected_text());
        self.copied_until = Some(ui.elapsed() + Duration::from_millis(1100));
        ui.request_repaint();
    }

    fn valid_target(&self) -> bool {
        !self.target.trim().is_empty() && !self.target.chars().any(char::is_control)
    }

    fn translate(&mut self, spans: Vec<OcrHighlightDto>) {
        self.command = Some(PinCommand::Send(Message::TranslateRequest {
            spans,
            target_lang: self.target.clone(),
            side_by_side: self.preview == Preview::SideBySide,
        }));
    }

    fn translate_selection(&mut self) {
        self.translate(
            self.selected
                .iter()
                .map(|&i| self.highlights[i].clone())
                .collect(),
        );
    }

    pub(super) fn selection_pill(&mut self, ui: &mut Ui<'_>, lang: Locale, image: Rect) {
        let (w, h) = ui.window_size();
        let viewport = Rect::new(0., 0., w, h);
        // Track the visible part of the selection, including zoom and pan.
        let Some(bounds) = self
            .selected
            .iter()
            .map(|&i| highlight(image, &self.highlights[i]).intersect(viewport))
            .filter(|r| r.w > 0. && r.h > 0.)
            .reduce(|a, b| {
                let (x, y) = (a.x.min(b.x), a.y.min(b.y));
                Rect::new(
                    x,
                    y,
                    a.right().max(b.right()) - x,
                    a.bottom().max(b.bottom()) - y,
                )
            })
        else {
            return;
        };
        let theme = ui.theme();
        let height = theme.control_height_sm + 8.;
        let width = 206.;
        let x = (bounds.right() - width).clamp(4., (w - width - 4.).max(4.));
        let bottom = h - height - 4.;
        let y = if bounds.bottom() + 6. <= bottom {
            bounds.bottom() + 6.
        } else {
            bounds.y - height - 6.
        }
        .clamp(height + 12., bottom.max(height + 12.));
        let px = 1. / ui.scale_factor();
        ui.overlay(Place::At(x, y))
            .w(width)
            .bg(theme.surface)
            .rounded(crate::theme::CAPSULE_RADIUS)
            .border(px, theme.border_strong)
            .p(4)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(2).children(|ui| {
                    let copy = if self.copied_until.is_some() {
                        t(lang, "已复制", "Copied")
                    } else {
                        action_label(lang, Action::Copy)
                    };
                    if ui.button(copy).small().primary().w(60).clicked() {
                        self.copy_selection(ui);
                    }
                    if ui
                        .button(action_label(lang, Action::Translate))
                        .small()
                        .ghost()
                        .w_fill()
                        .disabled(!self.valid_target())
                        .clicked()
                    {
                        self.translate_selection();
                    }
                    if ui
                        .button(t(lang, "清除", "Clear"))
                        .small()
                        .ghost()
                        .w(54)
                        .clicked()
                    {
                        self.clear_selection();
                    }
                });
            });
    }

    fn live_text(&mut self, ui: &mut Ui<'_>, lang: Locale, keys: crate::commands::Keys<'_>) {
        ui.row().w_fill().gap(6).children(|ui| {
            if ui
                .button(t(lang, "识别文字", "Run OCR"))
                .small()
                .disabled(self.scan.is_some())
                .clicked()
                && let Err(e) = self.scan(ui, false)
            {
                self.notice = e.to_string();
            }
            if ui
                .button(t(lang, "复制所选文字", "Copy selected text"))
                .small()
                .disabled(self.selected.is_empty())
                .clicked()
            {
                self.copy_selection(ui);
                ui.close_popover();
            }
        });
        if !self.highlights.is_empty()
            && ui
                .checkbox(
                    &mut self.live_text,
                    t(lang, "允许拖选图中文字", "Select text on the image"),
                )
                .changed()
        {
            self.clear_selection();
            self.revision += 1;
        }
        ui.row().items_center().w_fill().gap(6).children(|ui| {
            ui.text(t(lang, "目标语言", "Target")).text_sm();
            if ui
                .text_input(&mut self.target)
                .max_length(12)
                .w_fill()
                .response()
                .press_started()
            {
                ui.focus_window();
            }
            if ui
                .button(action_label(lang, Action::Translate))
                .primary()
                .small()
                .disabled(self.highlights.is_empty() || !self.valid_target())
                .clicked()
            {
                self.translate(self.highlights.clone());
                ui.close_popover();
            }
        });
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            ui.text(t(lang, "拖选图中文字后复制", "Drag to select text to copy"))
                .text_sm()
                .muted()
                .w_fill();
            if let Some(key) = keys.hint("selection", Shortcut::command('c')) {
                ui.kbd(key);
            }
        });
    }

    fn submit_workspace(&mut self, save: bool) -> bool {
        let name = self.workspace.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            return false;
        }
        self.request_workspace(if save {
            PinWorkspaceRequest::Save(name.into())
        } else {
            PinWorkspaceRequest::Restore(name.into())
        });
        true
    }

    pub(super) fn workspace_dialog(&mut self, ui: &mut Ui<'_>, lang: Locale) {
        ui.dialog(WORKSPACE)
            .title(t(lang, "贴图工作区", "Pin workspaces"))
            .children(|ui| self.workspace_controls(ui, lang, true));
    }

    fn workspace_controls(&mut self, ui: &mut Ui<'_>, lang: Locale, dialog: bool) {
        let mut submit = None;
        ui.row().w_fill().gap(4).children(|ui| {
            let label = t(lang, "工作区名称", "Workspace name");
            let input = ui
                .text_input(&mut self.workspace)
                .w_fill()
                .max_length(64)
                .aria_label(label)
                .placeholder(label)
                .response();
            if dialog {
                ui.focus_on_open(&input);
                if input.submitted() && ui.input().preedit.is_empty() {
                    submit = Some(self.workspace_save);
                }
            }
            if input.press_started() {
                ui.focus_window();
            }
            if ui.button(t(lang, "列表", "List")).small().clicked() {
                self.request_workspace(PinWorkspaceRequest::List);
            }
        });
        ui.row()
            .w_fill()
            .gap(4)
            .disabled(self.workspace.trim().is_empty())
            .children(|ui| {
                if ui
                    .button(t(lang, "保存工作区", "Save workspace"))
                    .small()
                    .w_fill()
                    .clicked()
                {
                    submit = Some(true);
                }
                if ui
                    .button(t(lang, "恢复", "Restore"))
                    .small()
                    .w_fill()
                    .clicked()
                {
                    submit = Some(false);
                }
            });
        for name in &self.workspaces {
            if ui.button(name).small().ghost().w_fill().clicked() {
                self.workspace.clone_from(name);
            }
        }
        if let Some(save) = submit
            && self.submit_workspace(save)
            && dialog
        {
            ui.close_dialog(WORKSPACE);
        }
    }

    fn more_menu(&mut self, ui: &mut Ui<'_>, lang: Locale, image: bool) {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text(t(lang, "不透明度", "Opacity")).text_sm();
            let mut opacity = self.opacity;
            if ui.slider(&mut opacity, 0.25..=1.).w_fill().changed() {
                self.set_opacity(opacity);
            }
            ui.text(format_args!("{:.0}%", self.opacity * 100.))
                .text_sm()
                .mono();
        });
        ui.row().w_fill().gap(4).children(|ui| {
            for percent in [25, 50, 75, 100] {
                let value = percent as f32 / 100.;
                if ui
                    .button(format_args!("{percent}%"))
                    .small()
                    .w_fill()
                    .when(self.opacity == value, |b| b.primary())
                    .clicked()
                {
                    self.set_opacity(value);
                }
            }
        });
        if ui
            .button(t(lang, "鼠标穿透 15 秒", "Click through for 15s"))
            .small()
            .w_fill()
            .tooltip(t(
                lang,
                "按住 Shift 点击可延长至 60 秒，激活 Crisp 可提前结束",
                "Shift-click for 60s. Activate Crisp to end early",
            ))
            .clicked()
        {
            self.set_click_through(true);
            if ui.input().shift {
                self.restore_at = Some(Instant::now() + Duration::from_secs(60));
            }
            ui.request_repaint();
            ui.close_popover();
        }
        if image {
            if ui
                .button(t(lang, "保存 PNG", "Save PNG"))
                .small()
                .w_fill()
                .icon(IconName::Save)
                .clicked()
            {
                self.save_png = crate::png_save::PngSave::Requested;
                ui.close_popover();
            }
            if ui
                .button(t(lang, "在完整编辑器中打开", "Edit in full editor"))
                .small()
                .w_fill()
                .icon(IconName::Edit)
                .clicked()
            {
                self.request_reannotation();
                ui.close_popover();
            }
            ui.row()
                .w_fill()
                .gap(4)
                .disabled(self.translations.is_empty())
                .children(|ui| {
                    for (preview, label) in [
                        (Preview::Original, t(lang, "原图", "Original")),
                        (Preview::InPlace, t(lang, "译文", "In place")),
                        (Preview::SideBySide, t(lang, "对照", "Compare")),
                    ] {
                        if ui
                            .button(label)
                            .small()
                            .w_fill()
                            .when(self.preview == preview, |b| b.primary())
                            .clicked()
                        {
                            self.set_preview(preview);
                            ui.close_popover();
                        }
                    }
                });
            ui.text(t(
                lang,
                "按住 ⌘/Ctrl 拖出 PNG",
                "Cmd/Ctrl-drag to export PNG",
            ))
            .text_sm()
            .muted();
        }
        self.workspace_controls(ui, lang, false);
        if image
            && ui
                .button(t(lang, "识别二维码", "Scan QR codes"))
                .icon(IconName::Modules)
                .w_fill()
                .small()
                .disabled(self.scan.is_some())
                .clicked()
        {
            if let Err(e) = self.scan(ui, true) {
                self.notice = e.to_string();
            }
            ui.close_popover();
        }
        if !self.qrs.is_empty() {
            ui.text(t(lang, "二维码 · 点击复制", "QR codes · click to copy"))
                .text_sm()
                .muted();
            for qr in &self.qrs {
                if ui
                    .button(&qr.summary)
                    .icon(IconName::Copy)
                    .small()
                    .w_fill()
                    .clicked()
                {
                    ui.copy_text(&qr.raw);
                    ui.close_popover();
                }
            }
        }
    }

    fn edit_history(&mut self, action: Action) {
        self.change_annotations(|doc| {
            if action == Action::Undo {
                doc.undo();
            } else {
                doc.redo();
            }
            Ok(())
        });
    }

    fn clear_annotations(&mut self) {
        self.change_annotations(|doc| {
            while let Some(layer) = doc.layers().last() {
                doc.apply(crisp_document::Command::Remove(layer.id))?;
            }
            Ok(())
        });
    }

    fn annotation_bar(&mut self, ui: &mut Ui<'_>, lang: Locale) {
        let colors = ui.theme();
        let cell = colors.control_height_sm;
        let (w, _) = ui.window_size();
        let width = (w - 16.).min(17. * (cell + 2.) + 8.);
        let px = 1. / ui.scale_factor();
        ui.overlay(Place::At((w - width) * 0.5, cell + 22.))
            .w(width)
            .p(4)
            .bg(colors.surface)
            .border(px, colors.border_strong)
            .rounded(crate::theme::CAPSULE_RADIUS)
            .children(|ui| {
                ui.flow()
                    .w_fill()
                    .gap(2)
                    .items_center()
                    .justify_center()
                    .children(|ui| {
                        let edit = self.edit.as_mut().unwrap();
                        for (tool, _) in QUICK_TOOLS {
                            if icon_button(
                                ui,
                                tool.icon(),
                                tool_label(lang, tool),
                                edit.tool == tool,
                                false,
                            ) {
                                edit.tool = tool;
                            }
                        }
                        let names = [
                            t(lang, "红色", "Red"),
                            t(lang, "黄色", "Yellow"),
                            t(lang, "绿色", "Green"),
                            t(lang, "蓝色", "Blue"),
                            t(lang, "白色", "White"),
                            t(lang, "黑色", "Black"),
                        ];
                        for (rgb, name) in annotate::SWATCHES.into_iter().zip(names) {
                            let icon = if edit.color == rgb {
                                IconName::Check
                            } else {
                                IconName::Circle
                            };
                            if crate::theme::swatch(ui, name, Color::hex(rgb), icon, cell) {
                                edit.color = rgb;
                            }
                        }
                        for (width, name) in [(1, "S"), (3, "M"), (6, "L")] {
                            if ui
                                .button(name)
                                .small()
                                .ghost()
                                .w(cell)
                                .when(edit.width == width, |b| b.primary())
                                .clicked()
                            {
                                edit.width = width;
                            }
                        }
                        for (action, icon, disabled) in [
                            (Action::Undo, IconName::Undo, edit.doc.undo_len() == 0),
                            (Action::Redo, IconName::Redo, edit.doc.redo_len() == 0),
                        ] {
                            if icon_button(ui, icon, action_label(lang, action), false, disabled) {
                                self.edit_history(action);
                            }
                        }
                        let empty = self.annotations().unwrap().layers().is_empty();
                        if icon_button(
                            ui,
                            IconName::Trash,
                            t(lang, "清空标注", "Clear annotations"),
                            false,
                            empty,
                        ) {
                            self.clear_annotations();
                        }
                        if icon_button(ui, IconName::Check, t(lang, "完成", "Done"), true, false)
                        {
                            self.toggle_annotation();
                        }
                    });
            });
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui<'_>,
        lang: Locale,
        image: bool,
        scan_ready: bool,
        keys: crate::commands::Keys<'_>,
    ) -> bool {
        let colors = ui.theme();
        let (w, h) = ui.window_size();
        let px = 1. / ui.scale_factor();
        let (buttons, gap, zoom_width) = if image { (7., 2., 46.) } else { (4., 4., 52.) };
        let width = buttons * (colors.control_height_sm + gap) + zoom_width + 8.;
        let mut close = false;
        ui.overlay(Place::At(((w - width) * 0.5).max(0.), 8.))
            .children(|ui| {
                ui.row()
                    .items_center()
                    .gap(gap)
                    .p(4)
                    .bg(colors.background)
                    .border(px, colors.border)
                    .rounded(crate::theme::CAPSULE_RADIUS)
                    .children(|ui| {
                        if button(ui, IconName::Minus, t(lang, "缩小", "Zoom out")).clicked() {
                            self.set_zoom(self.zoom / 1.25);
                        }
                        if ui
                            .button(format_args!("{:.0}%", self.zoom * 100.))
                            .w(zoom_width)
                            .small()
                            .ghost()
                            .tooltip(t(lang, "恢复原始大小", "Reset to 100%"))
                            .clicked()
                        {
                            self.set_zoom(1.);
                        }
                        if button(ui, IconName::Plus, t(lang, "放大", "Zoom in")).clicked() {
                            self.set_zoom(self.zoom * 1.25);
                        }
                        if image
                            && icon_button(
                                ui,
                                IconName::PenTool,
                                t(lang, "快速标注", "Quick annotate"),
                                self.is_annotating(),
                                false,
                            )
                        {
                            self.toggle_annotation();
                        }
                        let text = image.then(|| {
                            button(
                                ui,
                                IconName::Type,
                                t(lang, "识别、复制与翻译", "Live text and translation"),
                            )
                        });
                        if image
                            && button(ui, IconName::Edit, t(lang, "完整编辑器", "Full editor"))
                                .clicked()
                        {
                            self.request_reannotation();
                        }
                        let more = button(ui, IconName::More, t(lang, "更多选项", "More options"));
                        close =
                            button(ui, IconName::Close, t(lang, "关闭贴图", "Close pin")).clicked();
                        let mut open = false;
                        if let Some(text) = text {
                            if text.clicked() && self.is_annotating() {
                                self.toggle_annotation();
                            }
                            if text.clicked()
                                && !self.panel_open
                                && self.scan.is_none()
                                && self.highlights.is_empty()
                                && let Err(e) = self.scan(ui, false)
                            {
                                self.notice = e.to_string();
                            }
                            open = ui
                                .popover(&text)
                                .align(Align::Center)
                                .w(288)
                                .children(|ui| {
                                    if scan_ready || self.ocr_setup.is_some() {
                                        // Let the next press select text, even under this popover.
                                        ui.close_popover();
                                        ui.request_repaint();
                                    } else {
                                        self.live_text(ui, lang, keys);
                                        if self.ocr_setup.is_some() {
                                            ui.close_popover();
                                        }
                                    }
                                })
                                .is_some();
                        }
                        open |= ui
                            .popover(&more)
                            .align(Align::End)
                            .w(288)
                            .children(|ui| self.more_menu(ui, lang, image))
                            .is_some();
                        if self.panel_open && !open && self.selected.is_empty() {
                            ui.release_keyboard();
                        }
                        self.panel_open = open && !self.click_through;
                    });
            });
        if self.is_annotating() && !self.panel_open {
            self.annotation_bar(ui, lang);
        }
        if !self.notice.is_empty() && !self.panel_open {
            ui.overlay(Place::At(8., (h - 44.).max(0.)))
                .w((w - 16.).min(340.))
                .bg_surface()
                .rounded(crate::theme::CAPSULE_RADIUS)
                .border(px, colors.border_strong)
                .p(4)
                .children(|ui| {
                    ui.row().w_fill().items_center().gap(4).children(|ui| {
                        ui.text(&self.notice).text_sm().truncate().w_fill();
                        if button(ui, IconName::Close, action_label(lang, Action::Close)).clicked()
                        {
                            self.notice.clear();
                        }
                    });
                });
        }
        close
    }
}
