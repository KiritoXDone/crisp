//! Interpret a small local grammar. No process execution or keystroke injection.
use super::{Agent, clipboard::identity, organization::tag};
use crisp_clipboard::{
    self as clip, ActionTrigger as Trigger, ClipboardSnapshot, ForegroundAppIdentity,
    LocalAction as Action, RuleContext, TextTransform,
};
use crisp_core::{ClipboardProjectionMode, EventId, PrivacyPolicy};
use crisp_history::{ActionRule, NewEvent, Origin, SourceApp};
use crisp_ipc::{
    self as ipc, Message, SettingsRequest, SettingsResponse, TextTransformKind as Kind,
};
use crisp_platform::{Native, Platform};
use std::io;

pub fn transform(k: Kind) -> TextTransform {
    match k {
        Kind::Trim => TextTransform::Trim,
        Kind::PlainText => TextTransform::PlainText,
        Kind::JsonPretty => TextTransform::JsonPretty,
        Kind::JsonMinify => TextTransform::JsonMinify,
        Kind::UrlEncode => TextTransform::UrlEncode,
        Kind::UrlDecode => TextTransform::UrlDecode,
        Kind::Base64Encode => TextTransform::Base64Encode,
        Kind::Base64Decode => TextTransform::Base64Decode,
        Kind::Uppercase => TextTransform::Uppercase,
        Kind::Lowercase => TextTransform::Lowercase,
        Kind::TitleCase => TextTransform::TitleCase,
        Kind::SingleLine => TextTransform::SingleLine,
    }
}

#[derive(Default)]
struct Rules {
    actions: Vec<clip::ActionPipelineRule>,
    paste: Vec<clip::PasteRule>,
}

impl Rules {
    fn parse(&mut self, r: &ActionRule) -> io::Result<()> {
        let invalid = || io::Error::other("invalid local rule");
        let step = |s: &str| crate::cli::clip::kind(s).map(transform);
        let trigger = match r.trigger.to_ascii_lowercase().as_str() {
            "copy" | "copy-text" | "oncopytext" => Trigger::OnCopyText,
            "copy-image" | "oncopyimage" => Trigger::OnCopyImage,
            "capture" | "oncapture" => Trigger::OnCapture,
            "ocr" | "onocr" => Trigger::OnOcr,
            "paste" | "onpaste" => {
                let (transform, projection) = match r.action.as_str() {
                    "image-only" => (None, Some(ClipboardProjectionMode::ImageOnly)),
                    "terminal" => (None, Some(ClipboardProjectionMode::Terminal)),
                    s => (Some(step(s.strip_prefix("transform:").unwrap_or(s))?), None),
                };
                self.paste.push(clip::PasteRule {
                    id: r.id.clone(),
                    app_pattern: r.match_pattern.clone(),
                    content_kind: clip::ContentKind::Any,
                    transform,
                    projection,
                    enabled: r.enabled,
                    priority: r.priority,
                });
                return Ok(());
            }
            _ => return Err(invalid()),
        };
        let mut actions = Vec::new();
        for item in r.action.split('|') {
            let (verb, arg) = item.split_once(':').unwrap_or((item, ""));
            actions.push(match verb {
                "tag" if !arg.trim().is_empty() => Action::AutoTag(arg.into()),
                "folder" if !arg.trim().is_empty() && arg.len() <= ipc::MAX_NAME_BYTES => {
                    Action::AutoFolder(arg.into())
                }
                "transform" => Action::ApplyTransform(step(arg)?),
                "expire" => Action::ExpireAfterSecs(arg.parse().map_err(|_| invalid())?),
                "pin" => Action::OpenPin,
                "copy-path" => Action::CopyPath,
                _ => return Err(invalid()),
            });
        }
        self.actions.push(clip::ActionPipelineRule {
            id: r.id.clone(),
            trigger,
            match_pattern: r.match_pattern.clone(),
            actions,
            enabled: r.enabled,
            priority: r.priority,
        });
        Ok(())
    }
}

