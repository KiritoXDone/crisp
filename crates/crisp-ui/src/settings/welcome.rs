//! First launch and the walkthrough reopened from Settings. Stage changes
//! until the user finishes, independently of the live settings form.
use super::*;

#[derive(PartialEq)]
enum Origin {
    Settings,
    FirstLaunch,
    SavingFirstLaunch,
}

pub(super) struct Setup {
    origin: Origin,
    step: usize,
    capture: bool,
    history: bool,
    hotkeys: bool,
    hints: bool,
}

impl SettingsView {
    pub fn begin_setup(&mut self) {
        self.start_setup(Origin::Settings);
    }

    pub(crate) fn begin_first_run(&mut self) {
        if self.setup.is_none() {
            self.start_setup(Origin::FirstLaunch);
        }
    }

    pub(crate) fn saving_first_run(&self) -> bool {
        self.setup
            .as_ref()
            .is_some_and(|s| s.origin == Origin::SavingFirstLaunch)
    }

    pub(super) fn retry_setup(&mut self) {
        if let Some(setup) = &mut self.setup
            && setup.origin == Origin::SavingFirstLaunch
        {
            setup.origin = Origin::FirstLaunch;
        }
    }

    fn start_setup(&mut self, origin: Origin) {
        let prefs = &self.preferences.controls;
        self.notice.clear();
        self.permission.enter();
        self.setup = Some(Setup {
            origin,
            step: 0,
            capture: !prefs.disable_capture,
            history: !prefs.pause_on_start,
            hotkeys: !prefs.disable_global_shortcuts,
            hints: !prefs.hide_key_hints,
        });
    }

