use std::fmt::Display;
use std::ops::Range;

use super::{Element, IconSource, Kind, Response, Ui, Widget};
use crate::Color;
use crate::element::Content;
use crate::input::KeySet;
use crate::style::Style;

/// A sidebar item, declared with [`Ui::sidebar_item`].
///
/// # Examples
///
/// ```
/// # use cpui::IconName;
/// # let mut page = "inbox";
/// # cpui::doctest::show(move |ui| {
/// ui.sidebar_item(&mut page, "inbox", "Inbox").icon(IconName::Mail).badge(12);
/// # });
/// ```
#[derive(Debug)]
pub struct SidebarItem<'v, V> {
    current: &'v mut V,
    value: V,
    text: Range<u32>,
    icon: Option<IconSource>,
    dot: Option<Color>,
    badge: Range<u32>,
    hover_background: Option<Color>,
}

impl<'a> Ui<'a> {
    /// A navigation sidebar item, a row as wide as its container.
    ///
    /// A click, or Space or Enter while focused, sets `current` to `value`, highlighting the item.
    /// Assistive technology reads the items as links, the highlighted one as the current page.
    ///
    /// # Examples
    ///
    /// ```
    /// # use cpui::IconName;
    /// #[derive(PartialEq, Clone, Copy)]
    /// enum Page {
    ///     Inbox,
    ///     Archive,
    ///     Settings,
    /// }
    /// # let mut page = Page::Inbox;
    /// # cpui::doctest::show(move |ui| {
    /// ui.row().fill().children(|ui| {
    ///     ui.column().w(200).h_fill().p(8).gap(2).children(|ui| {
    ///         ui.sidebar_label("Mail");
    ///         ui.sidebar_item(&mut page, Page::Inbox, "Inbox").icon(IconName::Mail).badge(3);
    ///         ui.sidebar_item(&mut page, Page::Archive, "Archive").icon(IconName::Folder);
    ///         ui.spacer();
    ///         ui.sidebar_item(&mut page, Page::Settings, "Settings").icon(IconName::Settings);
    ///     });
    ///     match page {
    ///         Page::Inbox => ui.text("Inbox"),
    ///         Page::Archive => ui.text("Archive"),
    ///         Page::Settings => ui.text("Settings"),
    ///     };
    /// });
    /// # });
    /// ```
    pub fn sidebar_item<'u, V: PartialEq>(
        &'u mut self,
        current: &'u mut V,
        value: V,
        text: impl Display,
    ) -> Element<'u, 'a, SidebarItem<'u, V>> {
        let text = self.push_text(text);
        let item = SidebarItem {
            current,
            value,
            text,
            icon: None,
            dot: None,
            badge: 0..0,
            hover_background: None,
        };
        Element::new(self, item)
    }

    /// A small muted heading above a group of items.
    ///
    /// # Examples
    ///
    /// ```
    /// # let mut page = 0;
    /// # cpui::doctest::show(move |ui| {
    /// ui.column().w(200).gap(2).children(|ui| {
    ///     ui.sidebar_label("Library");
    ///     ui.sidebar_item(&mut page, 0, "Albums");
    ///     ui.sidebar_item(&mut page, 1, "Artists");
    /// });
    /// # });
    /// ```
    pub fn sidebar_label(&mut self, text: impl Display) {
        self.open(Style::row().w_fill().px(8).pt(8).pb(4), Content::Box);
        self.widget_text(text).text_sm().muted().font_bold().truncate();
        self.ctx.tree.close();
    }
}

