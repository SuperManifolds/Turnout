//! The rail overlay section of the sidebar: preset cards, a Customize sheet
//! with every option, "Copy link for NIMBY Rails", and the links copied so
//! far with what NIMBY Rails did with each.
//!
//! - [`seam`]: what the panel asks of the ORM server ([`RailBackend`]), and a
//!   fake for tests and the example.
//! - [`model`]: presets, the option table, link URLs and names, and the NIMBY
//!   Rails status words. Plain Rust.
//! - [`RailSection`]: the element the main window's sidebar shows.
//!
//! [`init`] installs the backend once at startup. The copied links' status is
//! re-read every 30 seconds; [`refresh`] re-reads it at once, for a backend
//! event about NIMBY Rails activity.
//!
//! The Tauri app's `orm_controls` setting (toolbar, presets or both) has no
//! place here: the panel always shows presets first and every option under
//! Customize. The key stays in the store, unread by this module.

mod customize;
pub mod model;
mod panel;
pub mod seam;
mod state;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use std::rc::Rc;

use gpui_kit::{App, AppContext, Entity, Global, IntoElement, RenderOnce, Window};

pub use customize::{OPTION_ID, RESET_ID, SHEET_ID, SIZE_ID};
pub use panel::{
    COPIED_LINK_ID, COPY_ID, CUSTOM_ID, CUSTOMIZE_ID, LINK_COPY_ID, LINK_DETAIL_ID, LINK_ID,
    LINK_NAME_ID, LINK_STATUS_ID, LINKS_ID, PRESET_ID, RailPanel, SECTION_ID, indexed_id,
};
pub use seam::{OrmActivity, OrmLink, RailBackend};
pub use state::RailState;

/// The key the section keeps its panel under in each window.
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

/// The sidebar section the main window shows first. Each window keeps its
/// own [`RailPanel`] over the shared [`RailState`].
#[derive(IntoElement)]
pub struct RailSection;

impl RenderOnce for RailSection {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(state) = state(cx) else {
            return super::section(panel::TITLE, panel::SUBTITLE, cx).into_any_element();
        };
        window
            .use_keyed_state(PANEL_KEY, cx, |window, cx| {
                RailPanel::new(state, window, cx)
            })
            .into_any_element()
    }
}
