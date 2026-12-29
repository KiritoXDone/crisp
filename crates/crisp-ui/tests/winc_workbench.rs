#![forbid(unsafe_code)]

use cpui::{App, Context, Offscreen, Theme};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ui::CrispApp;

struct Screen<A> {
    ctx: Context,
    target: Offscreen,
    app: A,
}

impl<A: App> Screen<A> {
    fn new(w: f32, h: f32, app: A) -> Self {
        let mut screen = Self {
            ctx: Context::new(Theme::light()),
            target: Offscreen::new(w, h, 1.).unwrap(),
            app,
        };
        screen.frame();
        screen
    }
    fn frame(&mut self) {
        assert!(self.ctx.frame(&mut self.target, &mut self.app).drawn);
    }
    fn point(&self, name: &str) -> (f32, f32) {
        let tree = self.ctx.accessibility();
        let bounds = tree
            .nodes
            .iter()
            .rev()
            .find(|(_, n)| n.label() == Some(name))
            .unwrap_or_else(|| {
                panic!(
                    "missing {name}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label())
                        .collect::<Vec<_>>()
                )
            })
            .1
            .bounds()
            .unwrap();
        (
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        )
    }
}

#[test]
fn launch_cards_are_visible_in_two_sections_with_a_permission_action() {
    let s = Screen::new(
        780.,
        420.,
        CrispApp::new(PlatformCapabilities {
            screen_capture: Availability::NeedsPermission,
            ..Default::default()
        }),
    );
    let labels = if s.ctx.locale() == cpui::Locale::zh_cn() {
        [
            "区域截屏",
            "最近截屏",
            "屏幕翻译",
            "白板",
            "剪贴板历史",
            "暂存架",
            "拼图工作室",
            "设置",
            "授予录屏权限…",
        ]
    } else {
        [
            "Capture Region",
            "Recall Last",
            "Translate Screen",
            "Whiteboard",
            "Clipboard History",
            "Staging Shelf",
            "Collage Studio",
            "Settings",
            "Grant Screen Recording...",
        ]
    };
    let points = labels.map(|name| s.point(name));
    assert!(points[8].1 < points[0].1);
    for (a, b) in points[..4].iter().zip(&points[4..8]) {
        assert!(a.1 < b.1 && b.1 < 396.);
        assert!((a.0 - b.0).abs() < 1.);
    }
}
