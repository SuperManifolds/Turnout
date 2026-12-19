//! The Rail overlay page: preset cards, the way into Customize, "Copy link
//! for NIMBY Rails" and the links copied so far.

use std::time::{Duration, SystemTime};

use gpui_kit::base::Radio;
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, TestSupportExt, Window,
    div, px,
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
const COPY_FEEDBACK: Duration = Duration::from_secs(2);
const LINKS_TITLE: &str = "Links you've copied";
const COPY_AGAIN_LABEL: &str = "Copy again";
const UNAVAILABLE_TITLE: &str = "The rail overlay can't draw on this computer";
const ERROR_TITLE: &str = "Something went wrong";
/// Link rows line their text up after the status dot.
const LINK_TEXT_INDENT: f32 = style::STATUS_DOT + style::SPACE_MD;
const UNAVAILABLE_ID: &str = "rail-unavailable";
const ERROR_ID: &str = "rail-error";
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

/// The rail overlay section and its transient clipboard feedback.
pub struct RailPanel {
    state: Entity<RailState>,
    copy_feedback: Option<Task<()>>,
    _observe: Subscription,
}

impl RailPanel {
    pub fn new(state: Entity<RailState>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&state, |_, _, cx| cx.notify());
        Self {
            state,
            copy_feedback: None,
            _observe: observe,
        }
    }

    fn copy_link(&mut self, cx: &mut Context<Self>) {
        self.copy_feedback = self.state.update(cx, RailState::copy_link).map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COPY_FEEDBACK).await;
                let _ = this.update(cx, |panel, cx| {
                    panel.copy_feedback = None;
                    cx.notify();
                });
            })
        });
        cx.notify();
    }

    fn header(cx: &App) -> Div {
        style::heading(TITLE, SUBTITLE, cx)
    }

    /// The way into Customize: what the options are now, and a chevron.
    fn customize_row(&self, cx: &App) -> impl IntoElement {
        let summary = model::options_summary(self.state.read(cx).options());
        let theme = cx.theme();
        let hover = theme.secondary_hover;
        h_flex()
            .id(CUSTOMIZE_ID)
            .test_support()
            .role(Role::Button)
            .focusable()
            .tab_index(0)
            .focus(|row| row.border_color(style::selected_border(cx)))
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
        let unavailable = crate::ui::notices::rail_draw_error(state, cx);
        let copied = self.copy_feedback.is_some();
        let error = state.error().map(str::to_owned);
        let copy = style::button(
            COPY_ID,
            ButtonRole::Primary,
            if copied { "Copied" } else { COPY_LABEL },
            cx,
        )
        .icon(if copied {
            IconName::Check
        } else {
            IconName::Copy
        })
        .w_full()
        .disabled(state.unavailable().is_some())
        .when_some(unavailable.clone(), Button::tooltip)
        .on_click(cx.listener(|this, _, _, cx| this.copy_link(cx)));
        v_flex()
            .gap(px(style::SPACE_SM))
            .children(
                unavailable
                    .map(|reason| Alert::error(UNAVAILABLE_ID, UNAVAILABLE_TITLE).body(reason)),
            )
            .child(copy)
            .child(style::secondary(COPY_NOTE, cx))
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
                format!("{COPY_AGAIN_LABEL}: {url}"),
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
            .child(presets(&self.state, PRESET_ID, true, cx))
            .child(self.customize_row(cx))
            .child(self.copy_area(cx))
            .children(self.links(cx))
    }
}

pub(crate) fn presets(state: &Entity<RailState>, id: &'static str, hints: bool, cx: &App) -> Div {
    let active = model::active_preset(state.read(cx).options()).map(|card| card.preset);
    let rows = PRESET_CARDS.iter().enumerate().map(|(index, card)| {
        let state = state.clone();
        let preset = card.preset;
        preset_row(
            indexed_id(id, index),
            card.label,
            hints.then_some(card.hint),
            PRESET_SWATCHES.get(index).copied(),
            active == Some(preset),
            cx,
        )
        .on_change(move |_, _, _, cx| {
            state.update(cx, |state, cx| state.apply_preset(preset, cx));
        })
    });
    let custom = active.is_none().then(|| {
        preset_row(
            CUSTOM_ID.into(),
            CUSTOM_LABEL,
            hints.then_some(CUSTOM_HINT),
            None,
            true,
            cx,
        )
    });
    v_flex()
        .gap(px(style::SPACE_XS))
        .children(rows)
        .children(custom)
}

/// One preset in the list: a radio dot, a swatch of its colours, its name
/// and one line on what it shows. The one in use has an accent fill.
fn preset_row(
    id: SharedString,
    label: &'static str,
    hint: Option<&'static str>,
    swatch: Option<[u32; 3]>,
    checked: bool,
    cx: &App,
) -> Radio {
    let theme = cx.theme();
    let dot = style::radio_dot(checked, cx);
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
    Radio::new(id)
        .checked(checked)
        .accessibility_label(label)
        .flex()
        .items_center()
        .focus(|row| row.border_color(style::selected_border(cx)))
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
                .children(hint.map(|hint| style::secondary(hint, cx).truncate())),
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
