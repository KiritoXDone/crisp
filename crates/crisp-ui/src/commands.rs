//! Commands are scoped to one focused native window. Persist stable ids, never
//! translated button text or platform-specific keycap glyphs.
use crate::{
    editor::{
        Watermark,
        capsule::{self, Button},
    },
    i18n::{Locale, t},
};
use cpui::{IconName as I, Shortcut, Ui};
use crisp_ipc::{SHORTCUT_SEPARATOR, UiControlsDto};
use std::{fmt, time::Duration};

#[cfg(test)]
mod tests;

pub(crate) fn global_key(value: &str) -> Option<Shortcut> {
    let first = value.split(SHORTCUT_SEPARATOR).next()?;
    Shortcut::parse(
        &first
            .replace("MacCtrl+", "Ctrl+")
            .replace("Super+", "Cmd+")
            .replace('+', "-"),
    )
}

/// One keycap can be a single accelerator or a two-stroke window chord.
/// See Winc v0.4.0, winc-app/src/app/{input/keyboard,settings/shortcuts}.rs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chord(pub Shortcut, pub Option<Shortcut>);

impl Chord {
    pub fn parse(text: &str) -> Option<Self> {
        match text.split_once(' ') {
            Some((first, second)) => Some(Self(
                Shortcut::parse(first)?,
                Some(Shortcut::parse(second)?),
            )),
            None => Some(Self(Shortcut::parse(text)?, None)),
        }
    }

    pub fn encode(self) -> Option<String> {
        let mut text = self.0.to_text()?;
        if let Some(next) = self.1 {
            text.push(' ');
            text.push_str(&next.to_text()?);
        }
        Some(text)
    }

    pub fn next(previous: Option<Self>, stroke: Shortcut) -> Self {
        match previous {
            Some(Self(first, None)) => Self(first, Some(stroke)),
            _ => Self(stroke, None),
        }
    }

    pub fn conflicts(self, other: Self) -> bool {
        self.0 == other.0 && (self.1.is_none() || other.1.is_none() || self.1 == other.1)
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, writer: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(writer, "{}", self.0)?;
        if let Some(next) = self.1 {
            write!(writer, " {next}")?;
        }
        Ok(())
    }
}

fn overrides<'a>(
    controls: &'a UiControlsDto,
    scope: &str,
) -> impl Iterator<Item = (Chord, &'a str)> + Clone {
    controls
        .shortcuts
        .iter()
        .filter_map(move |(name, keys)| {
            let (window, id) = name.split_once('.')?;
            (scope == window).then_some((id, keys.as_deref()?))
        })
        .flat_map(|(id, keys)| {
            keys.split(SHORTCUT_SEPARATOR)
                .filter_map(Chord::parse)
                .map(move |key| (key, id))
        })
}

pub(crate) fn bindings<'a>(
    controls: &'a UiControlsDto,
    scope: &str,
    id: &str,
    default: Option<Shortcut>,
) -> impl Iterator<Item = Chord> + use<'a> {
    let custom = controls
        .shortcuts
        .iter()
        .find(|(key, _)| key.split_once('.') == Some((scope, id)));
    let aliases = custom.and_then(|(_, value)| value.as_deref());
    // A saved override can predate a newly introduced default.
    let fallback = default.filter(|key| {
        custom.is_none() && !overrides(controls, scope).any(|(chord, _)| chord.0 == *key)
    });
    aliases
        .into_iter()
        .flat_map(|keys| keys.split(SHORTCUT_SEPARATOR))
        .filter_map(Chord::parse)
        .chain(fallback.map(|key| Chord(key, None)))
}

/// Show the first binding, including both strokes of a chord.
pub(crate) fn binding(
    controls: &UiControlsDto,
    scope: &str,
    id: &str,
    default: Option<Shortcut>,
) -> Option<Chord> {
    bindings(controls, scope, id, default).next()
}

const CHORD_TIMEOUT: Duration = Duration::from_secs(5);

