#![forbid(unsafe_code)]
use cpui::{App, Context, Frame, Key, Offscreen, Rect, Theme, Ui};
use crisp_core::Generation;
use crisp_ipc::{
    CaptureCommitAction as Action, Message, RecordFormat, RecordPreviewDto, RecordPreviewExportDto,
};
use crisp_ui::{overlay::Overlay, trim_preview::TrimPreview};
use std::time::{Duration, Instant};

fn recording() -> RecordPreviewDto {
    RecordPreviewDto {
        total_frames: 7,
        duration_ms: 10000,
        width: 8,
        height: 4,
        fps: 15,
        format: RecordFormat::Webp,
        default_output_path: "/tmp/video.webp".into(),
        timestamps_ms: vec![0, 160, 1200, 2400, 4800, 8400, 9300],
    }
}

fn image(serial: u64) -> Overlay {
    let mut d = crisp_ipc::probe::descriptor(Generation(serial));
    (d.width, d.height, d.stride, d.byte_len) = (8, 4, 40, 160);
    let mut page = memmap2::MmapMut::map_anon(160).unwrap();
    for row in page.as_chunks_mut::<40>().0 {
        row[..16].as_chunks_mut::<4>().0.fill([255, 0, 0, 255]);
        row[16..32].as_chunks_mut::<4>().0.fill([0, 0, 255, 255]);
    }
    Overlay::from_mapping(d, page.make_read_only().unwrap()).unwrap()
}

struct Preview {
    view: TrimPreview,
    sent: Vec<Message>,
}
impl App for Preview {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.set_locale(cpui::Locale::en());
        if let Some(m) = self.view.show(ui, 5) {
            self.sent.push(m);
        }
    }
    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        assert_eq!(tag, 5);
        self.view.draw(frame, rect);
    }
}

struct Screen {
    ctx: Context,
    buffer: Offscreen,
    app: Preview,
    start: Instant,
    ms: u64,
}
impl Screen {
    fn new() -> Self {
        let mut s = Self {
            ctx: Context::new(Theme::light()),
            buffer: Offscreen::new(840., 620., 1.).unwrap(),
            app: Preview {
                view: TrimPreview::new(recording()),
                sent: vec![],
            },
            start: Instant::now(),
            ms: 0,
        };
        s.frame();
        s.frame();
        assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
        s
    }
    fn frame(&mut self) {
        self.ctx.input.time = Some(self.start + Duration::from_millis(self.ms));
        self.ctx.frame(&mut self.buffer, &mut self.app);
    }
    fn key(&mut self, key: Key) {
        self.ctx.input.push_key(key);
        self.frame();
    }
    fn bounds(&self, name: &str) -> Rect {
        let tree = self.ctx.accessibility();
        let b = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
            .unwrap_or_else(|| {
                panic!(
                    "missing {name}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label().or(n.value()))
                        .collect::<Vec<_>>()
                )
            })
            .1
            .bounds()
            .unwrap();
        Rect::new(
            b.x0 as f32,
            b.y0 as f32,
            (b.x1 - b.x0) as f32,
            (b.y1 - b.y0) as f32,
        )
    }
    fn click(&mut self, name: &str) {
        let b = self.bounds(name);
        self.ctx.input.pointer = Some((b.x + b.w * 0.5, b.y + b.h * 0.5));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.frame();
    }
    fn drag(&mut self, from: f32, to: f32, lane: f32) {
        let rect = self.bounds("Trim timeline");
        let point = |fraction: f32| (rect.x + 10. + fraction * (rect.w - 20.), rect.y + lane);
        self.ctx.input.pointer = Some(point(from));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.frame();
        self.ctx.input.pointer = Some(point(to));
        self.frame();
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.frame();
        self.frame();
    }
}

#[test]
fn playback_uses_irregular_timestamps_and_coalesces_pending_steps() {
    assert!(TrimPreview::options().integrated_title_bar);
    let mut s = Screen::new();
    s.key(Key::Space);
    assert!(s.app.view.playing());
    s.ms = 159;
    s.frame();
    assert_eq!(s.app.view.index(), 0);
    s.ms = 160;
    s.frame();
    assert_eq!(s.app.view.index(), 1);
    s.ms = 2500;
    s.frame();
    assert_eq!(s.app.view.index(), 3);
    s.key(Key::Space);
    assert!(!s.app.view.playing());
    s.key(Key::Left);
    assert_eq!(s.app.view.index(), 2);
    s.key(Key::Right);
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    let key = s.app.view.accept_frame(image(5));
    assert_eq!(key.generation, Generation(5));
    s.frame();
    assert_eq!(s.app.sent.pop(), Some(Message::RecordPreviewSeek(3)));
    let key = s.app.view.accept_frame(image(6));
    assert_eq!(key.generation, Generation(6));
    s.frame();
    assert!(!s.app.view.seeking());
    let pixels = s.buffer.snapshot();
    let row = &pixels.pixels[240 * 840..241 * 840];
    let height = pixels
        .pixels
        .as_chunks::<840>()
        .0
        .iter()
        .filter(|r| r[140] == 0xff0000ff)
        .count();
    assert_eq!(height, 404); // 808 physical pixels at 2:1 inside the card and its inset.
    assert_eq!(row[140], 0xff0000ff);
    assert_eq!(row[700], 0xffff0000);
    // Bilinear interpolation at the source pixel boundary.
    assert_ne!(row[420] & 0xff, 0);
    assert_ne!(row[420] & 0xff0000, 0);
}

