//! The rail overlay section of the sidebar: preset cards, Customize, "Copy
//! link for NIMBY Rails" and the links copied so far.

use std::time::SystemTime;

use gpui_kit::component::button::{Button, ButtonVariants, Toggle, ToggleVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext, Context, Div, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription,
    TestSupportExt, Window, div, px,
};

use super::customize::Customize;
use super::model::{self, LinkRow, LinkStatus, PRESET_CARDS, StatusKind};
use super::state::RailState;

pub const TITLE: &str = "Rail overlay";
pub const SUBTITLE: &str = "OpenRailwayMap, drawn on your computer";
const CUSTOMIZE_LABEL: &str = "Customize...";
const CUSTOM_LABEL: &str = "Custom";
const COPY_LABEL: &str = "Copy link for NIMBY Rails";
const COPY_NOTE: &str = "Each link keeps the settings it was copied with.";
const COPIED_NOTE: &str = "Copied. This link keeps these settings: if you change them in Turnout later, this source in NIMBY Rails stays the same. Copy a new link for other settings.";
const COPIED_LINK_LABEL: &str = "Link for NIMBY Rails";
const LINKS_TITLE: &str = "Links you've copied";
const LINKS_EMPTY: &str = "Copy a link to put this overlay in NIMBY Rails.";
const COPY_AGAIN_LABEL: &str = "Copy again";
const UNAVAILABLE_TITLE: &str = "The rail overlay can't draw on this computer";
const SHEET_TITLE: &str = "Customize the rail overlay";
const SHEET_WIDTH: f32 = 400.0;

const SECTION_GAP: f32 = 12.0;
const ROW_GAP: f32 = 4.0;
const STATUS_DOT: f32 = 8.0;
const LINK_PADDING: f32 = 8.0;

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

    fn open_customize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let customize = cx.new(|cx| Customize::new(self.state.clone(), window, cx));
        window.open_sheet(cx, move |sheet, _, _| {
            sheet
                .title(SHEET_TITLE)
                .size(px(SHEET_WIDTH))
                .child(customize.clone())
        });
    }

    fn header(cx: &App) -> Div {
        v_flex()
            .gap(px(ROW_GAP))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(TITLE),
            )
            .child(muted(SUBTITLE, cx))
    }

    fn presets(&self, cx: &App) -> Div {
        let options = self.state.read(cx).options();
        let active = model::active_preset(options).map(|card| card.preset);
        let cards = PRESET_CARDS.iter().enumerate().map(|(index, card)| {
            let state = self.state.clone();
            let preset = card.preset;
            Toggle::new(indexed_id(PRESET_ID, index))
                .label(card.label)
                .small()
                .outline()
                .checked(active == Some(preset))
                .tooltip(card.hint)
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.apply_preset(preset, cx));
                })
        });
        let custom = active.is_none().then(|| {
            Toggle::new(CUSTOM_ID)
                .label(CUSTOM_LABEL)
                .small()
                .outline()
                .checked(true)
        });
        h_flex()
            .flex_wrap()
            .gap(px(ROW_GAP))
            .children(cards)
            .children(custom)
    }

    fn copy_area(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let unavailable = state.unavailable().map(str::to_owned);
        let copied = state.copied().is_some();
        let error = state.error().map(str::to_owned);
        let copy = Button::new(COPY_ID)
            .primary()
            .label(COPY_LABEL)
            .disabled(unavailable.is_some())
            .when_some(unavailable.clone(), Button::tooltip)
            .on_click(cx.listener(|this, _, window, cx| this.copy_link(window, cx)));
        v_flex()
            .gap(px(ROW_GAP))
            .children(unavailable.map(|reason| problem(UNAVAILABLE_TITLE, &reason, cx)))
            .child(copy)
            .child(muted(COPY_NOTE, cx))
            .children(copied.then(|| {
                v_flex()
                    .gap(px(ROW_GAP))
                    .child(div().text_xs().child(COPIED_NOTE))
                    .child(
                        Input::new(&self.link_field)
                            .id(COPIED_LINK_ID)
                            .aria_label(COPIED_LINK_LABEL)
                            .readonly(true)
                            .small(),
                    )
            }))
            .children(error.map(|error| problem("Something went wrong", &error, cx)))
    }

    fn links(&self, cx: &App) -> Div {
        let rows = self.state.read(cx).rows();
        let now = SystemTime::now();
        let title = div()
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(format!("{LINKS_TITLE} ({})", rows.len()));
        let list = v_flex().id(LINKS_ID).gap(px(ROW_GAP));
        let list = if rows.is_empty() {
            list.child(muted(LINKS_EMPTY, cx))
        } else {
            list.children(
                rows.into_iter()
                    .enumerate()
                    .map(|(index, row)| self.link_row(index, row, now, cx)),
            )
        };
        v_flex().gap(px(ROW_GAP)).child(title).child(list)
    }

    fn link_row(&self, index: usize, row: LinkRow, now: SystemTime, cx: &App) -> impl IntoElement {
        let status = model::link_status(row.activity.as_ref(), now);
        let copy_again = row.url.map(|url| {
            let state = self.state.clone();
            Button::new(indexed_id(LINK_COPY_ID, index))
                .label(COPY_AGAIN_LABEL)
                .xsmall()
                .ghost()
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| state.copy_again(&url, cx));
                })
        });
        let theme = cx.theme();
        v_flex()
            .id(indexed_id(LINK_ID, index))
            .p(px(LINK_PADDING))
            .gap(px(ROW_GAP))
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .gap(px(ROW_GAP))
                    .child(
                        div()
                            .id(indexed_id(LINK_NAME_ID, index))
                            .test_support()
                            .aria_label(row.name.clone())
                            .text_sm()
                            .child(row.name),
                    )
                    .children(copy_again),
            )
            .child(
                muted(&row.detail, cx)
                    .id(indexed_id(LINK_DETAIL_ID, index))
                    .test_support()
                    .aria_label(row.detail.clone()),
            )
            .child(status_line(index, &status, cx))
    }
}

