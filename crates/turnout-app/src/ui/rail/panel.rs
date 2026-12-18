//! The Rail overlay page: preset cards, the way into Customize, "Copy link
//! for NIMBY Rails" and the links copied so far.

use std::time::SystemTime;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, TestSupportExt,
    Window, div, px,
};

use super::model::{self, LinkRow, LinkStatus, PRESET_CARDS, StatusKind};
use super::state::RailState;
use crate::assets::Lucide;
use crate::ui::alert::Alert;
use crate::ui::style::{self, ButtonRole};
use crate::ui::workspace;

pub const TITLE: &str = "Rail overlay";
pub const SUBTITLE: &str = "OpenRailwayMap, drawn on your computer";
const PREVIEW_LABEL: &str = "Show on the preview map";
const CUSTOM_LABEL: &str = "Custom";
const CUSTOM_HINT: &str = "Your own mix, set in Customize";
const CUSTOMIZE_LABEL: &str = "Customize";
const COPY_LABEL: &str = "Copy link for NIMBY Rails";
const COPY_NOTE: &str = "Each link keeps the settings it was copied with.";
const COPIED_NOTE: &str = "Copied. This link keeps these settings: if you change them in Turnout later, this source in NIMBY Rails stays the same. Copy a new link for other settings.";
const COPIED_LINK_LABEL: &str = "Link for NIMBY Rails";
const LINKS_TITLE: &str = "Links you've copied";
const COPY_AGAIN_LABEL: &str = "Copy again";
const UNAVAILABLE_TITLE: &str = "The rail overlay can't draw on this computer";
const ERROR_TITLE: &str = "Something went wrong";
/// Link rows line their text up after the status dot.
const LINK_TEXT_INDENT: f32 = style::STATUS_DOT + style::SPACE_MD;
const UNAVAILABLE_ID: &str = "rail-unavailable";
const ERROR_ID: &str = "rail-error";
const RADIO_SIZE: f32 = 14.0;
const RADIO_DOT: f32 = 6.0;
const SWATCH_WIDTH: f32 = 28.0;
const SWATCH_HEIGHT: f32 = 18.0;
const SWATCH_RADIUS: f32 = 4.0;

/// Three colours from each preset's legend, in [`PRESET_CARDS`] order, so the
/// list hints at what each preset draws.
const PRESET_SWATCHES: [[u32; 3]; 7] = [
    [0x00ff_8100, 0x00c4_b600, 0x0087_8787],
    [0x0000_c800, 0x00ff_d000, 0x00e0_0000],
    [0x001d_6ff2, 0x00ff_c800, 0x00d8_1c1c],
    [0x00ff_cc00, 0x0000_b0f0, 0x00a0_00a0],
    [0x0000_9688, 0x007c_4dff, 0x00ff_7043],
    [0x003f_51b5, 0x00e9_1e63, 0x008b_c34a],
    [0x0000_77ff, 0x00ff_5500, 0x0022_aa44],
];
/// Greys for a mix of options no preset makes.
const CUSTOM_SWATCH: [u32; 3] = [0x009a_9ba3, 0x006a_6a73, 0x00c8_c8cc];

/// Element ids, used by the tests and the driver.
pub const SECTION_ID: &str = "rail-overlay";
pub const PRESET_ID: &str = "rail-preset";
pub const CUSTOM_ID: &str = "rail-preset-custom";
pub const CUSTOMIZE_ID: &str = "rail-customize";
pub const COPY_ID: &str = "rail-copy-link";
pub const COPIED_LINK_ID: &str = "rail-copied-link";
pub const LINKS_ID: &str = "rail-links";
pub const LINK_ID: &str = "rail-link";
pub const LINK_NAME_ID: &str = "rail-link-name";
pub const LINK_DETAIL_ID: &str = "rail-link-detail";
pub const LINK_STATUS_ID: &str = "rail-link-status";
pub const LINK_COPY_ID: &str = "rail-link-copy";

/// The id of the `index`th element of a repeated kind, e.g. `rail-link-status-0`.
#[must_use]
pub fn indexed_id(kind: &str, index: usize) -> SharedString {
    SharedString::from(format!("{kind}-{index}"))
}

/// The rail overlay section. It keeps the copied link's selectable field, and
/// renders the app-wide [`RailState`].
pub struct RailPanel {
    state: Entity<RailState>,
    link_field: Entity<InputState>,
    _observe: Subscription,
}

