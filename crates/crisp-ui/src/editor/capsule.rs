//! Layout, hit testing and painting share logical rectangles. No retained
//! buttons or bitmap backing stores are needed on the capture surface.
use super::*;
use crate::{
    i18n::{Action, action_label, t},
    theme::{WincPalette, draw_icon, palette_for},
};
use cpui::{Font, Frame, IconName, SurfaceColorSpace, Theme};

const SWATCHES: [u32; 6] = [0xf24955, 0xffc849, 0x23ca87, 0x3686ff, 0xffffff, 0x101318];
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
    hover: Color,
    selected: Color,
    on_accent: Color,
}

impl Chrome {
    pub fn new(theme: UiThemeDto, colors: Theme, space: SurfaceColorSpace) -> Self {
        let mut palette = palette_for(theme, colors.is_dark());
        palette.capsule_bg = space.ui_color(palette.capsule_bg);
        palette.capsule_border = space.ui_color(palette.capsule_border);
        palette.hairline = space.ui_color(palette.hairline);
        palette.accent = space.ui_color(palette.accent);
        Self {
            palette,
            ink: space.ui_color(colors.foreground),
            muted: space.ui_color(colors.muted_foreground),
            hover: space.ui_color(colors.foreground.alpha(0.09)),
            selected: space.ui_color(colors.selection),
            on_accent: space.ui_color(colors.accent_foreground),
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
enum Button {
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
    Translate,
    Scroll,
    Record,
    Options,
    Swatch(u32),
    Width(u16),
    Preset(Option<doc::BeautifyPreset>),
    Mark,
}
use Button::*;

// The menu remains complete when a user explicitly pins an action.
const MENU: [(Button, &str); 8] = [
    (Save, "action:save"),
    (Path, "action:path"),
    (Ocr, "action:ocr"),
    (Translate, "action:translate"),
    (Style, "action:style"),
    (Pii, "action:pii"),
    (Scroll, "action:scroll"),
    (Record, "action:record"),
];

pub(crate) fn quick_actions(l: Locale) -> [(&'static str, &'static str); MENU.len()] {
    MENU.map(|(button, id)| (id, button.label(l)))
}

pub(super) fn pinned_actions(prefs: &UiPreferencesDto) -> u8 {
    let mut mask = 0;
    for (i, (_, id)) in MENU.iter().enumerate() {
        if prefs.hidden_tools.iter().any(|entry| entry == id) {
            mask |= 1 << i;
        }
    }
    mask
}

fn actions(pinned: u8) -> impl Iterator<Item = Button> {
    [Undo, Redo]
        .into_iter()
        .chain(
            MENU.into_iter()
                .enumerate()
                .filter_map(move |(i, (button, _))| (pinned & (1 << i) != 0).then_some(button)),
        )
        .chain([More, Pin, Cancel, Copy])
}

impl Button {
    fn icon(self, watermark: Watermark) -> IconName {
        match self {
            SelectTool(tool) => tool.icon(),
            Undo => IconName::Undo,
            Redo => IconName::Redo,
            Style => IconName::Palette,
            Pii => IconName::ShieldCheck,
            More => IconName::More,
            Pin => IconName::Pin,
            Cancel => IconName::Close,
            Copy => IconName::Check,
            Save => IconName::Save,
            Path => IconName::Link,
            Ocr => IconName::FileSearch,
            Translate => IconName::Globe,
            Scroll => IconName::ListOrdered,
            Record => IconName::Video,
            Options => IconName::Settings,
            Preset(None) => IconName::Ban,
            Mark => match watermark {
                Watermark::Off => IconName::Type,
                Watermark::Badge => IconName::Tag,
                Watermark::Tiled => IconName::Table,
            },
            Swatch(_) | Width(_) | Preset(Some(_)) => unreachable!("drawn as dots"),
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Save => t(locale, "保存 PNG", "Save PNG"),
            Path => action_label(locale, Action::CopyPath),
            Ocr => t(locale, "识别文字 (OCR)", "Recognize text (OCR)"),
            Translate => action_label(locale, Action::Translate),
            Scroll => t(locale, "滚动长截图", "Scroll Capture"),
            Record => t(locale, "区域录屏", "Record Region"),
            Style => t(locale, "美化与水印", "Beautify / watermark"),
            Pii => t(locale, "检测并遮盖隐私信息", "Detect and hide PII"),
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
    pub fn contains(self, x: f32, y: f32) -> bool {
        self.primary.rect.contains(x, y)
            || self.secondary.is_some_and(|r| r.rect.contains(x, y))
            || self.menu.is_some_and(|r| r.contains(x, y))
    }

    fn menu_row(menu: Rect, i: usize) -> Rect {
        let inner = menu.inset(4., 4.);
        let h = inner.h / MENU.len() as f32;
        Rect::new(inner.x, inner.y + i as f32 * h, inner.w, h)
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
        let tools = self.visible_tools.len();
        let more = tools + 2 + self.pinned.count_ones() as usize;
        let primary = Row::new(screen, crop.right(), y, more + 4, [tools, more, more + 1]);
        let secondary = if self.more {
            None
        } else if self.beautify.open || self.tool != Tool::Select {
            let (count, split, anchor) = if self.beautify.open {
                let anchor = actions(self.pinned)
                    .position(|button| button == Style)
                    .map_or(more, |i| tools + i);
                (9, 7, anchor)
            } else {
                let i = self
                    .visible_tools
                    .iter()
                    .position(|&(t, _)| t == self.tool)
                    .unwrap_or(more);
                match self.tool {
                    Tool::Mosaic | Tool::GaussianBlur => (4, 4, i),
                    Tool::RedactBox => (1, 1, i),
                    Tool::Spotlight => (6, 6, i),
                    _ => (10, 6, i),
                }
            };
            let y = adjacent(screen, primary.rect, HEIGHT, below);
            let mut row = Row::new(screen, screen.w, y, count, [split, count, count]);
            let cell = primary.cell(anchor);
            row.rect.x = (cell.x + (cell.w - row.rect.w) / 2.)
                .clamp(
                    primary.rect.x,
                    (primary.rect.right() - row.rect.w).max(primary.rect.x),
                )
                .min(screen.w - row.rect.w);
            Some(row)
        } else {
            None
        };
        let menu = self.more.then(|| {
            let w = 212_f32.min(screen.w);
            let room = primary.rect.y.max(screen.h - primary.rect.bottom()) - GAP;
            let h = (MENU.len() as f32 * 30. + 8.).min(room.max(0.));
            let x = (primary.cell(more).right() - w).clamp(0., screen.w - w);
            Rect::new(x, adjacent(screen, primary.rect, h, below), w, h)
        });
        Capsules {
            primary,
            secondary,
            menu,
        }
    }

    fn button(&self, primary: bool, i: usize) -> Button {
        if primary {
            return self.visible_tools.get(i).map_or_else(
                || {
                    actions(self.pinned)
                        .nth(i - self.visible_tools.len())
                        .unwrap()
                },
                |&(tool, _)| SelectTool(tool),
            );
        }
        if self.beautify.open {
            return match i {
                0 => Preset(None),
                1..=6 => Preset(Some(PRESETS[i - 1].0)),
                7 => Mark,
                _ => Options,
            };
        }
        match self.tool {
            Tool::Mosaic | Tool::GaussianBlur => Width(WIDTHS[i]),
            Tool::RedactBox => Pii,
            _ if i < SWATCHES.len() => Swatch(SWATCHES[i]),
            _ => Width(WIDTHS[i - SWATCHES.len()]),
        }
    }

    fn hit(&self, caps: Capsules, (x, y): (f32, f32)) -> Option<(Button, Rect)> {
        if let Some(menu) = caps.menu
            && menu.contains(x, y)
        {
            return MENU
                .into_iter()
                .enumerate()
                .map(|(i, (button, _))| (button, Capsules::menu_row(menu, i)))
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

    pub(super) fn hovered(&self, caps: Capsules, at: (f32, f32)) -> Option<Rect> {
        self.hit(caps, at).map(|(_, rect)| rect)
    }

    pub(super) fn press_capsule(&mut self, caps: Capsules, at: (f32, f32)) -> bool {
        // A click away dismisses the popover without starting a new crop.
        self.more = false;
        let Some((button, _)) = self.hit(caps, at) else {
            return caps.menu.is_some() || caps.contains(at.0, at.1);
        };
        use CaptureCommitAction as Commit;
        use EditorOutcome as Outcome;
        match button {
            SelectTool(tool) => self.set_tool(tool),
            Undo => self.undo(),
            Redo => self.redo(),
            Style => self.beautify.open = !self.beautify.open,
            More => self.more = caps.menu.is_none(),
            Pii => self.outcome = Some(Outcome::AutoRedactPii),
            Cancel => self.outcome = Some(Outcome::Cancel),
            Pin => self.outcome = Some(Outcome::Commit(Commit::Pin)),
            Copy => self.outcome = Some(Outcome::Commit(Commit::CopyImage)),
            Save => self.outcome = Some(Outcome::Commit(Commit::SavePng(None))),
            Path => self.outcome = Some(Outcome::Commit(Commit::CopyPath)),
            Ocr => self.outcome = Some(Outcome::Commit(Commit::RunOcr)),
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
        true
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
            Swatch(rgb) => {
                let [b, g, r, _] = self.style.color;
                let color = self.source.space().ui_color(Color::hex(rgb));
                [r, g, b] == [color.r, color.g, color.b].map(|v| (v * 255.).round() as u8)
            }
            _ => false,
        };
        let pill = cell.inset(1., 1.);
        let ink = if button == Copy {
            f.rounded(pill, 7., p.accent);
            c.on_accent
        } else if active {
            f.rounded(pill, 6., c.selected);
            p.accent
        } else {
            c.ink
        };
        if hot {
            f.rounded(pill, 6., c.hover);
        }
        let dot = match button {
            Swatch(rgb) => Some(rgb),
            Preset(Some(p)) => Some(preset_rgb(p)),
            _ => None,
        };
        if let Some(rgb) = dot {
            let color = self.source.space().ui_color(Color::hex(rgb));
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
            let icon = square(cell, 24.);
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
                c.surface(f, menu);
                for (i, (button, _)) in MENU.into_iter().enumerate() {
                    let r = Capsules::menu_row(menu, i);
                    if !f.damaged(r) {
                        continue;
                    }
                    if hot == Some(r) {
                        f.rounded(r, 5., c.hover);
                    }
                    let icon = square(Rect::new(r.x + 4., r.y, 24., r.h), 17.);
                    draw_icon(f, button.icon(self.beautify.watermark), icon, c.muted, 1.5);
                    f.text(
                        Font::ui(13.),
                        (r.x + 34., r.y + r.h * 0.5 + 4.5),
                        button.label(self.locale),
                        c.ink,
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
            let at = center(Capsules::menu_row(caps.menu.unwrap(), i));
            assert!(editor.hit(caps, at).unwrap().0 == button);
        }
        editor.press_capsule(caps, center(Capsules::menu_row(caps.menu.unwrap(), 4)));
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
        assert_eq!(editor.capsules(screen, crop).primary.count, 22);
        for (i, (button, _)) in MENU.into_iter().enumerate() {
            assert!(editor.button(true, i + 10) == button);
        }
        assert!(editor.button(true, 18) == More);
        editor.set_tool(Tool::RedactBox);
        assert!(editor.button(false, 0) == Pii);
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