impl Agent {
    fn rules(&mut self) -> io::Result<Rules> {
        let mut rules = Rules::default();
        for r in self
            .history()?
            .list_action_rules()
            .map_err(io::Error::other)?
        {
            if r.enabled
                && let Err(e) = rules.parse(&r)
            {
                eprintln!("skipping invalid stored rule: {e}");
            }
        }
        Ok(rules)
    }
    // An idle agent with an existing profile need not open SQLite until
    // the first image projection. Later rule edits refresh the live owner.
    pub(super) fn image_clipboard(&mut self) -> io::Result<&mut super::Clipboard> {
        if !self.image_rules_loaded && self.clipboard.is_some() {
            self.finish_maintenance()?;
            if self.db.is_some() || self.data.join("history.sqlite3").is_file() {
                self.refresh_rules()?;
            }
            self.image_rules_loaded = true;
        }
        self.clipboard()
    }

    fn refresh_rules(&mut self) -> io::Result<()> {
        let rules = self.rules()?;
        if let Some(board) = &mut self.clipboard {
            board.set_rules(rules.paste)?;
            self.image_rules_loaded = true;
        }
        Ok(())
    }
    pub fn settings(&mut self, request: &SettingsRequest) -> io::Result<Message> {
        let db = self.history()?;
        match request {
            SettingsRequest::ListActionRules => {}
            SettingsRequest::SetActionRule(r) => {
                let rule = ActionRule {
                    id: r.id.clone(),
                    trigger: r.trigger.clone(),
                    match_pattern: r.match_pattern.clone(),
                    action: r.action.clone(),
                    enabled: r.enabled,
                    priority: 0,
                };
                Rules::default().parse(&rule)?;
                if db
                    .get_action_rule(&rule.id)
                    .map_err(io::Error::other)?
                    .is_none()
                    && db.list_action_rules().map_err(io::Error::other)?.len()
                        >= ipc::MAX_ACTION_RULES
                {
                    return Err(io::Error::other("too many rules"));
                }
                db.set_action_rule(&rule).map_err(io::Error::other)?;
            }
            SettingsRequest::RemoveActionRule(id) => {
                db.delete_action_rule(id).map_err(io::Error::other)?;
            }
        }
        if !matches!(request, SettingsRequest::ListActionRules) {
            self.refresh_rules()?;
        }
        let rules = self
            .history()?
            .list_action_rules()
            .map_err(io::Error::other)?
            .into_iter()
            .map(|r| ipc::ActionRuleDto {
                id: r.id,
                trigger: r.trigger,
                match_pattern: r.match_pattern,
                action: r.action,
                enabled: r.enabled,
            })
            .collect();
        Ok(Message::SettingsResponse(SettingsResponse::ActionRules(
            rules,
        )))
    }

    pub(super) fn apply_paste_rules(
        &mut self,
        snapshot: &mut ClipboardSnapshot,
        source: &SourceApp,
        policy: PrivacyPolicy,
    ) -> io::Result<()> {
        let rules = self.rules()?;
        if rules.paste.is_empty() {
            return Ok(());
        }
        let source = ForegroundAppIdentity {
            bundle_id: source.bundle_id.clone(),
            executable: source.exe.clone().unwrap_or_default(),
            ..Default::default()
        };
        let target = self.clipboard()?.foreground();
        if let Some(ctx) = RuleContext::new(snapshot, policy, &source, &target)
            && let Some(step) = ctx
                .evaluate_paste(clip::ContentKind::Text, &rules.paste)
                .transform
            && let Some(text) = snapshot.plain_text(&[])?
        {
            let value = clip::apply_transform(&text, step)?;
            let platform = snapshot.native[0].platform;
            super::clipboard::replace_text(snapshot, platform, &value);
        }
        Ok(())
    }

