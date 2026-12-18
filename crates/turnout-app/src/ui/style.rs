//! Turnout's design tokens: one spacing scale, one type scale, the radii and
//! heights every control shares, and the colour roles the views pick from.
//!
//! The colours themselves live in `assets/themes/turnout.json` (light and
//! dark), which gpui-kit's components read too. Views name a role here
//! ([`panel`], [`raised`], [`hairline`], [`Tone`]) rather than a theme field,
//! so a surface means the same thing in every window.

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, v_flex};
use gpui_kit::{
    App, Div, ElementId, FontWeight, Hsla, ParentElement, SharedString, Styled, div, px,
};

/// Spacing scale, in logical pixels.
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 6.0;
pub const SPACE_MD: f32 = 8.0;
pub const SPACE_LG: f32 = 12.0;
pub const SPACE_XL: f32 = 16.0;
pub const SPACE_2XL: f32 = 24.0;

/// Type scale, in logical pixels.
pub const TEXT_OVERLINE: f32 = 11.0;
pub const TEXT_SECONDARY: f32 = 12.0;
pub const TEXT_BODY: f32 = 13.0;
pub const TEXT_TITLE: f32 = 15.0;
pub const TEXT_DIALOG_TITLE: f32 = 17.0;

/// Corner radii: controls, cards and popovers, dialogs.
pub const RADIUS_CONTROL: f32 = 6.0;
pub const RADIUS_CARD: f32 = 9.0;
pub const RADIUS_DIALOG: f32 = 12.0;

/// Heights of a list row, a control and a large control.
pub const ROW_HEIGHT: f32 = 28.0;
pub const CONTROL_HEIGHT: f32 = 28.0;
pub const CONTROL_HEIGHT_LARGE: f32 = 32.0;
/// Horizontal padding inside a labelled button.
const BUTTON_PADDING_X: f32 = 10.0;

/// Icon sizes: inline with secondary text, inline with body text, and the
/// large icon of an empty state.
pub const ICON_SMALL: f32 = 14.0;
pub const ICON: f32 = 16.0;
pub const ICON_EMPTY: f32 = 32.0;
const RADIO_SIZE: f32 = 14.0;
const RADIO_DOT: f32 = 6.0;
pub const STATUS_DOT: f32 = 8.0;

/// How much of the accent a selected item's fill and border take.
const SELECTED_FILL: f32 = 0.09;
const SELECTED_BORDER: f32 = 0.6;
/// How much of a status colour an alert's fill and border take.
const TONE_FILL: f32 = 0.08;
const TONE_BORDER: f32 = 0.35;
/// How much of the danger colour a destructive button's hover and press take.
const DESTRUCTIVE_HOVER: f32 = 0.12;
const DESTRUCTIVE_ACTIVE: f32 = 0.2;

/// The window's base surface: the map area and the settings page.
pub fn background(cx: &App) -> Hsla {
    cx.theme().background
}

/// A panel beside the content: the sidebar, the title and status bars, the
/// settings navigation.
pub fn panel(cx: &App) -> Hsla {
    cx.theme().sidebar
}

/// A surface raised over a panel: cards, popovers, map controls.
pub fn raised(cx: &App) -> Hsla {
    cx.theme().popover
}

/// Borders between surfaces and around cards.
pub fn hairline(cx: &App) -> Hsla {
    cx.theme().border
}

/// Secondary text: explanations, hints, timestamps.
pub fn muted_text(cx: &App) -> Hsla {
    cx.theme().muted_foreground
}

/// The fill of a selected item.
pub fn selected_fill(cx: &App) -> Hsla {
    cx.theme().primary.opacity(SELECTED_FILL)
}

/// The border of a selected item.
pub fn selected_border(cx: &App) -> Hsla {
    cx.theme().primary.opacity(SELECTED_BORDER)
}

/// What a message is about, which picks its colour and icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Success,
    Warning,
    Error,
}