    pub(super) fn welcome(&mut self, ui: &mut Ui<'_>, l: Locale) -> Option<Message> {
        let setup = self.setup.as_mut()?;
        if setup.step == 0 {
            self.permission.update(ui, &mut self.capabilities);
        }
        let p = crate::palette(ui);
        let c = ui.theme();
        let bar = ui.title_bar_insets();
        let captions = theme::captions(ui);
        let client = theme::client_title_bar(bar);
        let mut finish = false;
        let mut skip = false;
        let saving = setup.origin == Origin::SavingFirstLaunch;
        let steps = [
            (IconName::ShieldCheck, t(l, "检查权限", "Permissions")),
            (IconName::Settings, t(l, "选择功能", "Features")),
            (IconName::Check, t(l, "开始使用", "Get started")),
        ];
        ui.row().fill().gap(0).bg(p.card_bg).children(|ui| {
            ui.column().w(184).h_fill().px(if client {12} else {16}).gap(6).bg(p.rail_bg).children(|ui| {
                ui.row().w_fill().h(if client {52.} else {bar.height.max(46.)})
                    .drag_window().items_center().children(|ui| captions.left.show(ui, l));
                ui.row().items_center().gap(8).pb(16).children(|ui| {
                    ui.icon(IconName::Crop).size(22).text_color(c.accent);
                    ui.text("Crisp").font_semibold().text_size(18);
                });
                for (i,(icon,label)) in steps.iter().enumerate() {
                    ui.row().w_fill().h(32).px(9).gap(9).items_center().rounded(6)
                        .when(setup.step==i,|s|s.bg(c.muted)).children(|ui| {
                            ui.icon(if i<setup.step {IconName::Check} else {*icon}).size(16)
                                .text_color(if i<=setup.step {c.accent} else {c.muted_foreground});
                            ui.text(label).when(setup.step!=i,|s|s.muted());
                        });
                }
            });
            ui.column().fill().gap(0).children(|ui| {
                ui.row().w_fill().h(if client {52.} else {bar.height.max(42.)}).pr(12).items_center()
                    .justify_end().drag_window().children(|ui| {
                        feedback(ui, l, self.permission.problem(l), &self.notice, self.session_only);
                        captions.right.show(ui, l);
                    });
                ui.scroll().fill().px(26).gap(14).children(|ui| {
                    ui.text(match setup.step {
                        0 => t(l,"欢迎使用 Crisp","Welcome to Crisp"),
                        1 => t(l,"选择要启用的功能","Choose your features"),
                        _ => t(l,"从这里开始","Your first steps"),
                    }).font_semibold().text_size(21);
                    match setup.step {
                        0 => {
                            description(ui,t(l,"只需开启你要用的权限。返回这里后，Crisp 会重新检查授权状态。","Grant only the access you need. Crisp checks again when you return."));
                            for (icon,pane,access,label,detail) in [
                                (IconName::Monitor,PermissionPane::ScreenRecording,self.capabilities.screen_capture,
                                t(l,"屏幕录制","Screen recording"),
                                t(l,"用于截图、长截图和录屏。没有权限仍能使用剪贴板。","Needed for screenshots, scrolling capture and recording. Clipboard still works without it.")),
                                (IconName::Mouse,PermissionPane::Accessibility,self.permission.accessibility,
                                t(l,"辅助功能","Accessibility"),
                                t(l,"用于长截图自动滚动和截图控件识别。手动滚动和剪贴板无需此权限。","Enables automatic scrolling and control detection. Manual scrolling and clipboard history work without this permission.")),
                            ] {
                                card(ui,|ui| {
                                    ui.row().w_fill().h(28).gap(8).items_center().children(|ui| {
                                        ui.icon(icon).size(16);
                                        ui.text(label).font_semibold().w_fill();
                                        if cfg!(target_os="macos") && access==Availability::NeedsPermission {
                                            let grant=t(l,"前往授权","Open Settings");
                                            if ui.button(grant).small().icon(IconName::ExternalLink).aria_label(format!("{grant} · {label}")).clicked() {
                                                self.permission.request(ui, pane);
                                            }
                                        } else {
                                            Permissions::status(ui, l, access);
                                        }
                                    });
                                    description(ui,detail);
                                });
                            }
                            self.permission.check_again(ui, l, &mut self.capabilities);
                        }
                        1 => {
                            card(ui,|ui| {
                                for (flag,label,detail) in [
                                    (&mut setup.capture,t(l,"截图","Screenshots"),t(l,"开启区域截图、全屏截图和长截图。关闭后仍可查看以前的截图。","Enable region, full-screen and scrolling capture. Existing images stay available.")),
                                    (&mut setup.history,t(l,"启动时记录剪贴板","Record clipboard on startup"),t(l,"把复制的内容保存在本机，方便搜索和再次复制。可随时暂停。","Keep copies on this device for search and reuse. Pause at any time.")),
                                    (&mut setup.hotkeys,t(l,"全局快捷键","Global shortcuts"),t(l,"从其他应用启动截图、剪贴板或录屏。可在快捷键页修改。","Start captures, history and recording from other apps. Change bindings in Shortcuts.")),
                                    (&mut setup.hints,t(l,"快捷键提示","Shortcut hints"),t(l,"在剪贴板和截图工具栏中显示键位。","Show key hints in the clipboard and capture toolbar.")),
                                ] {
                                    ui.row().w_fill().gap(12).items_center().children(|ui| {
                                        ui.column().w_fill().gap(4).children(|ui| {
                                            ui.text(label).font_semibold();
                                            description(ui,detail);
                                        });
                                        ui.switch(flag,"").aria_label(label);
                                    });
                                }
                            });
                            description(ui,t(l,"引导不会开启设备同步。需要时可在「设备同步」中手动配对。","Setup leaves sync unchanged. Pair a device in Device sync when needed."));
                        }
                        _ => {
                            description(ui,t(l,"你可以随时在「设置 → 通用」中重新打开引导。","You can reopen setup in Settings → General."));
                            for (icon,title,detail) in [
                                if setup.capture {(IconName::Crop,t(l,"第一次截图","First screenshot"),t(l,"从托盘或快捷键进入截图，拖出选区。点击对勾复制，点 ⋯ 保存 PNG。","Start a capture and drag a region. Use the check mark to copy, or More to save a PNG."))} else {(IconName::Crop,t(l,"截图已关闭","Screenshots are off"),t(l,"需要时可在「设置 → 截图与标注」重新开启。","Enable screenshots later in Settings → Capture & markup."))},
                                (IconName::Keyboard,t(l,"按自己的习惯使用","Make it yours"),t(l,"在「截图与标注」里调整按钮，在「快捷键」里搜索命令并录制键位。","Arrange buttons in Capture & markup. Find a command in Shortcuts and record a key.")),
                            ] {
                                card(ui,|ui| {
                                    ui.row().items_center().gap(8).children(|ui| {
                                        ui.icon(icon).size(16).text_color(c.accent);
                                        ui.text(title).font_semibold();
                                    });
                                    description(ui,detail);
                                });
                            }
                        }
                    }
                });
                ui.row().w_fill().items_center().gap(8).px(26).py(18).children(|ui| {
                    if setup.step==0 {
                        skip=ui.button(t(l,"跳过引导","Skip setup")).ghost().small().disabled(saving).clicked();
                    } else if ui.button(t(l,"上一步","Back")).small().ghost().disabled(saving).icon(IconName::ChevronLeft).clicked() {
                        setup.step-=1;
                        if setup.step==0 { self.permission.enter(); }
                    }
                    ui.spacer();
                    let last=setup.step==2;
                    if ui.button(if last {t(l,"完成设置","Finish setup")} else {t(l,"继续","Continue")}).primary().disabled(saving).icon_end(if last {IconName::Check} else {IconName::ChevronRight}).clicked() {
                        if last {finish=true;} else { self.permission.leave(); setup.step+=1; self.notice.clear(); }
                    }
                });
            });
        });
        if !finish && !skip {
            return None;
        }
        Some(self.finish_setup(skip))
    }

    pub(crate) fn finish_setup(&mut self, skip: bool) -> Message {
        let setup = self.setup.as_mut().expect("setup is open");
        let mut updated = self.preferences.clone();
        let prefs = &mut updated.controls;
        if !skip {
            prefs.disable_capture = !setup.capture;
            prefs.pause_on_start = !setup.history;
            prefs.disable_global_shortcuts = !setup.hotkeys;
            prefs.hide_key_hints = !setup.hints;
        } else if !prefs.setup_complete {
            // Never start collecting clipboard data on a skipped first run.
            prefs.pause_on_start = true;
        }
        prefs.setup_complete = true;
        self.permission.leave();
        self.notice.clear();
        if setup.origin == Origin::FirstLaunch {
            // Stay on this step until the agent confirms the write.
            setup.origin = Origin::SavingFirstLaunch;
        } else {
            self.preferences = updated.clone();
            self.setup = None;
            self.section = SettingsSection::General;
        }
        Message::UpdateUiPreferences(updated)
    }
}