    pub(super) fn actions(
        &mut self,
        source: &ForegroundAppIdentity,
        snapshot: &ClipboardSnapshot,
        event: &mut NewEvent<'_>,
    ) -> io::Result<Vec<Action>> {
        if !matches!(event.origin, Origin::Capture | Origin::Clipboard) {
            return Ok(vec![]);
        }
        let rules = self.rules()?;
        if rules.actions.is_empty() {
            return Ok(vec![]);
        }
        let target = identity(Native.frontmost().ok().flatten());
        let Some(ctx) = RuleContext::new(snapshot, event.privacy_policy, source, &target) else {
            return Ok(vec![]);
        };
        let derived = &mut event.derived[0];
        let mut value = derived.plain_text.clone().unwrap_or_default();
        let mut triggers = vec![];
        if event.origin == Origin::Capture {
            triggers.push(Trigger::OnCapture);
        } else {
            if derived.plain_text.is_some() {
                triggers.push(Trigger::OnCopyText);
            }
            if snapshot.native.iter().any(|n| {
                matches!(
                    n.format.as_str(),
                    "public.png" | "public.jpeg" | "public.tiff" | "PNG"
                ) || n.format.starts_with("image/")
            }) {
                triggers.push(Trigger::OnCopyImage);
            }
        }
        if !derived.ocr.is_empty() {
            triggers.push(Trigger::OnOcr);
            value = derived
                .ocr
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
        }
        let mut actions = Vec::new();
        for trigger in triggers {
            for action in ctx.match_actions(trigger, &value, &rules.actions, &rules.paste) {
                match action {
                    Action::ExpireAfterSecs(seconds) => {
                        let expiry = event.timestamp_ms.saturating_add(
                            i64::try_from(seconds.saturating_mul(1000)).unwrap_or(i64::MAX),
                        );
                        event.expiry_ms = Some(event.expiry_ms.map_or(expiry, |t| t.min(expiry)));
                    }
                    Action::ApplyTransform(kind) => {
                        if let Ok(next) = clip::apply_transform(&value, *kind) {
                            value = next;
                            derived.plain_text = Some(value.clone());
                            derived.searchable_text.clone_from(&value);
                        } else {
                            eprintln!("rule transform unavailable for content");
                        }
                    }
                    other => actions.push(other.clone()),
                }
            }
        }
        Ok(actions)
    }

    pub(super) fn run_actions(
        &mut self,
        id: EventId,
        actions: Vec<Action>,
        snapshot: &ClipboardSnapshot,
        event: &NewEvent<'_>,
    ) {
        for action in actions {
            let result = (|| -> io::Result<()> {
                match action {
                    Action::AutoTag(t) => {
                        tag(self.history()?, id, &t, true).map_err(io::Error::other)?
                    }
                    Action::AutoFolder(name) => {
                        let db = self.history()?;
                        let folder = match db
                            .folders()
                            .map_err(io::Error::other)?
                            .iter()
                            .find(|f| f.name == name && f.parent_id.is_none())
                        {
                            Some(f) => f.id,
                            None => db.create_folder(None, &name).map_err(io::Error::other)?,
                        };
                        db.file_in(id, Some(folder)).map_err(io::Error::other)?;
                    }
                    Action::OpenPin | Action::CopyPath => {
                        if let Some(png) = snapshot.native.iter().find(|n| {
                            matches!(n.format.as_str(), "public.png" | "PNG" | "image/png")
                        }) {
                            if action == Action::CopyPath {
                                self.clipboard()?.materialize_owned(&png.bytes)?;
                            } else {
                                self.pin_event(
                                    None,
                                    Some(&crate::image::Image::decode(io::Cursor::new(
                                        &png.bytes,
                                    ))?),
                                    Some(id),
                                )?;
                            }
                        } else if action == Action::OpenPin
                            && let Some(text) = &event.derived[0].plain_text
                        {
                            self.pin_event(Some(text.clone()), None, Some(id))?;
                        }
                    }
                    _ => {}
                }
                Ok(())
            })();
            if let Err(e) = result {
                eprintln!("local rule failed: {e}");
            }
        }
    }
}
