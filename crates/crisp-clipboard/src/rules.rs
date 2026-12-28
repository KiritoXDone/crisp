//! Agent-side local rules. Construct a fresh context for each event before
//! deriving text. Matching never writes to the clipboard or synthesizes keys.

use std::{cmp::Reverse, collections::VecDeque, io};

use crisp_core::{ClipboardProjectionMode as Mode, EventId, PrivacyPolicy};

use crate::{
    ClipboardSnapshot, ForegroundAppIdentity, PasteOutcome, TextTransform, apply_transform,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentKind {
    Any,
    Text,
    RichText,
    Json,
    Image,
    Files,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteRule {
    pub id: String,
    /// Case-insensitive bundle ID or (without a bundle) executable stem.
    /// Patterns are anchored and '*' matches zero or more characters.
    pub app_pattern: String,
    pub content_kind: ContentKind,
    pub transform: Option<TextTransform>,
    pub projection: Option<Mode>,
    pub enabled: bool,
    pub priority: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasteDecision {
    pub transform: Option<TextTransform>,
    pub projection: Mode,
    pub privacy_policy: PrivacyPolicy,
}

impl PasteDecision {
    pub fn transform_text(&self, input: &str) -> io::Result<String> {
        match self.transform {
            Some(kind) => apply_transform(input, kind),
            None => Ok(input.to_owned()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTrigger {
    OnCopyText,
    OnCopyImage,
    OnCapture,
    OnOcr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalAction {
    AutoTag(String),
    AutoFolder(String),
    ApplyTransform(TextTransform),
    CopyPath,
    OpenPin,
    ExpireAfterSecs(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionPipelineRule {
    pub id: String,
    pub trigger: ActionTrigger,
    /// Case-insensitive '*' pattern on copied/OCR text or the source app
    /// for image/capture events. An empty pattern matches every event.
    pub match_pattern: String,
    pub actions: Vec<LocalAction>,
    pub enabled: bool,
    pub priority: i32,
}

/// Proof that both endpoints and the clipboard's original markers were
/// checked. Rebuild on app or content changes, including queued pastes.
pub struct RuleContext<'a> {
    source: &'a ForegroundAppIdentity,
    target: &'a ForegroundAppIdentity,
    policy: PrivacyPolicy,
}

impl<'a> RuleContext<'a> {
    pub fn new(
        snapshot: &ClipboardSnapshot,
        base: PrivacyPolicy,
        source: &'a ForegroundAppIdentity,
        target: &'a ForegroundAppIdentity,
    ) -> Option<Self> {
        let policy = snapshot.privacy_policy(base, source);
        (policy.allow_history && !target.is_password_manager()).then_some(Self {
            source,
            target,
            policy,
        })
    }

    pub fn privacy_policy(&self) -> PrivacyPolicy {
        self.policy
    }

    /// Highest priority wins independently for transform and projection.
    /// Equal priorities use the lexicographically smallest rule ID.
    pub fn evaluate_paste(&self, kind: ContentKind, rules: &[PasteRule]) -> PasteDecision {
        let transform = matches!(
            kind,
            ContentKind::Text | ContentKind::RichText | ContentKind::Json
        )
        .then(|| select(self.target, kind, rules, |r| r.transform))
        .flatten();
        let projection = if kind == ContentKind::Image {
            image_mode(self.target, rules)
        } else {
            Mode::ImageOnly
        };
        PasteDecision {
            transform,
            projection,
            privacy_policy: self.policy,
        }
    }

    /// Return all matching steps in priority order, keeping each pipeline's
    /// internal order. The agent must still check ownership at dispatch.
    pub fn match_actions<'r>(
        &self,
        trigger: ActionTrigger,
        text: &str,
        rules: &'r [ActionPipelineRule],
        paste_rules: &[PasteRule],
    ) -> Vec<&'r LocalAction> {
        let value = match trigger {
            ActionTrigger::OnCopyText | ActionTrigger::OnOcr => text.to_lowercase(),
            ActionTrigger::OnCopyImage | ActionTrigger::OnCapture => identity(self.source),
        };
        let mut matching: Vec<_> = rules
            .iter()
            .filter(|r| {
                r.enabled
                    && r.trigger == trigger
                    && (r.match_pattern.is_empty() || matches_pattern(&r.match_pattern, &value))
            })
            .collect();
        matching.sort_by_key(|r| (Reverse(r.priority), &r.id));
        let allow_path = matches!(
            trigger,
            ActionTrigger::OnCopyImage | ActionTrigger::OnCapture
        ) && image_mode(self.target, paste_rules) == Mode::Terminal;
        matching
            .into_iter()
            .flat_map(|r| &r.actions)
            .filter(|action| allow_path || **action != LocalAction::CopyPath)
            .collect()
    }
}

fn identity(app: &ForegroundAppIdentity) -> String {
    app.bundle_id
        .as_ref()
        .map_or_else(|| app.executable_stem(), |s| s.to_lowercase())
}

// Anchored glob with one metacharacter. Consume each matched prefix once,
// without recursion, backtracking or a regex runtime.
fn matches_pattern(pattern: &str, value: &str) -> bool {
    if pattern.is_empty() || pattern.len() > 1024 || pattern.contains('\0') {
        return false;
    }
    let pattern = pattern.to_lowercase();
    let Some((first, tail)) = pattern.split_once('*') else {
        return pattern == value;
    };
    let Some(mut rest) = value.strip_prefix(first) else {
        return false;
    };
    let mut parts = tail.split('*');
    let last = parts.next_back().unwrap_or_default();
    let Some(mid) = rest.strip_suffix(last) else {
        return false;
    };
    rest = mid;
    for part in parts.filter(|s| !s.is_empty()) {
        let Some((_, suffix)) = rest.split_once(part) else {
            return false;
        };
        rest = suffix;
    }
    true
}

fn select<T>(
    app: &ForegroundAppIdentity,
    kind: ContentKind,
    rules: &[PasteRule],
    field: impl Fn(&PasteRule) -> Option<T>,
) -> Option<T> {
    let name = identity(app);
    rules
        .iter()
        .filter(|r| {
            r.enabled
                && (r.content_kind == ContentKind::Any
                    || r.content_kind == kind
                    || (r.content_kind == ContentKind::Text
                        && matches!(kind, ContentKind::Json | ContentKind::RichText)))
                && matches_pattern(&r.app_pattern, &name)
        })
        .filter_map(|r| Some((Reverse(r.priority), &r.id, field(r)?)))
        .min_by_key(|(priority, id, _)| (*priority, *id))
        .map(|(_, _, v)| v)
}

pub(crate) fn image_mode(app: &ForegroundAppIdentity, rules: &[PasteRule]) -> Mode {
    // A wildcard deny plus higher priority exact permits implements a
    // terminal allowlist. No user pattern can promote an unknown app, IDE
    // chat pane, browser, or password manager to a trusted terminal.
    if app.is_password_manager() || app.projection() != Mode::Terminal {
        return Mode::ImageOnly;
    }
    match select(app, ContentKind::Image, rules, |r| r.projection) {
        None | Some(Mode::Terminal) => Mode::Terminal,
        _ => Mode::ImageOnly,
    }
}

/// Ephemeral sequences for the clipboard coordinator. Only IDs are retained.
/// The agent owns durable sequences in history. A failed paste keeps its turn.
#[derive(Default, Debug)]
pub struct PasteQueue(VecDeque<EventId>);

impl PasteQueue {
    pub fn enqueue(&mut self, event: EventId, _context: &RuleContext<'_>) {
        self.0.push_back(event);
    }

    pub fn peek_all(&self) -> impl Iterator<Item = EventId> + '_ {
        self.0.iter().copied()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Resolve the live event, recheck its flags and publish it through the
    /// caller's ownership-aware backend. Only acknowledge a successful write.
    pub fn paste_next(
        &mut self,
        context: &RuleContext<'_>,
        kind: ContentKind,
        rules: &[PasteRule],
        publish: impl FnOnce(EventId, PasteDecision) -> io::Result<PasteOutcome>,
    ) -> io::Result<Option<EventId>> {
        let Some(id) = self.0.front().copied() else {
            return Ok(None);
        };
        match publish(id, context.evaluate_paste(kind, rules))? {
            PasteOutcome::Published(_) => Ok(self.0.pop_front()),
            PasteOutcome::Unchanged | PasteOutcome::NotOwned => Ok(None),
        }
    }
}