/// Only the focused CPUI window retains a prefix. Changing window, entering
/// composition, using the pointer or hiding this scope discards it.
pub(crate) fn resolve<T: Copy>(
    ui: &mut Ui<'_>,
    scope: &str,
    bindings: impl Iterator<Item = (Chord, T)> + Clone,
) -> Option<T> {
    let now = ui.elapsed();
    let mut pending: Option<(Shortcut, Duration)> = ui.local(("chord", scope), || None);
    let input = ui.input();
    let active = ui.window_focused() && input.preedit.is_empty() && !input.cancel;
    if !active || input.pressed || input.secondary || pending.is_some_and(|(_, until)| now >= until)
    {
        pending = None;
    }
    let mut hit = None;
    if active {
        for &stroke in input.shortcuts.iter().filter(|k| ui.shortcut_pressed(**k)) {
            if let Some((first, _)) = pending.take() {
                hit = bindings
                    .clone()
                    .find(|(k, _)| *k == Chord(first, Some(stroke)))
                    .map(|(_, id)| id);
                if hit.is_some() {
                    break;
                }
            }
            if let Some((key, id)) = bindings.clone().find(|(k, _)| k.0 == stroke) {
                if key.1.is_some() {
                    pending = Some((stroke, now + CHORD_TIMEOUT));
                } else {
                    hit = Some(id);
                    break;
                }
            }
        }
    }
    ui.local_mut(("chord", scope), || None, |slot| *slot = pending);
    hit
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Keys<'a> {
    scope: &'static str,
    controls: Option<&'a UiControlsDto>,
    pub command: Option<&'a str>,
}

impl<'a> Keys<'a> {
    pub fn new(ui: &mut Ui<'_>, controls: &'a UiControlsDto, scope: &'static str) -> Self {
        Self {
            scope,
            controls: Some(controls),
            command: resolve(ui, scope, overrides(controls, scope)),
        }
    }
    pub fn capture_disabled(self) -> bool {
        self.controls
            .is_some_and(|controls| controls.disable_capture)
    }

    pub fn on(self, id: &str) -> bool {
        self.command == Some(id)
    }
    pub fn hint(self, id: &str, default: Shortcut) -> Option<Chord> {
        match self.controls {
            Some(controls) if controls.hide_key_hints => None,
            Some(controls) => binding(controls, self.scope, id, Some(default)),
            None => Some(Chord(default, None)),
        }
    }
    pub fn hit(self, id: &str, default: bool) -> bool {
        self.on(id)
            || (default
                && self.command.is_none()
                && !self.controls.is_some_and(|controls| {
                    controls
                        .shortcuts
                        .iter()
                        .any(|(key, _)| key.split_once('.') == Some((self.scope, id)))
                }))
    }
}

pub(crate) const SCOPES: &[(&str, &str, &str)] = &[
    ("capture", "截图与标注", "Capture & markup"),
    ("record", "录屏", "Recording"),
    ("history", "剪贴板", "Clipboard"),
    ("pin", "贴图", "Pin"),
    ("shelf", "暂存架", "Shelf"),
    ("collage", "拼图与切图", "Collage"),
    ("draw", "屏幕书写", "Screen drawing"),
    ("translate", "识别与翻译", "Translation"),
    ("trim", "录屏裁剪", "Recording preview"),
    ("app", "通用", "General"),
];

pub(crate) struct Item {
    pub id: &'static str,
    pub icon: I,
    pub label: &'static str,
    pub default: Option<Shortcut>,
}