impl<V: PartialEq> Element<'_, '_, SidebarItem<'_, V>> {
    /// Use a separate hover fill on inactive links. The current page keeps its
    /// selection fill, including when the pointer is over the icon or label.
    pub fn hover_background(mut self, color: Color) -> Self {
        self.spec().hover_background = Some(color);
        self
    }

    /// A color marker in the leading icon slot when there is no icon.
    pub fn dot(self, color: Color) -> Self {
        self.with(|i| i.dot = Some(color))
    }

    /// An icon before the text.
    ///
    /// # Examples
    ///
    /// ```
    /// # use cpui::IconName;
    /// # let mut page = 0;
    /// # cpui::doctest::show(move |ui| {
    /// ui.sidebar_item(&mut page, 0, "Home").icon(IconName::Home);
    /// # });
    /// ```
    pub fn icon(self, icon: impl Into<IconSource>) -> Self {
        self.with(|i| i.icon = Some(icon.into()))
    }

    /// Text at the end of the row, such as an unread count.
    ///
    /// # Examples
    ///
    /// ```
    /// # let (mut page, unread) = (0, 24);
    /// # cpui::doctest::show(move |ui| {
    /// ui.sidebar_item(&mut page, 0, "Inbox").badge(unread);
    /// # });
    /// ```
    pub fn badge(mut self, text: impl Display) -> Self {
        let range = self.ui.push_text(text);
        self.spec().badge = range;
        self
    }
}

impl<V: PartialEq> Widget for SidebarItem<'_, V> {
    fn show(self, ui: &mut Ui<'_>) -> Response {
        let SidebarItem {
            current,
            value,
            text,
            icon,
            dot,
            badge,
            hover_background,
        } = self;
        let id = ui.next_id(Kind::Button);
        let disabled = ui.disabled;
        let mut response = ui.respond(id);
        let (focused, ring) = ui.take_focus(id, KeySet::ACTIVATE);
        let mut selected = *current == value;
        if (response.clicked || ui.activated(focused)) && !selected {
            *current = value;
            (selected, response.changed) = (true, true);
        }
        let t = ui.ctx.theme;
        let on = ui.ctx.animate(id, 0, if selected { 1.0 } else { 0.0 });
        let hover = ui.ctx.animate(id, 1, if response.hovered { 1.0 } else { 0.0 });
        let item = match hover_background {
            Some(color) => Style::item(&t, on).bg(color.alpha(color.a * hover).mix(t.muted, on)),
            None => Style::item(&t, on.max(hover * 0.5)),
        };
        // A centered 18 pt drawing slot includes the stroke caps. Keep the
        // center 16 pt from the leading edge and the label 32 pt from it.
        let fixed = matches!(icon, Some(IconSource::Stroked { .. }));
        let item = if fixed { item.px(7).gap(7) } else { item };
        let style = item.focus_ring(&t, ring).dimmed(&t, disabled);
        let node = ui.open(style, Content::Box);
        ui.interactive(id, node);
        ui.nested(id, |ui| {
            if let Some(icon) = icon {
                let color = t.muted_foreground.mix(t.foreground, on);
                let size = if fixed { 18.0 } else { t.font_size + 2.0 };
                ui.icon_slot(&icon, size, color);
            } else if let Some(color) = dot {
                let size = t.font_size + 2.0;
                ui.open(Style::row().w(size).h(size).center(), Content::Box);
                ui.leaf(
                    Style::default().w(10).h(10).rounded(5).bg(color),
                    (0.0, 0.0),
                    Content::Box,
                );
                ui.ctx.tree.close();
            }
            let label = ui.text_from(text.clone()).text_color(t.foreground);
            label.truncate();
            ui.spacer();
            if !badge.is_empty() {
                let muted = t.muted_foreground;
                ui.text_leaf_range(badge.clone(), t.font_size_sm, muted, false);
            }
        });
        ui.ctx.tree.close();
        // A link that navigates within the app. Links have no selected state in ARIA, so the
        // current one is marked as the current page instead.
        let access = ui.describe(id, node, accesskit::Role::Link);
        access.label = text;
        access.current = selected.then_some(accesskit::AriaCurrent::Page);
        access.description = badge;
        access.disabled = disabled;
        response
    }
}