impl Render for RailPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id(SECTION_ID)
            .gap(px(SECTION_GAP))
            .child(Self::header(cx))
            .child(self.presets(cx))
            .child(
                Button::new(CUSTOMIZE_ID)
                    .label(CUSTOMIZE_LABEL)
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.open_customize(window, cx))),
            )
            .child(self.copy_area(cx))
            .child(self.links(cx))
    }
}

/// The dot and words of a link's NIMBY Rails status. The words are the
/// element's accessible label, which screen readers announce as a status.
fn status_line(index: usize, status: &LinkStatus, cx: &App) -> impl IntoElement {
    h_flex()
        .gap(px(ROW_GAP))
        .child(status_dot(status.kind, cx))
        .child(
            div()
                .id(indexed_id(LINK_STATUS_ID, index))
                .role(Role::Status)
                .test_support()
                .aria_label(status.text.clone())
                .text_xs()
                .child(status.text.clone()),
        )
}

/// A filled dot for tiles NIMBY Rails loaded, a hollow one for nothing seen.
fn status_dot(kind: StatusKind, cx: &App) -> Div {
    let theme = cx.theme();
    let dot = div().size(px(STATUS_DOT)).rounded_full();
    let colour: Option<Hsla> = match kind {
        StatusKind::NotSeen => None,
        StatusKind::Opened => Some(theme.info),
        StatusKind::Recent => Some(theme.success),
        StatusKind::Earlier => Some(theme.muted_foreground),
        StatusKind::Failing => Some(theme.warning),
    };
    match colour {
        Some(colour) => dot.bg(colour),
        None => dot.border_1().border_color(theme.muted_foreground),
    }
}

fn muted(text: &str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_owned())
}

fn problem(title: &str, body: &str, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .p(px(LINK_PADDING))
        .gap(px(ROW_GAP))
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.danger)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .child(muted(body, cx))
}
