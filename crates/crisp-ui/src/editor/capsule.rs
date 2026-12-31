//! Layout, hit testing and painting share logical rectangles. No retained
//! buttons or bitmap backing stores are needed on the capture surface.
use super::*;
use crate::{
    commands::{self, Chord},
    i18n::{Action, action_label, t},
    theme::{WincPalette, draw_icon, palette_for},
};
use cpui::{Font, Frame, IconName, Theme};

const SWATCHES: [u32; 6] = [0xf24955, 0xffc849, 0x23ca87, 0x3686ff, 0xffffff, 0x101318];
const MASK_SWATCHES: [u32; 6] = [0, 0xffffff, 0xf24955, 0xffc849, 0x23ca87, 0x3686ff];
const MASK_MODES: [Tool; 3] = [Tool::RedactBox, Tool::Mosaic, Tool::GaussianBlur];
const WIDTHS: [u16; 4] = [1, 3, 6, 12];
const HEIGHT: f32 = 40.;
const GAP: f32 = 6.;

impl Tool {
    pub fn icon(self) -> IconName {
        match self {
            Self::Select => IconName::Crop,
            Self::Rect => IconName::Stop,
            Self::Ellipse => IconName::Circle,
            Self::Line => IconName::Minus,
            Self::Arrow => IconName::ArrowUpRight,
            Self::CurvedArrow => IconName::Rollback,
            Self::FreehandPen => IconName::PenTool,
            Self::Highlighter => IconName::Highlight,
            Self::Text => IconName::Type,
            Self::NumberedStep => IconName::ListOrdered,
            Self::Mosaic => IconName::Modules,
            Self::GaussianBlur => IconName::Droplet,
            Self::Spotlight => IconName::Locate,
            Self::RedactBox => IconName::EyeOff,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Chrome {
    palette: WincPalette,
    pub ink: Color,
    pub muted: Color,
    on_accent: Color,
}

impl Chrome {
    pub fn new(theme: UiThemeDto, colors: Theme) -> Self {
        Self {
            palette: palette_for(theme, colors.is_dark()),
            ink: colors.foreground,
            muted: colors.muted_foreground,
            on_accent: colors.accent_foreground,
        }
    }

    pub fn surface(&self, frame: &mut Frame<'_>, r: Rect) {
        let p = self.palette;
        let px = 1. / frame.scale();
        frame.rounded(r, p.capsule_radius, p.capsule_border);
        frame.rounded(r.inset(px, px), p.capsule_radius - px, p.capsule_bg);
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Button {
    Customize,
    SelectTool(Tool),
    Undo,
    Redo,
    Style,
    Pii,
    More,
    Pin,
    Cancel,
    Copy,
    Save,
    Path,
    Ocr,
    Qr,
    Translate,
    Scroll,
    Record,
    Options,
    MaskColor,
    Swatch(u32),
    Width(u16),
    Preset(Option<doc::BeautifyPreset>),
    Mark,
}
use Button::*;

use crisp_ipc::ToolbarPosition::{self, Bar, Hidden, Menu};
const MENU: [(Button, &str); 9] = [
    (Save, "action:save"),
    (Path, "action:path"),
    (Ocr, "action:ocr"),
    (Translate, "action:translate"),
    (Qr, "action:qr"),
    (Style, "action:style"),
    (Pii, "action:pii"),
    (Scroll, "action:scroll"),
    (Record, "action:record"),
];

/// Stable ids are independent of display language and position. The first
/// edit materializes the old visibility preferences as one ordered layout.
pub(crate) fn items() -> impl Iterator<Item = (Button, &'static str)> {
    TOOLS
        .map(|(tool, id)| (SelectTool(tool), id))
        .into_iter()
        .chain([(Undo, "undo"), (Redo, "redo")])
        .chain(MENU)
        .chain([(Pin, "pin"), (Cancel, "cancel"), (Copy, "copy")])
}

pub(crate) fn layout(prefs: &UiPreferencesDto) -> Vec<(Button, &'static str, ToolbarPosition)> {
    let custom = &prefs.controls.toolbar;
    let mut result: Vec<_> = items()
        .map(|(button, id)| {
            let position = custom
                .iter()
                .find(|(key, _)| key == id)
                .map(|(_, pos)| *pos)
                .unwrap_or_else(|| match button {
                    SelectTool(tool) if !tool.visible(prefs) => Hidden,
                    _ if id.starts_with("action:")
                        && !prefs.hidden_tools.iter().any(|s| s == id) =>
                    {
                        Menu
                    }
                    _ => Bar,
                });
            (button, id, position)
        })
        .collect();
    if !custom.is_empty() {
        result.sort_by_key(|(_, id, _)| {
            custom
                .iter()
                .position(|(key, _)| key == id)
                .unwrap_or(custom.len())
        });
    }
    result
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Trigger {
    Action(Button),
    Cycle,
    ToggleSnap,
    Color,
    Record,
    Audio,
}

pub(crate) struct Toolbar {
    pub bar: Vec<Button>,
    pub menu: Vec<Button>,
    pub tools: Vec<(Tool, &'static str)>,
    mask_modes: Vec<Tool>,
    shortcuts: Vec<(Chord, Trigger)>,
    pub(super) pressed: Option<Trigger>,
    pub show_hints: bool,
    pub(super) cycle_hint: Option<String>,
}

impl Toolbar {
    pub(super) fn resolve(&mut self, ui: &mut cpui::Ui<'_>) {
        self.pressed = commands::resolve(ui, "capture", self.shortcuts.iter().copied());
    }

    pub(super) fn bound(&self, key: cpui::Shortcut, trigger: Trigger) -> bool {
        self.shortcuts.contains(&(Chord(key, None), trigger))
    }

    pub(crate) fn new(prefs: &UiPreferencesDto) -> Self {
        let mut bar = Vec::new();
        let mut menu = Vec::new();
        let mut tools = Vec::new();
        for (item, id, pos) in layout(prefs) {
            if prefs.controls.disable_capture && item == Scroll {
                continue;
            }
            match pos {
                Bar => {
                    if let SelectTool(tool) = item {
                        tools.push((tool, id));
                    }
                    bar.push(item);
                }
                Menu => menu.push(item),
                Hidden => {}
            }
        }
        // Blur is not on the default primary bar. Only an explicit hide
        // removes a mode from the contextual switcher. Key bindings stay live.
        let mask_modes = MASK_MODES
            .into_iter()
            .filter(|tool| {
                let id = tool.label();
                prefs
                    .controls
                    .toolbar
                    .iter()
                    .find(|(key, _)| key == id)
                    .map_or_else(
                        || {
                            !prefs
                                .hidden_tools
                                .iter()
                                .any(|k| k.eq_ignore_ascii_case(id))
                        },
                        |(_, pos)| *pos != Hidden,
                    )
            })
            .collect();
        let more = bar
            .iter()
            .position(|b| matches!(b, Pin | Cancel | Copy))
            .unwrap_or(bar.len());
        bar.insert(more, More);
        menu.push(Customize);
        let mut shortcuts = Vec::new();
        for (button, id) in items()
            .chain([
                (More, "more"),
                (Customize, "customize"),
                (Options, "options"),
                (Mark, "watermark"),
            ])
            .filter(|(button, _)| *button != Scroll || !prefs.controls.disable_capture)
        {
            shortcuts.extend(
                commands::bindings(&prefs.controls, "capture", id, button.default_key())
                    .map(|chord| (chord, Trigger::Action(button))),
            );
        }
        for (trigger, id, default) in [
            (Trigger::Record, "record-start", None),
            (Trigger::Audio, "record-audio", None),
            (
                Trigger::Cycle,
                "cycle",
                Some(cpui::Shortcut::new(cpui::Key::Tab)),
            ),
            (
                Trigger::ToggleSnap,
                "toggle-snap",
                Some(cpui::Shortcut::new('u')),
            ),
            (Trigger::Color, "color", Some(cpui::Shortcut::new('c'))),
        ] {
            shortcuts.extend(
                commands::bindings(&prefs.controls, "capture", id, default)
                    .map(|chord| (chord, trigger)),
            );
        }
        let cycle_hint = shortcuts.iter().find_map(|(chord, trigger)| {
            (*trigger == Trigger::Cycle && !prefs.controls.hide_key_hints)
                .then(|| chord.to_string())
        });
        Self {
            bar,
            menu,
            tools,
            mask_modes,
            shortcuts,
            pressed: None,
            show_hints: !prefs.controls.hide_key_hints,
            cycle_hint,
        }
    }
}

impl Button {
    pub(crate) fn default_key(self) -> Option<cpui::Shortcut> {
        use cpui::Shortcut;
        Some(match self {
            SelectTool(tool) => Shortcut::new(tool.shortcut()),
            Translate => Shortcut::new('c').alt(),
            Undo => Shortcut::command('z'),
            Redo => Shortcut::command('z').shift(),
            Save => Shortcut::command('s'),
            Copy => Shortcut::new(cpui::Key::Enter),
            _ => return None,
        })
    }

    pub(crate) fn icon(self, watermark: Watermark) -> IconName {
        match self {
            SelectTool(tool) => tool.icon(),
            Undo => IconName::Undo,
            Redo => IconName::Redo,
            Style | MaskColor => IconName::Palette,
            Pii => IconName::ShieldCheck,
            More => IconName::More,
            Pin => IconName::Pin,
            Cancel => IconName::Close,
            Copy => IconName::Check,
            Save => IconName::Save,
            Path => IconName::Link,
            Ocr => IconName::FileSearch,
            Qr => IconName::Modules,
            Translate => IconName::Globe,
            Scroll => IconName::ListOrdered,
            Record => IconName::Video,
            Options | Customize => IconName::Settings,
            Preset(None) => IconName::Ban,
            Mark => match watermark {
                Watermark::Off => IconName::Type,
                Watermark::Badge => IconName::Tag,
                Watermark::Tiled => IconName::Table,
            },
            Swatch(_) | Width(_) | Preset(Some(_)) => unreachable!("drawn as dots"),
        }
    }

    pub(crate) fn label(self, locale: Locale) -> &'static str {
        match self {
            SelectTool(tool) => i18n::tool_label(locale, tool),
            Undo => action_label(locale, Action::Undo),
            Redo => action_label(locale, Action::Redo),
            Pin => action_label(locale, Action::Pin),
            Cancel => action_label(locale, Action::Cancel),
            Copy => action_label(locale, Action::CopyImage),
            More => t(locale, "更多", "More"),
            Customize => t(locale, "自定义工具栏", "Customize toolbar"),
            Options => t(locale, "美化设置", "Style settings"),
            Mark => t(locale, "切换水印", "Cycle watermark"),
            Save => t(locale, "保存 PNG", "Save PNG"),
            Path => action_label(locale, Action::CopyPath),
            Ocr => t(locale, "识别文字 (OCR)", "Recognize text (OCR)"),
            Qr => t(locale, "识别二维码", "Scan QR codes"),
            Translate => action_label(locale, Action::Translate),
            Scroll => t(locale, "滚动长截图", "Scroll Capture"),
            Record => t(locale, "区域录屏", "Record Region"),
            Style => t(locale, "美化与水印", "Beautify / watermark"),
            MaskColor => t(locale, "自定义遮盖色", "Custom mask color"),
            Pii => t(
                locale,
                "识别并遮盖选区内的敏感信息",
                "Scan & mask selection",
            ),
            _ => unreachable!("only menu entries have labels"),
        }
    }
}

// Each divider and its breathing room occupy a quarter of one button.
// Narrow captures scale the row horizontally, retaining all visible tools.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Row {
    pub rect: Rect,
    count: usize,
    breaks: [usize; 3],
    unit: f32,
}

impl Row {
    fn new(screen: Rect, right: f32, y: f32, count: usize, breaks: [usize; 3]) -> Self {
        let gaps = breaks.iter().filter(|&&b| b < count).count();
        let units = count as f32 + (gaps + 1) as f32 * 0.25;
        let unit = (screen.w / units).min(32.);
        let width = (units * unit).min(screen.w);
        let x = (right - width).clamp(0., screen.w - width);
        let rect = Rect::new(x, y, width, HEIGHT.min(screen.h));
        Self {
            rect,
            count,
            breaks,
            unit,
        }
    }

    fn cell(self, i: usize) -> Rect {
        let gaps = self.breaks.iter().filter(|&&b| b <= i).count();
        let x = self.rect.x + (0.125 + i as f32 + gaps as f32 * 0.25) * self.unit;
        Rect::new(x, self.rect.y, self.unit, self.rect.h).inset(0., 4.)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Capsules {
    pub primary: Row,
    pub secondary: Option<Row>,
    pub menu: Option<Rect>,
}

impl Capsules {
    // Keep floating controls clear of both rows, whichever side of the crop they use.
    pub(super) fn popover_y(self, screen: Rect, height: f32) -> f32 {
        let primary = self.primary.rect;
        let secondary = self.secondary.map_or(primary, |row| row.rect);
        let top = primary.y.min(secondary.y);
        let bottom = primary.bottom().max(secondary.bottom());
        adjacent(
            screen,
            Rect::new(0., top, screen.w, bottom - top),
            height,
            secondary.y > primary.y,
        )
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        self.primary.rect.contains(x, y)
            || self.secondary.is_some_and(|r| r.rect.contains(x, y))
            || self.menu.is_some_and(|r| r.contains(x, y))
    }

    fn menu_row(menu: Rect, i: usize, count: usize) -> Rect {
        let inner = menu.inset(4., 4.);
        let columns = ((count as f32 * 26. / inner.h.max(1.)).ceil() as usize)
            .clamp(1, (inner.w / 148.).max(1.) as usize);
        let rows = count.div_ceil(columns);
        let h = inner.h / rows as f32;
        let w = inner.w / columns as f32;
        Rect::new(
            inner.x + (i / rows) as f32 * w,
            inner.y + (i % rows) as f32 * h,
            w,
            h,
        )
    }
}

fn adjacent(screen: Rect, anchor: Rect, height: f32, below: bool) -> f32 {
    let top = anchor.y - GAP - height;
    let bottom = anchor.bottom() + GAP;
    if (below && bottom + height <= screen.h) || top < 0. {
        bottom.min((screen.h - height).max(0.))
    } else {
        top
    }
}

impl EditorOverlay {
    pub(super) fn capsules(&self, screen: Rect, crop: Rect) -> Capsules {
        let below = crop.bottom() + 12. + HEIGHT <= screen.h;
        let y = if below {
            crop.bottom() + 12.
        } else if crop.y >= 12. + HEIGHT {
            crop.y - 12. - HEIGHT
        } else {
            (screen.h - 12. - HEIGHT).max(0.)
        };
        let bar = &self.toolbar.bar;
        let count = bar.len();
        let more = bar.iter().position(|b| *b == More).unwrap();
        let tools = bar
            .iter()
            .take_while(|b| matches!(b, SelectTool(_)))
            .count();
        let primary = Row::new(
            screen,
            crop.right(),
            y,
            count,
            [
                if tools > 0 && tools < more {
                    tools
                } else {
                    count
                },
                if more > 0 { more } else { count },
                more + 1,
            ],
        );
        let secondary = if self.more || (!self.beautify.open && self.tool == Tool::Select) {
            None
        } else {
            let anchor = if self.beautify.open {
                Style
            } else {
                SelectTool(self.tool)
            };
            let anchor = bar.iter().position(|&b| b == anchor).unwrap_or(more);
            let (count, breaks) = if self.beautify.open {
                (9, [7, 9, 9])
            } else if MASK_MODES.contains(&self.tool) {
                let options = self.mask_options();
                let modes = options + self.toolbar.mask_modes.len();
                let count = modes
                    + usize::from(self.tool == Tool::RedactBox && self.toolbar.menu.contains(&Pii));
                (
                    count,
                    [options, if options == modes { count } else { modes }, count],
                )
            } else if self.tool == Tool::Spotlight {
                (6, [6; 3])
            } else {
                (10, [6, 10, 10])
            };
            let y = adjacent(screen, primary.rect, HEIGHT, below);
            let mut row = Row::new(screen, screen.w, y, count, breaks);
            let cell = primary.cell(anchor);
            row.rect.x = (cell.x + (cell.w - row.rect.w) / 2.)
                .clamp(
                    primary.rect.x,
                    (primary.rect.right() - row.rect.w).max(primary.rect.x),
                )
                .min(screen.w - row.rect.w);
            Some(row)
        };
        let menu = self.more.then(|| {
            let room = (primary.rect.y.max(screen.h - primary.rect.bottom()) - GAP).max(0.);
            let count = self.toolbar.menu.len();
            let columns = (count as f32 * 26. / (room - 8.).max(1.))
                .ceil()
                .clamp(1., (screen.w / 148.).floor().max(1.));
            let w = (212. * columns).min(screen.w);
            let h = ((count as f32 / columns).ceil() * 30. + 8.).min(room);
            let x = (primary.cell(more).right() - w).clamp(0., screen.w - w);
            Rect::new(x, adjacent(screen, primary.rect, h, below), w, h)
        });
        Capsules {
            primary,
            secondary,
            menu,
        }
    }

    fn mask_options(&self) -> usize {
        if self.tool == Tool::RedactBox {
            MASK_SWATCHES.len() + 1
        } else {
            WIDTHS.len()
        }
    }

    fn button(&self, primary: bool, i: usize) -> Button {
        if primary {
            return self.toolbar.bar[i];
        }
        if self.beautify.open {
            return match i {
                0 => Preset(None),
                1..=6 => Preset(Some(PRESETS[i - 1].0)),
                7 => Mark,
                _ => Options,
            };
        }
        if MASK_MODES.contains(&self.tool) {
            if let Some(index) = i.checked_sub(self.mask_options()) {
                return self
                    .toolbar
                    .mask_modes
                    .get(index)
                    .copied()
                    .map_or(Pii, SelectTool);
            }
            return if self.tool == Tool::RedactBox {
                MASK_SWATCHES.get(i).copied().map_or(MaskColor, Swatch)
            } else {
                Width(WIDTHS[i])
            };
        }
        if i < SWATCHES.len() {
            Swatch(SWATCHES[i])
        } else {
            Width(WIDTHS[i - SWATCHES.len()])
        }
    }

    fn hit(&self, caps: Capsules, (x, y): (f32, f32)) -> Option<(Button, Rect)> {
        if let Some(menu) = caps.menu
            && menu.contains(x, y)
        {
            return self
                .toolbar
                .menu
                .iter()
                .copied()
                .enumerate()
                .map(|(i, button)| (button, Capsules::menu_row(menu, i, self.toolbar.menu.len())))
                .find(|(_, r)| r.contains(x, y));
        }
        // Stop at the first painted surface, including its padding.
        for row in [caps.secondary, Some(caps.primary)].into_iter().flatten() {
            if row.rect.contains(x, y) {
                for i in 0..row.count {
                    let cell = row.cell(i);
                    if cell.contains(x, y) {
                        return Some((self.button(row == caps.primary, i), cell));
                    }
                }
                return None;
            }
        }
        None
    }

    pub(super) fn toolbar_tip(&mut self, ui: &mut cpui::Ui<'_>, caps: Capsules) {
        let last = self.tooltip_at.take();
        let input = ui.input();
        if input.pressed || input.released || input.down || input.cancel || caps.menu.is_some() {
            return;
        }
        let Some((button, rect)) = input.pointer.and_then(|at| self.hit(caps, at)) else {
            return;
        };
        if matches!(button, Swatch(_) | Width(_) | Preset(_) | Options | Mark) {
            return;
        }
        let now = ui.elapsed();
        let (_, at) = last
            .filter(|(b, _)| *b == button)
            .unwrap_or((button, now + crate::theme::TOOLTIP_DELAY));
        self.tooltip_at = Some((button, at));
        if let Some(left) = at.checked_sub(now)
            && !left.is_zero()
        {
            ui.request_repaint_after(left);
            return;
        }
        let label = button.label(self.locale);
        let mut text = label.to_owned();
        if self.toolbar.show_hints
            && let Some((key, _)) = self
                .toolbar
                .shortcuts
                .iter()
                .find(|(_, b)| *b == Trigger::Action(button))
        {
            text.push_str(&format!("  {key}"));
        }
        let width = ui.font_system().measure(Font::ui(12.), &text).ceil() + 16.;
        let x = rect.x.min((self.viewport.w - width).max(0.));
        let y = caps.popover_y(self.viewport, 26.);
        let theme = ui.theme();
        ui.overlay(cpui::Place::At(x, y))
            .px(8)
            .py(5)
            .rounded(6)
            .bg(theme.tooltip)
            .children(|ui| {
                ui.text(text)
                    .text_size(12)
                    .text_color(theme.tooltip_foreground);
            });
    }

    pub(super) fn hovered(&self, caps: Capsules, at: (f32, f32)) -> Option<Rect> {
        self.hit(caps, at).map(|(_, rect)| rect)
    }

    pub(super) fn press_capsule(&mut self, caps: Capsules, at: (f32, f32)) -> bool {
        // A click away dismisses the popover without starting a new crop.
        let Some((button, _)) = self.hit(caps, at) else {
            self.more = false;
            return caps.menu.is_some() || caps.contains(at.0, at.1);
        };
        if button != More {
            self.more = false;
        }
        self.activate_button(button);
        true
    }

    pub(super) fn activate_button(&mut self, button: Button) {
        use CaptureCommitAction as Commit;
        use EditorOutcome as Outcome;
        match button {
            SelectTool(tool) => self.set_tool(tool),
            Undo => self.undo(),
            Redo => self.redo(),
            Style => self.beautify.open = !self.beautify.open,
            More => self.more = !self.more,
            Customize => self.outcome = Some(Outcome::Customize),
            MaskColor => self.mask_input = Some(String::new()),
            Pii => {
                if self.require_recognition_region().is_some() {
                    if self.image_editor {
                        self.outcome = Some(Outcome::AutoRedactPii);
                    } else {
                        self.request_ocr(Outcome::AutoRedactPii);
                    }
                }
            }
            Cancel => self.outcome = Some(Outcome::Cancel),
            Pin => self.outcome = Some(Outcome::Commit(Commit::Pin)),
            Copy => self.outcome = Some(Outcome::Commit(Commit::CopyImage)),
            Save => self.save_png = crate::png_save::PngSave::Requested,
            Path => self.outcome = Some(Outcome::Commit(Commit::CopyPath)),
            Ocr => self.request_ocr(Outcome::Commit(Commit::RunOcr)),
            Qr => {
                if self.require_recognition_region().is_some() {
                    self.outcome = Some(Outcome::ScanQr);
                }
            }
            Translate => self.toggle_translate(),
            Scroll => self.start_live(CaptureIntent::ScrollSelect),
            Record => self.start_live(CaptureIntent::RecordSelect),
            Options => {
                self.beautify.open = true;
                self.style_options = true;
            }
            Swatch(rgb) => {
                let [_, r, g, b] = rgb.to_be_bytes();
                self.set_color([r, g, b]);
            }
            Width(w) => self.set_stroke_width(w),
            Preset(p) => self.beautify.preset = p,
            Mark => {
                self.beautify.watermark = match self.beautify.watermark {
                    Watermark::Off => Watermark::Badge,
                    Watermark::Badge => Watermark::Tiled,
                    Watermark::Tiled => Watermark::Off,
                }
            }
        }
    }
}

fn square(cell: Rect, side: f32) -> Rect {
    let side = side.min(cell.w).min(cell.h).max(0.);
    Rect::new(
        cell.x + (cell.w - side) * 0.5,
        cell.y + (cell.h - side) * 0.5,
        side,
        side,
    )
}

fn preset_rgb(p: doc::BeautifyPreset) -> u32 {
    use doc::BeautifyPreset::*;
    match p {
        Sunset => 0xfa6280,
        Ocean => 0x5879ff,
        Slate => 0x8a9db2,
        Emerald => 0x12b39d,
        CleanLight => 0xf7f8fb,
        CleanDark => 0x181b22,
    }
}

impl EditorOverlay {
    fn draw_button(&self, f: &mut Frame<'_>, button: Button, cell: Rect, hot: bool) {
        let c = self.chrome;
        let p = c.palette;
        let px = 1. / f.scale();
        let active = match button {
            SelectTool(tool) => tool == self.tool,
            Style => {
                self.beautify.open
                    || self.beautify.preset.is_some()
                    || self.beautify.watermark != Watermark::Off
            }
            More => self.more,
            Mark => self.beautify.watermark != Watermark::Off,
            Preset(preset) => self.beautify.preset == preset,
            Width(width) => self.style.stroke_width == width,
            Swatch(rgb) if self.tool == Tool::RedactBox => self.mask_rgb == rgb,
            Swatch(rgb) => self.style.color == opaque_bgra(rgb),
            MaskColor => !MASK_SWATCHES.contains(&self.mask_rgb),
            _ => false,
        };
        let pill = cell.inset(1., 1.);
        let ink = if button == Copy {
            f.rounded(
                pill,
                6.,
                if hot {
                    p.accent_fill.alpha(0.85)
                } else {
                    p.accent_fill
                },
            );
            c.on_accent
        } else if active {
            f.rounded(pill, 6., p.selected);
            p.accent
        } else {
            c.ink
        };
        if hot && button != Copy {
            f.rounded(pill, 6., p.hover);
        }
        let dot = match button {
            MaskColor if !MASK_SWATCHES.contains(&self.mask_rgb) => Some(self.mask_rgb),
            Swatch(rgb) => Some(rgb),
            Preset(Some(p)) => Some(preset_rgb(p)),
            _ => None,
        };
        if let Some(rgb) = dot {
            let color = Color::hex(rgb);
            if active {
                f.rounded(square(cell, 24.), 12., p.accent);
                f.rounded(square(cell, 21.), 11., p.capsule_bg);
            }
            let dot = square(cell, 18.);
            f.rounded(dot, 9., p.capsule_border);
            f.rounded(dot.inset(px, px), 9., color);
        } else if let Width(w) = button {
            f.rounded(square(cell, f32::from(w).max(2.)), 6., ink);
        } else {
            let icon = square(cell, 19.);
            draw_icon(
                f,
                button.icon(self.beautify.watermark),
                icon,
                ink,
                (icon.w / 12.).max(px),
            );
        }
    }

    pub(super) fn draw_capsules(&self, f: &mut Frame<'_>, caps: Capsules, hot: Option<Rect>) {
        let c = self.chrome;
        for row in [Some(caps.primary), caps.secondary].into_iter().flatten() {
            f.within_damage(row.rect, |f| {
                c.surface(f, row.rect);
                for split in row.breaks {
                    if split < row.count {
                        let x = row.cell(split).x - row.unit / 8.;
                        f.rect(
                            Rect::new(x, row.rect.y + 10., 1. / f.scale(), 20.),
                            c.palette.hairline,
                        );
                    }
                }
                for i in 0..row.count {
                    let cell = row.cell(i);
                    if f.damaged(cell) {
                        let button = self.button(row == caps.primary, i);
                        self.draw_button(f, button, cell, hot == Some(cell));
                    }
                }
            });
        }
        if let Some(menu) = caps.menu {
            f.within_damage(menu, |f| {
                let px = 1. / f.scale();
                f.rounded(menu, 8., c.palette.capsule_border);
                f.rounded(menu.inset(px, px), 8. - px, c.palette.elev_bg);
                for (i, &button) in self.toolbar.menu.iter().enumerate() {
                    let r = Capsules::menu_row(menu, i, self.toolbar.menu.len());
                    if !f.damaged(r) {
                        continue;
                    }
                    let (ink, icon_ink) = if hot == Some(r) {
                        f.rounded(r.inset(0., 1.), 6., c.palette.accent_fill);
                        (c.on_accent, c.on_accent)
                    } else {
                        (c.ink, c.muted)
                    };
                    let icon = square(Rect::new(r.x + 4., r.y, 24., r.h), 17.);
                    draw_icon(f, button.icon(self.beautify.watermark), icon, icon_ink, 1.5);
                    f.text(
                        Font::ui(13.),
                        (r.x + 34., r.y + r.h * 0.5 + 4.5),
                        button.label(self.locale),
                        ink,
                        r,
                    );
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_shortcut_starts_the_selection_without_a_mode_picker() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        let mut prefs = UiPreferencesDto::default();
        prefs.controls.shortcuts = vec![
            ("capture.action:scroll".into(), Some("f6".into())),
            ("capture.record-start".into(), Some("f8".into())),
        ];
        editor.apply_preferences(&prefs);
        editor.select_monitor();
        let region = editor.selection().unwrap();
        let mut ctx = cpui::Context::new(Theme::light());
        let mut screen = cpui::Offscreen::new(800., 560., 1.).unwrap();
        let mut press = |view: &mut EditorOverlay, key| {
            ctx.input.push_shortcut(cpui::Shortcut::new(key));
            ctx.frame(&mut screen, view);
            view.take_outcome()
        };
        assert_eq!(press(&mut editor, cpui::Key::F8), None);
        assert_eq!(
            press(&mut editor, cpui::Key::F6),
            Some(EditorOutcome::StartScroll { region })
        );
        #[cfg(feature = "media")]
        {
            editor.start_live(CaptureIntent::RecordSelect);
            assert_eq!(press(&mut editor, cpui::Key::F6), None);
            assert!(matches!(
                press(&mut editor, cpui::Key::F8),
                Some(EditorOutcome::StartRecord(options)) if options.region == region && !options.capture_audio
            ));
        }
    }

    #[test]
    fn default_capsule_has_fourteen_distinct_buttons_and_a_complete_menu() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        let screen = Rect::new(0., 0., 1200., 800.);
        let crop = Rect::new(20., 20., 1100., 400.);
        let core = [
            Tool::Select,
            Tool::Rect,
            Tool::Ellipse,
            Tool::Arrow,
            Tool::FreehandPen,
            Tool::Text,
            Tool::Mosaic,
            Tool::RedactBox,
        ];
        let caps = editor.capsules(screen, crop);
        assert_eq!(caps.primary.count, 14);
        let expected = core
            .map(SelectTool)
            .into_iter()
            .chain([Undo, Redo, More, Pin, Cancel, Copy]);
        for (i, button) in expected.enumerate() {
            assert!(editor.button(true, i) == button);
            assert!(!MENU.iter().any(|(item, _)| *item == button));
        }
        let center = |r: Rect| (r.x + r.w * 0.5, r.y + r.h * 0.5);
        editor.press_capsule(caps, center(caps.primary.cell(10)));
        let caps = editor.capsules(screen, crop);
        for (i, (button, _)) in MENU.into_iter().enumerate() {
            let at = center(Capsules::menu_row(
                caps.menu.unwrap(),
                i,
                editor.toolbar.menu.len(),
            ));
            assert!(editor.hit(caps, at).unwrap().0 == button);
        }
        editor.press_capsule(
            caps,
            center(Capsules::menu_row(
                caps.menu.unwrap(),
                editor
                    .toolbar
                    .menu
                    .iter()
                    .position(|b| *b == Style)
                    .unwrap(),
                editor.toolbar.menu.len(),
            )),
        );
        let caps = editor.capsules(screen, crop);
        assert!(editor.beautify.open && !editor.style_options);
        assert!(caps.secondary.unwrap().rect.contains(
            center(caps.primary.cell(10)).0,
            center(caps.secondary.unwrap().rect).1
        ));
        let prefs = UiPreferencesDto {
            hidden_tools: MENU.map(|(_, id)| id.to_owned()).to_vec(),
            ..Default::default()
        };
        prefs.validate().unwrap();
        editor.apply_preferences(&prefs);
        assert_eq!(editor.capsules(screen, crop).primary.count, 14 + MENU.len());
        for (i, (button, _)) in MENU.into_iter().enumerate() {
            assert!(editor.button(true, i + 10) == button);
        }
        assert!(editor.button(true, 10 + MENU.len()) == More);
        editor.set_tool(Tool::RedactBox);
        let row = editor.capsules(screen, crop).secondary.unwrap();
        assert!(editor.button(false, 0) == Swatch(0));
        assert!(!(0..row.count).any(|i| editor.button(false, i) == Pii));
    }

    #[test]
    fn mask_color_entry_stays_beyond_both_rows_and_outside_the_crop_when_there_is_room() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        editor.set_tool(Tool::RedactBox);
        let screen = Rect::new(0., 0., 1440., 900.);
        for (y, below) in [(145., true), (580., false)] {
            let crop = Rect::new(300., y, 640., 320.);
            let caps = editor.capsules(screen, crop);
            let colors = caps.secondary.unwrap().rect;
            let input = caps.popover_y(screen, 44.);
            assert!(input >= 0. && input + 44. <= screen.h);
            if below {
                assert!(input >= colors.bottom() && colors.y >= crop.bottom());
            } else {
                assert!(input + 44. <= colors.y && colors.bottom() <= crop.y);
            }
        }
    }

    #[test]
    fn masking_row_edits_hex_and_switches_modes_without_starting_a_scan() {
        let mut desc = crisp_ipc::probe::descriptor(crisp_core::Generation(1));
        (desc.width, desc.height, desc.stride, desc.byte_len) = (800, 560, 3200, 3200 * 560);
        let mut editor =
            EditorOverlay::from_overlay(Overlay::fixture_for(desc).unwrap(), vec![]).unwrap();
        editor.select_monitor();
        let screen = Rect::new(0., 0., 800., 560.);
        let mut ctx = cpui::Context::new(Theme::light());
        let mut target = cpui::Offscreen::new(screen.w, screen.h, 1.).unwrap();
        ctx.input.push_shortcut(cpui::Shortcut::new('x'));
        ctx.frame(&mut target, &mut editor);
        assert_eq!(editor.tool(), Tool::RedactBox);
        let click = |view: &mut EditorOverlay,
                     ctx: &mut cpui::Context,
                     target: &mut cpui::Offscreen,
                     button| {
            let row = view.capsules(screen, screen).secondary.unwrap();
            let cell = row.cell(
                (0..row.count)
                    .find(|&i| view.button(false, i) == button)
                    .unwrap(),
            );
            ctx.input.pointer = Some((cell.x + cell.w / 2., cell.y + cell.h / 2.));
            ctx.input.pressed = true;
            ctx.input.released = true;
            ctx.frame(target, view);
        };
        let row = editor.capsules(screen, screen).secondary.unwrap();
        assert_eq!(row.count, 11);
        assert!(editor.button(false, 0) == Swatch(0));
        assert!(editor.button(false, row.count - 1) == Pii);
        assert!(row.breaks.contains(&(row.count - 1)));
        click(&mut editor, &mut ctx, &mut target, Swatch(0xffffff));
        assert_eq!(editor.mask_style().color, [255; 4]);
        click(&mut editor, &mut ctx, &mut target, MaskColor);
        ctx.frame(&mut target, &mut editor);
        ctx.input.text = "#1A7bCE".into();
        ctx.frame(&mut target, &mut editor);
        assert_eq!(editor.mask_input.as_deref(), Some("#1A7bCE"));
        ctx.input.push_key(cpui::Key::Enter);
        ctx.frame(&mut target, &mut editor);
        assert!(editor.mask_input.is_none());
        assert_eq!(editor.mask_style().color, [206, 123, 26, 255]);
        click(&mut editor, &mut ctx, &mut target, MaskColor);
        ctx.frame(&mut target, &mut editor);
        ctx.input.text = "00000000".into();
        ctx.frame(&mut target, &mut editor);
        ctx.input.push_key(cpui::Key::Enter);
        ctx.frame(&mut target, &mut editor);
        assert!(editor.mask_input.is_some());
        ctx.input.push_key(cpui::Key::Escape);
        ctx.frame(&mut target, &mut editor);
        assert!(editor.mask_input.is_none());
        for mode in [Tool::Mosaic, Tool::GaussianBlur, Tool::RedactBox] {
            click(&mut editor, &mut ctx, &mut target, SelectTool(mode));
            assert_eq!(editor.tool(), mode);
            assert!(!editor.has_outcome());
        }
        assert_eq!(editor.mask_style().color, [206, 123, 26, 255]);
        assert!(editor.document().layers().is_empty());
        click(&mut editor, &mut ctx, &mut target, Pii);
        assert_eq!(editor.take_outcome(), Some(EditorOutcome::AutoRedactPii));
    }

    #[test]
    fn qr_scan_requires_an_explicit_selection_or_open_image() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        editor.activate_button(Qr);
        assert_eq!(editor.take_outcome(), None);
        editor.set_tool(Tool::Arrow);
        editor.activate_button(Qr);
        assert_eq!(editor.take_outcome(), None);
        editor.edit_image();
        editor.activate_button(Qr);
        assert_eq!(editor.take_outcome(), Some(EditorOutcome::ScanQr));
    }

    #[test]
    fn hidden_mask_actions_stay_bindable_and_scan_needs_a_committed_nontrivial_crop() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        let mut prefs = UiPreferencesDto::default();
        prefs.controls.toolbar = vec![("action:pii".into(), Hidden), ("Mosaic".into(), Hidden)];
        prefs.controls.shortcuts = vec![("capture.action:pii".into(), Some("f6".into()))];
        prefs.language = crisp_ipc::UiLanguageDto::ZhCn;
        editor.apply_preferences(&prefs);
        let mut ctx = cpui::Context::new(Theme::light());
        let mut target = cpui::Offscreen::new(800., 560., 1.).unwrap();
        let mut scan = |view: &mut EditorOverlay| {
            ctx.input.push_shortcut(cpui::Shortcut::new(cpui::Key::F6));
            ctx.frame(&mut target, view);
            view.take_outcome()
        };
        assert_eq!(scan(&mut editor), None);
        assert_eq!(editor.notice, "请先框选区域");
        editor.set_tool(Tool::RedactBox);
        assert_eq!(scan(&mut editor), None);
        assert_eq!(editor.notice, "请先框选区域");
        editor.nudge(Direction::Left, false);
        assert_eq!(scan(&mut editor), None);
        let screen = Rect::new(0., 0., 800., 560.);
        let row = editor.capsules(screen, screen).secondary.unwrap();
        for i in 0..row.count {
            assert!(!matches!(
                editor.button(false, i),
                Pii | SelectTool(Tool::Mosaic)
            ));
        }
        assert!(!editor.toolbar.menu.contains(&Pii));
        assert!(!editor.toolbar.bar.contains(&Pii));
        editor.set_tool(Tool::Select);
        editor.pointer_down(PointI32::default());
        editor.pointer_up(PointI32 { x: 5119, y: 0 }).unwrap();
        assert_eq!(scan(&mut editor), None);
        editor.select_monitor();
        assert_eq!(scan(&mut editor), Some(EditorOutcome::AutoRedactPii));
    }

    #[test]
    fn customized_buttons_are_unique_and_clickable_in_their_saved_order() {
        let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
        let screen = Rect::new(0., 0., 720., 420.);
        let center = |cell: Rect| (cell.x + cell.w / 2., cell.y + cell.h / 2.);
        for placement in [Bar, Menu, Hidden] {
            let mut prefs = UiPreferencesDto::default();
            prefs.controls.toolbar = items().map(|(_, id)| (id.to_owned(), placement)).collect();
            prefs.controls.toolbar.reverse();
            editor.apply_preferences(&prefs);
            let caps = editor.capsules(screen, screen);
            let ordered: Vec<_> = items().map(|(button, _)| button).collect();
            let visible: Vec<_> = editor
                .toolbar
                .bar
                .iter()
                .copied()
                .filter(|&b| b != More)
                .chain(
                    editor
                        .toolbar
                        .menu
                        .iter()
                        .copied()
                        .filter(|&b| b != Customize),
                )
                .collect();
            if placement == Hidden {
                assert!(visible.is_empty());
            } else {
                assert!(visible.into_iter().eq(ordered.into_iter().rev()));
            }
            for (index, button) in editor.toolbar.bar.iter().enumerate() {
                assert!(
                    editor
                        .hit(caps, center(caps.primary.cell(index)))
                        .unwrap()
                        .0
                        == *button
                );
            }
            let more = editor.toolbar.bar.iter().position(|&b| b == More).unwrap();
            editor.press_capsule(caps, center(caps.primary.cell(more)));
            let caps = editor.capsules(screen, screen);
            let menu = caps.menu.unwrap();
            assert_eq!(menu.intersect(caps.primary.rect).h, 0.);
            for (i, button) in editor.toolbar.menu.iter().enumerate() {
                let rect = Capsules::menu_row(menu, i, editor.toolbar.menu.len());
                assert!(editor.hit(caps, center(rect)).unwrap().0 == *button);
            }
            let last = editor.toolbar.menu.len() - 1;
            editor.press_capsule(caps, center(Capsules::menu_row(menu, last, last + 1)));
            assert_eq!(editor.take_outcome(), Some(EditorOutcome::Customize));
        }
    }

    #[test]
    fn tiny_image_hits_the_visible_row_and_gets_room_for_the_menu() {
        let mut d = crisp_ipc::probe::descriptor(crisp_core::Generation(1));
        (d.width, d.height, d.stride, d.byte_len) = (320, 80, 1280, 102400);
        let source = Overlay::fixture_for(d).unwrap();
        let mut editor = EditorOverlay::from_overlay(source, vec![]).unwrap();
        editor.set_capture_intent(CaptureIntent::Recall { offset: 0 });
        editor.set_tool(Tool::Rect);
        let screen = Rect::new(0., 0., 320., 80.);
        let caps = editor.capsules(screen, screen);
        let row = caps.secondary.unwrap();
        let overlap = row.rect.intersect(caps.primary.rect);
        let x = row.cell(1).x + 4.;
        assert!(overlap.contains(x, overlap.y + 6.));
        assert!(matches!(
            editor.hit(caps, (x, overlap.y + 6.)),
            Some((Swatch(_), _))
        ));
        assert!(editor.hit(caps, (x, overlap.y + 2.)).is_none());
        let opts = editor.options();
        assert!(opts.centered && opts.layer_overlay.is_none());
        let viewport = Rect::new(0., 0., opts.size.0, opts.size.1);
        let caps = editor.capsules(viewport, screen);
        assert_eq!(
            caps.secondary.unwrap().rect.intersect(caps.primary.rect).h,
            0.
        );
        editor.more = true;
        let caps = editor.capsules(viewport, screen);
        assert_eq!(caps.menu.unwrap().intersect(caps.primary.rect).h, 0.);
    }
}