impl RailPanel {
    pub fn new(state: Entity<RailState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let copied = state
            .read(cx)
            .copied()
            .map_or_else(String::new, |link| model::link_url(&link.query));
        let link_field = cx.new(|cx| InputState::new(window, cx).default_value(copied));
        let observe = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            link_field,
            _observe: observe,
        }
    }

    fn copy_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.state.update(cx, RailState::copy_link) else {
            return;
        };
        self.link_field
            .update(cx, |field, cx| field.set_value(url, window, cx));
    }

    fn header(cx: &App) -> Div {
        style::heading(TITLE, SUBTITLE, cx)
    }

    fn presets(&self, cx: &App) -> Div {
        let options = self.state.read(cx).options();
        let active = model::active_preset(options).map(|card| card.preset);
        let rows = PRESET_CARDS.iter().enumerate().map(|(index, card)| {
            let state = self.state.clone();
            let preset = card.preset;
            preset_row(
                indexed_id(PRESET_ID, index),
                card.label,
                card.hint,
                PRESET_SWATCHES.get(index).copied(),
                active == Some(preset),
                cx,
            )
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| state.apply_preset(preset, cx));
            })
            .test_support()
        });
        let custom = active.is_none().then(|| {
            preset_row(CUSTOM_ID.into(), CUSTOM_LABEL, CUSTOM_HINT, None, true, cx).test_support()
        });
        v_flex()
            .gap(px(style::SPACE_XS))
            .children(rows)
            .children(custom)
    }

    /// The way into Customize: what the options are now, and a chevron.
    fn customize_row(&self, cx: &App) -> impl IntoElement {
        let summary = model::options_summary(self.state.read(cx).options());
        let theme = cx.theme();
        let hover = theme.secondary_hover;
        h_flex()
            .id(CUSTOMIZE_ID)
            .test_support()
            .aria_label(CUSTOMIZE_LABEL)
            .w_full()
            .gap(px(style::SPACE_MD))
            .p(px(style::SPACE_MD))
            .rounded(px(style::RADIUS_CARD))
            .border_1()
            .border_color(style::hairline(cx))
            .cursor_pointer()
            .hover(move |row| row.bg(hover))
            .child(Icon::new(Lucide::SlidersHorizontal).text_color(style::muted_text(cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(style::label(CUSTOMIZE_LABEL))
                    .child(style::secondary(summary, cx).truncate()),
            )
            .child(Icon::new(IconName::ChevronRight).text_color(style::muted_text(cx)))
            .on_click(|_, _, cx| workspace::customize(true, cx))
    }

    fn copy_area(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let unavailable = state.unavailable().map(str::to_owned);
        let copied = state.copied().is_some();
        let error = state.error().map(str::to_owned);
        let copy = style::button(COPY_ID, ButtonRole::Primary, COPY_LABEL, cx)
            .icon(if copied {
                IconName::Check
            } else {
                IconName::Copy
            })
            .w_full()
            .disabled(unavailable.is_some())
            .when_some(unavailable.clone(), Button::tooltip)
            .on_click(cx.listener(|this, _, window, cx| this.copy_link(window, cx)));
        v_flex()
            .gap(px(style::SPACE_SM))
            .children(
                unavailable
                    .map(|reason| Alert::error(UNAVAILABLE_ID, UNAVAILABLE_TITLE).body(reason)),
            )
            .child(copy)
            .child(style::secondary(COPY_NOTE, cx))
            .children(copied.then(|| {
                v_flex()
                    .gap(px(style::SPACE_SM))
                    .child(style::secondary(COPIED_NOTE, cx))
                    .child(
                        Input::new(&self.link_field)
                            .id(COPIED_LINK_ID)
                            .aria_label(COPIED_LINK_LABEL)
                            .readonly(true)
                            .small(),
                    )
            }))
            .children(error.map(|error| Alert::error(ERROR_ID, ERROR_TITLE).body(error)))
    }

    /// The links copied so far, one compact row each. Hidden until the first
    /// copy: the note under the button already says what a link is for.
    fn links(&self, cx: &App) -> Option<Div> {
        let rows = self.state.read(cx).rows();
        if rows.is_empty() {
            return None;
        }
        let now = SystemTime::now();
        let title = style::overline(format!("{LINKS_TITLE} ({})", rows.len()), cx);
        let list = v_flex().id(LINKS_ID).children(
            rows.into_iter()
                .enumerate()
                .map(|(index, row)| self.link_row(index, row, now, cx)),
        );
        Some(v_flex().gap(px(style::SPACE_XS)).child(title).child(list))
    }

    fn link_row(&self, index: usize, row: LinkRow, now: SystemTime, cx: &App) -> impl IntoElement {
        let status = model::link_status(row.activity.as_ref(), now);
        let copy_again = row.url.map(|url| {
            let state = self.state.clone();
            style::icon_button(
                indexed_id(LINK_COPY_ID, index),
                IconName::Copy,
                COPY_AGAIN_LABEL,
            )
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| state.copy_again(&url, cx));
            })
        });
        v_flex()
            .id(indexed_id(LINK_ID, index))
            .py(px(style::SPACE_XS))
            .child(
                h_flex()
                    .h(px(style::ROW_HEIGHT))
                    .gap(px(style::SPACE_MD))
                    .child(status_dot(status.kind, cx))
                    .child(
                        style::label(row.name.clone())
                            .id(indexed_id(LINK_NAME_ID, index))
                            .test_support()
                            .aria_label(row.name)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .children(copy_again),
            )
            .child(
                h_flex()
                    .pl(px(LINK_TEXT_INDENT))
                    .gap(px(style::SPACE_XS))
                    .min_w_0()
                    .child(
                        style::secondary(row.detail.clone(), cx)
                            .id(indexed_id(LINK_DETAIL_ID, index))
                            .test_support()
                            .aria_label(row.detail)
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate(),
                    )
                    .child(style::secondary("·", cx).flex_none())
                    .child(status_words(index, &status, cx)),
            )
    }
}