// One registry for settings, visible-row keycaps and dispatch. The index is
// relative to the first visible entry, excluding date headers.
pub(crate) struct Numbered {
    pub id: [&'static str; 2],
    pub digit: char,
    zh: [&'static str; 2],
    en: [&'static str; 2],
}

macro_rules! numbered {
    ($n:literal) => {
        Numbered {
            id: [concat!("copy-", $n), concat!("plain-", $n)],
            digit: (b'0' + $n) as char,
            zh: [
                concat!("复制第 ", $n, " 条"),
                concat!("纯文本复制第 ", $n, " 条"),
            ],
            en: [
                concat!("Copy visible item ", $n),
                concat!("Copy as plain text ", $n),
            ],
        }
    };
}

pub(crate) const NUMBERED: [Numbered; 9] = [
    numbered!(1),
    numbered!(2),
    numbered!(3),
    numbered!(4),
    numbered!(5),
    numbered!(6),
    numbered!(7),
    numbered!(8),
    numbered!(9),
];

impl Numbered {
    pub fn key(&self, plain: bool) -> Shortcut {
        let key = Shortcut::command(self.digit);
        if plain { key.shift() } else { key }
    }
}

pub(crate) fn list(scope: &str, l: Locale) -> Vec<Item> {
    if scope == "capture" {
        return capsule::items()
            .chain([
                (Button::More, "more"),
                (Button::Customize, "customize"),
                (Button::Options, "options"),
                (Button::Mark, "watermark"),
            ])
            .map(|(b, id)| Item {
                id,
                icon: b.icon(Watermark::Off),
                label: match b {
                    Button::Scroll => t(l, "对选区长截图", "Scroll selected region"),
                    Button::Record => t(l, "录制选区", "Record selection"),
                    _ => b.label(l),
                },
                default: b.default_key(),
            })
            .chain([
                Item {
                    id: "cycle",
                    icon: I::Refresh,
                    label: t(l, "切换窗口或颜色格式", "Cycle window or color format"),
                    default: Some(Shortcut::new(cpui::Key::Tab)),
                },
                Item {
                    id: "color",
                    icon: I::Palette,
                    label: t(l, "复制指针处颜色", "Copy sampled color"),
                    default: Some(Shortcut::new('c')),
                },
                Item {
                    id: "scroll-manual",
                    icon: I::ArrowDown,
                    label: t(l, "开始手动滚动", "Start manual scroll"),
                    default: None,
                },
                Item {
                    id: "scroll-auto",
                    icon: I::ArrowDown,
                    label: t(l, "开始自动滚动", "Start auto-scroll"),
                    default: None,
                },
                Item {
                    id: "record-start",
                    icon: I::Video,
                    label: t(l, "开始录制", "Start recording"),
                    default: None,
                },
                #[cfg(any(
                    all(any(target_os = "macos", windows), feature = "hardware-mp4"),
                    all(target_os = "linux", feature = "linux-ffmpeg")
                ))]
                Item {
                    id: "record-audio",
                    icon: I::Volume,
                    label: t(l, "录制系统音频", "Record system audio"),
                    default: None,
                },
            ])
            .collect();
    }
    let entries: &[(&str, I, &str, &str, &str)] = match scope {
        "history" => &[
            ("search", I::Search, "搜索", "Find", "mod-f"),
            (
                "substring",
                I::Search,
                "尝试子串搜索",
                "Try substring search",
                "",
            ),
            (
                "semantic",
                I::Search,
                "尝试语义搜索",
                "Try semantic search",
                "",
            ),
            (
                "pause",
                I::Pause,
                "暂停或继续记录",
                "Pause or resume history",
                "",
            ),
            (
                "paste",
                I::ClipboardCheck,
                "复制并关闭",
                "Copy & close",
                "enter",
            ),
            (
                "secondary",
                I::Type,
                "纯文本或 OCR",
                "Plain text or OCR",
                "shift-enter",
            ),
            ("copy", I::Copy, "复制", "Copy", ""),
            ("path", I::Terminal, "复制路径", "Copy path", ""),
            ("favorite", I::Star, "收藏或取消收藏", "Favorite", "mod-d"),
            ("pin", I::Pin, "置顶或取消置顶", "Pin item", "mod-p"),
            ("stage", I::Layers, "暂存", "Stage", ""),
            ("info", I::Info, "属性与原始格式", "Info", ""),
            ("tags", I::Tag, "归档与标签", "Tag & Folder", ""),
            ("tag-add", I::Plus, "添加标签", "Add tag", ""),
            ("tag-remove", I::Minus, "移除标签", "Remove tag", ""),
            ("root", I::Folder, "移至根目录", "Move to root", ""),
            (
                "snippet-set",
                I::Zap,
                "设置快捷短语",
                "Set snippet shortcut",
                "",
            ),
            ("snippet-remove", I::Trash, "移除片段", "Remove snippet", ""),
            ("copy-ocr", I::Copy, "复制 OCR 文字", "Copy OCR text", ""),
            (
                "ocr-prev",
                I::SkipBack,
                "上一处 OCR 匹配",
                "Previous OCR match",
                "",
            ),
            (
                "ocr-next",
                I::SkipForward,
                "下一处 OCR 匹配",
                "Next OCR match",
                "",
            ),
            (
                "ocr-fit",
                I::ZoomOut,
                "显示全部 OCR 匹配",
                "Show all OCR matches",
                "",
            ),
            ("hex", I::Palette, "复制 HEX", "Copy HEX", ""),
            ("rgb", I::Palette, "复制 RGB", "Copy RGB", ""),
            ("hsl", I::Palette, "复制 HSL", "Copy HSL", ""),
            ("oklch", I::Palette, "复制 OKLCH", "Copy OKLCH", ""),
            ("transform", I::Format, "文本处理", "Transform", ""),
            ("enqueue", I::Plus, "加入粘贴队列", "Enqueue", ""),
            ("next", I::ClipboardCheck, "复制下一条", "Copy next", ""),
            ("clear-queue", I::Trash, "清空粘贴队列", "Clear queue", ""),
            (
                "refresh-queue",
                I::Refresh,
                "刷新粘贴队列",
                "Refresh queue",
                "",
            ),
            ("delete", I::Trash, "删除记录", "Delete item", "delete"),
            (
                "sidebar",
                I::Sidebar,
                "展开或收起侧栏",
                "Toggle sidebar",
                "",
            ),
            (
                "preview",
                I::PanelRight,
                "展开或收起预览",
                "Toggle preview",
                "",
            ),
            ("refresh", I::Refresh, "刷新记录", "Refresh history", ""),
            (
                "launcher",
                I::Modules,
                "启动器 · 最近截图",
                "Launcher · Recent captures",
                "",
            ),
            ("snippets", I::Zap, "快捷片段", "Snippets", ""),
            ("queue", I::ListOrdered, "粘贴队列", "Paste queue", ""),
            ("all", I::List, "全部", "All", ""),
            ("images", I::Image, "图片", "Images", ""),
            ("text", I::Type, "文本", "Text", ""),
            ("favorites", I::Star, "收藏列表", "Favorites", ""),
            ("settings", I::Settings, "设置", "Settings", ""),
        ],
        "pin" => &[
            ("in", I::ZoomIn, "放大", "Zoom in", "="),
            ("out", I::ZoomOut, "缩小", "Zoom out", ""),
            ("reset", I::RotateCcw, "原始大小", "Actual size", "0"),
            (
                "lighter",
                I::Droplet,
                "降低不透明度",
                "Decrease opacity",
                "[",
            ),
            (
                "darker",
                I::Contrast,
                "提高不透明度",
                "Increase opacity",
                "]",
            ),
            ("annotate", I::PenTool, "快速标注", "Quick annotate", ""),
            ("arrow", I::ArrowUpRight, "箭头", "Arrow", ""),
            ("pen", I::PenTool, "画笔", "Pen", ""),
            ("highlight", I::Highlight, "荧光笔", "Highlighter", ""),
            ("mosaic", I::Modules, "马赛克", "Mosaic", ""),
            (
                "clear-annotations",
                I::Trash,
                "清空标注",
                "Clear annotations",
                "",
            ),
            ("edit", I::Edit, "完整编辑器", "Full editor", ""),
            ("ocr", I::FileSearch, "识别文字", "Recognize text", ""),
            (
                "live-text",
                I::Type,
                "允许拖选图中文字",
                "Toggle text selection",
                "",
            ),
            (
                "translate-selection",
                I::Globe,
                "翻译选中文字",
                "Translate selection",
                "",
            ),
            (
                "clear-selection",
                I::Close,
                "清除文字选择",
                "Clear text selection",
                "",
            ),
            (
                "translate",
                I::Globe,
                "翻译识别结果",
                "Translate recognized text",
                "",
            ),
            ("original", I::Image, "显示原图", "Original", ""),
            ("in-place", I::Globe, "显示译文", "Show translation", ""),
            ("compare", I::SplitView, "原文译文对照", "Compare", ""),
            (
                "selection",
                I::Copy,
                "复制选中文字",
                "Copy selection",
                "mod-c",
            ),
            ("file-path", I::Link, "复制文件路径", "Copy file path", ""),
            ("reveal", I::FolderOpen, "显示文件", "Reveal file", ""),
            ("save", I::Save, "保存贴图", "Save pin as PNG", "mod-s"),
            (
                "workspace-list",
                I::List,
                "工作区列表",
                "List workspaces",
                "",
            ),
            (
                "workspace-save",
                I::Save,
                "保存工作区",
                "Save workspace",
                "",
            ),
            (
                "workspace-restore",
                I::FolderOpen,
                "恢复工作区",
                "Restore workspace",
                "",
            ),
            ("undo", I::Undo, "撤销", "Undo", "mod-z"),
            ("redo", I::Redo, "重做", "Redo", "mod-shift-z"),
            ("pass", I::Mouse, "鼠标穿透", "Click through", ""),
            ("close", I::Close, "关闭贴图", "Close pin", ""),
        ],
        "shelf" => &[
            ("select-all", I::List, "全选图片", "Select all images", ""),
            ("deselect", I::Close, "取消选择", "Deselect images", ""),
            (
                "prev",
                I::SkipBack,
                "选择上一项",
                "Select previous item",
                "",
            ),
            ("next", I::SkipForward, "选择下一项", "Select next item", ""),
            (
                "move-left",
                I::SkipBack,
                "向左移动选中项",
                "Move selected item left",
                "",
            ),
            (
                "move-right",
                I::SkipForward,
                "向右移动选中项",
                "Move selected item right",
                "",
            ),
            ("copy", I::Copy, "复制选中项", "Copy selected item", ""),
            ("pin", I::Pin, "置顶选中项", "Pin selected item", ""),
            ("remove", I::Trash, "移除选中项", "Remove selected item", ""),
            ("collage", I::SplitView, "拼图", "Collage", ""),
            ("clear", I::Trash, "清空暂存架", "Clear shelf", ""),
            ("close", I::Close, "关闭暂存架", "Close shelf", ""),
        ],
        "collage" => &[
            ("add", I::Plus, "添加 PNG", "Add PNGs", ""),
            (
                "prev",
                I::SkipBack,
                "选择上一张图像",
                "Select previous image",
                "",
            ),
            (
                "next",
                I::SkipForward,
                "选择下一张图像",
                "Select next image",
                "",
            ),
            (
                "remove",
                I::Trash,
                "移除选中图像",
                "Remove selected image",
                "",
            ),
            ("export", I::Download, "导出", "Export", ""),
            (
                "horizontal",
                I::ArrowLeftRight,
                "横向拼图",
                "Horizontal",
                "",
            ),
            ("vertical", I::SingleColumn, "纵向拼图", "Vertical", ""),
            ("grid", I::Table, "网格", "Grid", ""),
            ("bento", I::Modules, "拼贴", "Bento", ""),
            ("split", I::Scissors, "切图", "Split first", ""),
            (
                "vertical-cuts",
                I::Scissors,
                "切换切分方向",
                "Toggle cut direction",
                "",
            ),
        ],
        "draw" => &[
            ("screen", I::Monitor, "屏幕", "Screen", "1"),
            ("white", I::Sun, "白板", "Whiteboard", "2"),
            ("black", I::Moon, "黑板", "Blackboard", "3"),
            ("slide", I::Image, "幻灯片", "Slide", "4"),
            ("undo", I::Undo, "撤销", "Undo", "mod-z"),
            ("redo", I::Redo, "重做", "Redo", "mod-shift-z"),
            ("clear", I::Trash, "清空", "Clear", ""),
            ("fade", I::Timer, "笔迹淡出", "Fade strokes", ""),
            ("pass", I::Mouse, "鼠标穿透", "Click through", ""),
            ("snapshot", I::Camera, "复制快照", "Copy snapshot", ""),
            ("done", I::Close, "完成", "Done", ""),
        ],
        "record" => &[
            ("pause", I::Pause, "暂停或继续", "Pause or resume", ""),
            ("ink", I::Brush, "实时标注", "Live ink", ""),
            ("fade", I::Timer, "笔迹淡出", "Fade strokes", ""),
            ("trim", I::Scissors, "裁剪", "Trim", ""),
            ("stop", I::Stop, "停止录制或完成长截图", "Stop capture", ""),
        ],
        "trim" => &[
            ("play", I::Play, "播放或暂停", "Play or pause", "space"),
            ("prev", I::SkipBack, "上一帧", "Previous frame", "left"),
            ("next", I::SkipForward, "下一帧", "Next frame", "right"),
            ("start", I::CollapseLeft, "设为起点", "Set start", ""),
            ("end", I::CollapseRight, "设为终点", "Set end", ""),
            ("path", I::Link, "复制路径", "Copy Path", ""),
            ("pin", I::Pin, "置顶", "Pin", ""),
            ("save", I::Save, "保存", "Save", ""),
            ("discard", I::Trash, "丢弃", "Discard", ""),
        ],
        _ => &[],
    };
    let mut result: Vec<_> = entries
        .iter()
        .map(|&(id, icon, zh, en, key)| Item {
            id,
            icon,
            label: t(l, zh, en),
            default: Shortcut::parse(key),
        })
        .collect();
    if scope == "history" {
        result.extend(
            crate::history_view::TEXT_COMMANDS.map(|(id, _, zh, en)| Item {
                id,
                icon: I::Format,
                label: t(l, zh, en),
                default: None,
            }),
        );
        for plain in [false, true] {
            let i = usize::from(plain);
            result.extend(NUMBERED.iter().map(|slot| Item {
                id: slot.id[i],
                icon: if plain { I::Type } else { I::Copy },
                label: t(l, slot.zh[i], slot.en[i]),
                default: Some(slot.key(plain)),
            }));
        }
    }
    if matches!(scope, "draw" | "record") {
        result.extend(crate::draw_canvas::TOOLS.map(|(tool, id)| {
            let (icon, label) = tool.button(l);
            Item {
                id,
                icon,
                label,
                default: None,
            }
        }));
    }
    result
}
