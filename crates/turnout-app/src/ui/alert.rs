//! One look for every problem, warning and note: an icon in the message's
//! colour, a title, one or two lines of explanation and small buttons.
//!
//! [`Alert`] is the block form for the sidebar, dialogs and settings pages.
//! [`inline`] is the one-line form for a list row, which keeps the row's
//! height and leaves the explanation to the row's details.

use gpui_kit::base::ObservedElement;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, TestSupportExt,
    Window, div, px,
};

use super::style::{self, Tone};

/// A message about something that needs the user, with what to do about it.
/// Its accessible label is the title and the body, so screen readers and
/// tests read the whole message from the alert's id.
#[derive(IntoElement)]
pub struct Alert {
    id: ElementId,
    tone: Tone,
    title: SharedString,
    body: Option<SharedString>,
    notes: Vec<SharedString>,
    path: Option<String>,
    icon: Option<AnyElement>,
    actions: Vec<AnyElement>,
    label: Option<SharedString>,
}

impl Alert {
    pub fn new(id: impl Into<ElementId>, tone: Tone, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            tone,
            title: title.into(),
            body: None,
            notes: Vec::new(),
            path: None,
            icon: None,
            actions: Vec::new(),
            label: None,
        }
    }

    pub fn info(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self::new(id, Tone::Info, title)
    }

    pub fn warning(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self::new(id, Tone::Warning, title)
    }

    pub fn error(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self::new(id, Tone::Error, title)
    }

    /// The explanation under the title.
    #[must_use]
    pub fn body(mut self, body: impl Into<SharedString>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// A further line under the body, such as the system's own error text.
    /// It isn't part of the accessible label.
    #[must_use]
    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Replace the status icon, for example with a spinner while waiting.
    #[must_use]
    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    /// A file path under the instructions, in the theme's fixed-width face.
    #[must_use]
    pub fn path(mut self, path: String) -> Self {
        self.path = Some(path);
        self
    }

    /// A button under the text. Use small secondary or ghost buttons.
    #[must_use]
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// Replaces the accessible label, which is otherwise "title. body".
    #[must_use]
    pub fn accessible_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    fn default_label(&self) -> SharedString {
        match &self.body {
            Some(body) => SharedString::from(format!("{}. {body}", self.title)),
            None => self.title.clone(),
        }
    }
}

impl RenderOnce for Alert {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let label = self.label.clone().unwrap_or_else(|| self.default_label());
        let actions = (!self.actions.is_empty()).then(|| {
            h_flex()
                .flex_wrap()
                .gap(px(style::SPACE_SM))
                .pt(px(style::SPACE_XS))
                .children(self.actions)
        });
        let text = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(style::SPACE_XS))
            .child(
                div()
                    .text_size(px(style::TEXT_BODY))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title),
            )
            .children(self.body.map(|body| style::secondary(body, cx)))
            .children(
                self.notes
                    .into_iter()
                    .map(|note| style::secondary(note, cx)),
            )
            .children(self.path.map(|path| {
                style::secondary(path, cx)
                    .font_family(cx.theme().mono_font_family.clone())
                    .line_clamp(2)
            }))
            .children(actions);
        h_flex()
            .id(self.id)
            .role(Role::Alert)
            .test_support()
            .aria_label(label)
            .w_full()
            .items_start()
            .gap(px(style::SPACE_MD))
            .px(px(style::SPACE_LG))
            .py(px(style::SPACE_MD + 2.0))
            .rounded(px(style::RADIUS_CARD))
            .border_1()
            .border_color(self.tone.border(cx))
            .bg(self.tone.fill(cx))
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .flex_none()
                    .pt(px(1.0))
                    .child(self.icon.unwrap_or_else(|| {
                        style::tone_icon(self.tone, style::ICON, cx).into_any_element()
                    })),
            )
            .child(text)
    }
}

/// A one-line problem under a list row: the tone's icon and the reason,
/// cut short with an ellipsis. Its accessible label is the whole reason.
pub fn inline(
    id: impl Into<ElementId>,
    tone: Tone,
    reason: impl Into<SharedString>,
    cx: &App,
) -> ObservedElement<Stateful<Div>> {
    let reason: SharedString = reason.into();
    h_flex()
        .id(id)
        .role(Role::Status)
        .test_support()
        .aria_label(reason.clone())
        .min_w_0()
        .gap(px(style::SPACE_SM))
        .text_size(px(style::TEXT_SECONDARY))
        .text_color(tone.colour(cx))
        .child(style::tone_icon(tone, style::ICON_SMALL, cx).flex_none())
        .child(div().min_w_0().flex_1().truncate().child(reason))
}
