//! The Rail overlay page: preset cards, the Customize sub-page with every
//! option, "Copy link for NIMBY Rails", and the links copied so far with what
//! NIMBY Rails did with each.
//!
//! - [`seam`]: what the panel asks of the ORM server ([`RailBackend`]), and a
//!   fake for tests and the example.
//! - [`model`]: presets, the option table, link URLs and names, and the NIMBY
//!   Rails status words. Plain Rust.
//! - [`RailSection`]: the page's element, and [`CustomizePage`] for its
//!   Customize sub-page (`ui::workspace` routes between them).
//!
//! [`init`] installs the backend once at startup. The copied links' status is
//! re-read every 30 seconds; [`refresh`] re-reads it at once, for a backend
//! event about NIMBY Rails activity.
//!
//! The Tauri app's `orm_controls` setting (toolbar, presets or both) has no
//! place here: the panel always shows presets first and every option under
//! Customize. The key stays in the store, unread by this module.

pub(crate) mod customize;
pub mod model;
pub(crate) mod panel;
pub mod seam;
mod state;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::{
    App, AppContext, Entity, Global, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Role, StatefulInteractiveElement, Styled, TestSupportExt, Window, px,
};

pub use customize::{CustomizePage, OPTION_ID, PAGE_ID as CUSTOMIZE_PAGE_ID, RESET_ID, SIZE_ID};
pub use panel::{
    COPY_ID, CUSTOM_ID, CUSTOMIZE_ID, LINK_COPY_ID, LINK_DETAIL_ID, LINK_ID, LINK_NAME_ID,
    LINK_STATUS_ID, LINKS_ID, PRESET_ID, RailPanel, SECTION_ID, indexed_id,
};
pub use seam::{OrmActivity, OrmLink, RailBackend};
pub use state::RailState;

use super::style;

/// Element id of the title bar's NIMBY Rails status.
pub const NIMBY_CHIP_ID: &str = "nimby-chip";
const CHIP_GAP: f32 = style::SPACE_SM;
const CHIP_PADDING_X: f32 = style::SPACE_MD;

/// The key the page keeps its panel under in each window.
const PANEL_KEY: &str = "rail-panel";

/// The app-wide rail overlay state.
struct Rail(Entity<RailState>);

impl Global for Rail {}

/// Installs the rail overlay state over `backend`. Call once at startup.
pub fn init(backend: Rc<dyn RailBackend>, cx: &mut App) {
    let state = cx.new(|cx| RailState::new(backend, cx));
    cx.set_global(Rail(state));
}

/// The app-wide rail overlay state, once [`init`] ran.
#[must_use]
pub fn state(cx: &App) -> Option<Entity<RailState>> {
    cx.try_global::<Rail>().map(|rail| rail.0.clone())
}

/// Re-reads the copied links and NIMBY Rails' activity.
pub fn refresh(cx: &mut App) {
    if let Some(state) = state(cx) {
        state.update(cx, RailState::refresh);
    }
}

/// The title bar's word on NIMBY Rails: a status dot and what the game did
/// lately with any source. Empty before [`init`].
#[derive(IntoElement)]
pub struct NimbyChip;

impl RenderOnce for NimbyChip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(state) = state(cx) else {
            return gpui_kit::Empty.into_any_element();
        };
        let summary = state.read(cx).summary.clone();
        h_flex()
            .id(NIMBY_CHIP_ID)
            .role(Role::Status)
            .test_support()
            .aria_label(summary.text.clone())
            .min_w_0()
            .gap(px(CHIP_GAP))
            .px(px(CHIP_PADDING_X))
            .text_size(px(style::TEXT_SECONDARY))
            .text_color(style::muted_text(cx))
            .child(panel::status_dot(summary.kind, cx))
            .children((!super::workspace::compact(window)).then(|| {
                gpui_kit::div()
                    .min_w_0()
                    .truncate()
                    .child(summary.text.clone())
            }))
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(summary.text.clone()).build(window, cx)
            })
            .into_any_element()
    }
}

/// The Rail overlay page. Each window keeps its own [`RailPanel`] over the
/// shared [`RailState`].
#[derive(IntoElement)]
pub struct RailSection;

impl RenderOnce for RailSection {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(state) = state(cx) else {
            return super::section(panel::TITLE, panel::SUBTITLE, cx).into_any_element();
        };
        window
            .use_keyed_state(PANEL_KEY, cx, |_, cx| RailPanel::new(state, cx))
            .into_any_element()
    }
}