impl Render for RailPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id(SECTION_ID)
            .gap(px(style::SPACE_LG))
            .child(Self::header(cx))
            .child(
                Switch::new("rail-preview")
                    .label(PREVIEW_LABEL)
                    .checked(self.state.read(cx).preview_visible())
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.state
                            .update(cx, |state, cx| state.set_preview_visible(*on, cx));
                    })),
            )
            .child(self.presets(cx))
            .child(self.customize_row(cx))
            .child(self.copy_area(cx))
            .children(self.links(cx))
    }
}

/// One preset in the list: a radio dot, a swatch of its colours, its name
/// and one line on what it shows. The one in use has an accent fill.
fn preset_row(
    id: SharedString,
    label: &'static str,
    hint: &'static str,
    swatch: Option<[u32; 3]>,
    checked: bool,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    let theme = cx.theme();
    let dot = div()
        .size(px(RADIO_SIZE))
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(if checked { theme.primary } else { theme.border })
        .flex()
        .items_center()
        .justify_center()
        .children(checked.then(|| div().size(px(RADIO_DOT)).rounded_full().bg(theme.primary)));
    let swatch = h_flex()
        .w(px(SWATCH_WIDTH))
        .h(px(SWATCH_HEIGHT))
        .flex_none()
        .rounded(px(SWATCH_RADIUS))
        .overflow_hidden()
        .border_1()
        .border_color(style::hairline(cx))
        .children(
            swatch
                .unwrap_or(CUSTOM_SWATCH)
                .map(|colour| div().flex_1().h_full().bg(gpui_kit::rgb(colour))),
        );
    h_flex()
        .id(id)
        .aria_label(label)
        .w_full()
        .gap(px(style::SPACE_MD))
        .px(px(style::SPACE_MD))
        .py(px(style::SPACE_SM))
        .rounded(px(style::RADIUS_CARD))
        .border_1()
        .cursor_pointer()
        .map(|row| {
            if checked {
                row.bg(style::selected_fill(cx))
                    .border_color(style::selected_border(cx))
            } else {
                let hover = theme.secondary_hover;
                row.border_color(gpui_kit::transparent_black())
                    .hover(move |row| row.bg(hover))
            }
        })
        .child(dot)
        .child(swatch)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(style::label(label))
                .child(style::secondary(hint, cx).truncate()),
        )
}

/// The words of a link's NIMBY Rails status. They are the element's
/// accessible label, which screen readers announce as a status.
fn status_words(index: usize, status: &LinkStatus, cx: &App) -> impl IntoElement {
    style::secondary(status.text.clone(), cx)
        .id(indexed_id(LINK_STATUS_ID, index))
        .role(Role::Status)
        .test_support()
        .aria_label(status.text.clone())
        .flex_none()
}

/// A filled dot for tiles NIMBY Rails loaded, a hollow one for nothing seen.
pub(super) fn status_dot(kind: StatusKind, cx: &App) -> Div {
    let theme = cx.theme();
    let colour: Option<Hsla> = match kind {
        StatusKind::NotSeen => None,
        StatusKind::Opened => Some(theme.info),
        StatusKind::Recent => Some(theme.success),
        StatusKind::Earlier => Some(theme.muted_foreground),
        StatusKind::Failing => Some(theme.warning),
    };
    style::status_dot(colour, cx)
}
