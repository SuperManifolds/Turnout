//! The shapes every settings page is built from: a header, then rows with a
//! title, one line of explanation and the control.

use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    App, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, TestSupportExt, div, px,
};

const PAGE_GAP: f32 = 20.0;
const HEADER_GAP: f32 = 4.0;
const ROW_GAP: f32 = 6.0;
const ROW_CONTROL_GAP: f32 = 16.0;
const ROW_PADDING_Y: f32 = 12.0;
const TEXT_MAX_WIDTH: f32 = 460.0;

/// The page: its title, its one-line purpose, an optional status on the right
/// (the "Saved" tick), then its rows.
pub fn page(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    status: Option<gpui_kit::AnyElement>,
    cx: &App,
) -> Div {
    let header = h_flex()
        .items_start()
        .justify_between()
        .gap(px(ROW_CONTROL_GAP))
        .child(
            v_flex()
                .gap(px(HEADER_GAP))
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.into()),
                )
                .child(muted(description, cx)),
        )
        .children(status);
    v_flex().w_full().gap(px(PAGE_GAP)).child(header)
}

/// A setting with its control to the right of the explanation.
pub fn row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    h_flex()
        .w_full()
        .py(px(ROW_PADDING_Y))
        .gap(px(ROW_CONTROL_GAP))
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(text_block(title, description, cx))
        .child(div().flex_shrink_0().child(control))
}

/// A setting whose control needs the page's width, under the explanation.
pub fn stacked_row(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    body: impl IntoElement,
    cx: &App,
) -> Div {
    v_flex()
        .w_full()
        .py(px(ROW_PADDING_Y))
        .gap(px(ROW_GAP))
        .border_b_1()
        .border_color(cx.theme().border)
        .child(text_block(title, description, cx))
        .child(body)
}

fn text_block(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    cx: &App,
) -> Div {
    v_flex()
        .min_w_0()
        .max_w(px(TEXT_MAX_WIDTH))
        .gap(px(HEADER_GAP))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(title.into()),
        )
        .child(muted(description, cx))
}

/// Secondary text: explanations and hints.
pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// A line that tells the user something went wrong, findable by `id` in tests.
pub fn problem(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .text_xs()
        .text_color(cx.theme().danger)
        .child(text.into())
        .test_support()
}

/// A short confirmation, such as "Saved" or "Copied", findable by `id` in tests.
pub fn confirmation(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .text_xs()
        .text_color(cx.theme().success)
        .child(text.into())
        .test_support()
}

/// Status text that is neither good nor bad news, findable by `id` in tests.
pub fn status(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    div()
        .id(id)
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .test_support()
}