impl Tone {
    /// The status colour.
    #[must_use]
    pub fn colour(self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            Self::Info => theme.info,
            Self::Success => theme.success,
            Self::Warning => theme.warning,
            Self::Error => theme.danger,
        }
    }

    /// The status colour, faint enough to fill behind text.
    #[must_use]
    pub fn fill(self, cx: &App) -> Hsla {
        self.colour(cx).opacity(TONE_FILL)
    }

    /// The status colour for a border around [`Self::fill`].
    #[must_use]
    pub fn border(self, cx: &App) -> Hsla {
        self.colour(cx).opacity(TONE_BORDER)
    }

    /// The icon that says the same as the colour, for readers who can't tell
    /// the colours apart.
    #[must_use]
    pub fn icon(self) -> IconName {
        match self {
            Self::Info => IconName::Info,
            Self::Success => IconName::CircleCheck,
            Self::Warning => IconName::TriangleAlert,
            Self::Error => IconName::CircleAlert,
        }
    }
}

/// A status icon at `size`, in its tone's colour.
pub fn tone_icon(tone: Tone, size: f32, cx: &App) -> Icon {
    Icon::new(tone.icon())
        .size(px(size))
        .text_color(tone.colour(cx))
}

/// A section's title: the sidebar's sections and the settings pages.
pub fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(TEXT_TITLE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

/// A group's label inside a section, in small capitals.
pub fn overline(text: impl Into<SharedString>, cx: &App) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(px(TEXT_OVERLINE))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted_text(cx))
        .child(SharedString::from(text.to_uppercase()))
}

/// Body text with emphasis: a row's name, a setting's title.
pub fn label(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(TEXT_BODY))
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
}

/// Secondary text: explanations and hints under a title or row.
pub fn secondary(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(TEXT_SECONDARY))
        .text_color(muted_text(cx))
        .child(text.into())
}

/// A titled block with one line of explanation under the title.
pub fn heading(
    title_text: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    cx: &App,
) -> Div {
    v_flex()
        .gap(px(SPACE_XS))
        .child(title(title_text))
        .child(secondary(subtitle, cx))
}

/// A card: a raised surface with a hairline border.
pub fn card(cx: &App) -> Div {
    v_flex()
        .p(px(SPACE_LG))
        .gap(px(SPACE_MD))
        .rounded(px(RADIUS_CARD))
        .border_1()
        .border_color(hairline(cx))
        .bg(raised(cx))
}

/// The selection marker shared by presets and graphics cards.
pub fn radio_dot(checked: bool, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .size(px(RADIO_SIZE))
        .flex_none()
        .rounded_full()
        .border_2()
        .border_color(if checked { theme.primary } else { theme.input })
        .flex()
        .items_center()
        .justify_center()
        .children(checked.then(|| div().size(px(RADIO_DOT)).rounded_full().bg(theme.primary)))
}

/// A round status dot, filled with `colour` or hollow without one.
pub fn status_dot(colour: Option<Hsla>, cx: &App) -> Div {
    let dot = div().size(px(STATUS_DOT)).flex_none().rounded_full();
    match colour {
        Some(colour) => dot.bg(colour),
        None => dot.border_1().border_color(muted_text(cx)),
    }
}

/// The role a button plays, which sets how loudly it asks to be pressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonRole {
    /// The one main action of an area: filled with the accent.
    Primary,
    /// Other actions: outlined, neutral.
    Secondary,
    /// Low-emphasis and icon-only actions: no fill until hovered.
    Ghost,
    /// An action that deletes something: red text, no fill until hovered.
    /// The confirmation it opens uses a filled danger button.
    Destructive,
}

/// A labelled button of `role`, at the shared control height.
pub fn button(
    id: impl Into<ElementId>,
    role: ButtonRole,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    with_role(Button::new(id), role, cx)
        .small()
        .h(px(CONTROL_HEIGHT))
        .px(px(BUTTON_PADDING_X))
        .label(label)
}

/// An icon-only ghost button. The tooltip names it for screen readers too.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).ghost().small().icon(icon).tooltip(tooltip)
}

/// Applies `role`'s look to `button`, keeping its size and content.
pub fn with_role(button: Button, role: ButtonRole, cx: &App) -> Button {
    match role {
        ButtonRole::Primary => button.primary(),
        ButtonRole::Secondary => button.outline(),
        ButtonRole::Ghost => button.ghost(),
        ButtonRole::Destructive => button.custom(destructive(cx)),
    }
}

fn destructive(cx: &App) -> ButtonCustomVariant {
    let danger = cx.theme().danger;
    ButtonCustomVariant::new(cx)
        .foreground(danger)
        .hover(danger.opacity(DESTRUCTIVE_HOVER))
        .active(danger.opacity(DESTRUCTIVE_ACTIVE))
}