#[test]
fn drag_both_trim_handles_and_the_scrubber_then_export_the_exact_range() {
    for (label, action) in [
        ("Save", Action::SavePng(None)),
        ("Copy Path", Action::CopyPath),
        ("Pin", Action::Pin),
    ] {
        let mut s = Screen::new();
        s.drag(0., 0.12, 26.);
        s.drag(1., 0.84, 26.);
        assert_eq!(s.app.view.trim(), (1200, 8400));
        s.bounds("00:01.2 – 00:08.4 · 7.2s");
        s.drag(0.48, 0.24, 5.);
        assert_eq!(s.app.view.index(), 3);
        s.click(label);
        s.frame();
        s.bounds("Exporting…");
        assert_eq!(
            s.app.sent.pop(),
            Some(Message::RecordPreviewExport(RecordPreviewExportDto {
                trim_start_ms: 1200,
                trim_end_ms: 8400,
                format: RecordFormat::Webp,
                action,
                output_path: None,
            }))
        );
        s.click("Discard");
        assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    }
}

#[test]
#[cfg(any(windows, target_os = "linux"))]
fn title_close_requests_the_host_discard_check() {
    let mut s = Screen::new();
    assert!(!TrimPreview::options().decorations);
    let close = s.bounds("Close");
    assert_eq!((close.x, close.y, close.w, close.h), (800., 12., 28., 28.));
    s.ctx.input.pointer = Some((814., 26.));
    s.ctx.input.pressed = true;
    s.ctx.input.released = true;
    let output = s.ctx.frame(&mut s.buffer, &mut s.app);
    assert!(output.request_close && !output.close_window);
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
}

#[test]
fn handles_cannot_cross_and_discard_retires_inflight_frames() {
    let mut s = Screen::new();
    s.drag(0., 1., 26.);
    assert_eq!(s.app.view.trim(), (9300, 10000));
    s.drag(1., 0., 26.);
    assert_eq!(s.app.view.trim(), (9300, 10000));
    s.click("Discard");
    s.ms += 200;
    s.frame();
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    s.key(Key::Left);
    s.click("Cancel");
    s.ms += 200;
    s.frame();
    assert_eq!(s.app.view.trim(), (9300, 10000));
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    s.click("Discard");
    s.ms += 200;
    s.frame();
    s.click("Confirm discard");
    s.frame();
    assert_eq!(s.app.sent.pop(), Some(Message::RecordPreviewDiscard));
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    assert_eq!(s.app.view.accept_frame(image(9)).generation, Generation(9));
    assert!(s.app.view.next_seek().is_none());
}

#[test]
fn format_selection_is_used_for_export_and_the_last_frame_stops_playback() {
    let mut s = Screen::new();
    s.click("Play");
    s.ms = 10_050;
    s.frame();
    assert_eq!(s.app.view.index(), 6);
    assert!(!s.app.view.playing());
    s.click("Format");
    s.ms += 200;
    s.frame();
    s.frame();
    // No encoder probe was installed in this process. The menu must omit MP4.
    assert!(!s.ctx.accessibility().nodes.iter().any(|(_, node)| {
        node.label()
            .or(node.value())
            .is_some_and(|s| s.contains("MP4"))
    }));
    s.click("APNG");
    s.frame();
    s.click("Save");
    assert!(
        matches!(s.app.sent.last(), Some(Message::RecordPreviewExport(export))
            if export.format == RecordFormat::Apng)
    );
}

#[test]
fn unavailable_initial_codec_requires_an_explicit_new_export_format() {
    let mut s = Screen::new();
    let mut meta = recording();
    meta.format = RecordFormat::Mp4Hevc;
    s.app.view = TrimPreview::new(meta);
    s.app.sent.clear();
    s.frame();
    s.bounds("Choose an available format");
    s.click("Save");
    assert_eq!(s.app.sent, [Message::RecordPreviewSeek(0)]);
    s.click("Format");
    s.ms += 200;
    s.frame();
    s.frame();
    s.click("WebP");
    s.frame();
    s.click("Save");
    assert!(
        matches!(s.app.sent.last(), Some(Message::RecordPreviewExport(export))
        if export.format == RecordFormat::Webp)
    );
}
