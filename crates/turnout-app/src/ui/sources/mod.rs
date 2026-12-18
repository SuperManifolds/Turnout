//! The Map sources page: one card per NIMBY Rails map source, with its link,
//! layers, visibility, opacity, order and NIMBY Rails status, and the
//! [`Inspector`] for the selected map under the list.
//!
//! The panel reaches the backend only through
//! [`SourcesBackend`](backend::SourcesBackend), which the app implements on
//! the backend facade and hands over with [`install`]. Before that, the section
//! shows its header. In `driver` builds, [`init_demo`] fills the panel with
//! sample sources when `TURNOUT_DEMO_SOURCES` is set. The panel reports what
//! it needs from the rest of the app (zoom the map, open Settings, report a
//! problem) as [`SourcesEvent`](panel::SourcesEvent)s.

mod add_dialog;
pub mod backend;
mod copy;
#[cfg(any(feature = "driver", feature = "test-support"))]
pub mod fake;
mod model;
pub mod panel;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Entity, Global, IntoElement, RenderOnce, Window};

use backend::SourcesBackend;
use panel::SourcesPanel;

pub use panel::Inspector;

const TITLE: &str = "Your map sources";
const SUBTITLE: &str = "Each one shows up as one map source in NIMBY Rails. \
                        The maps inside it are stacked into one picture.";
/// A non-empty value fills the panel with sample sources, for screenshots of
/// every state.
#[cfg(feature = "driver")]
const DEMO_VARIABLE: &str = "TURNOUT_DEMO_SOURCES";

/// The panel, shared by every main window that opens.
struct Sources(Entity<SourcesPanel>);

impl Global for Sources {}

/// Replaces the panel with one over sample data when `TURNOUT_DEMO_SOURCES`
/// is set.
#[cfg(feature = "driver")]
pub fn init_demo(cx: &mut App) {
    let demo = std::env::var_os(DEMO_VARIABLE).is_some_and(|v| !v.is_empty());
    if demo {
        install(Rc::new(fake::demo()), cx);
    }
}

/// Creates the panel over `backend` and makes it the one the sidebar shows.
pub fn install(backend: Rc<dyn SourcesBackend>, cx: &mut App) {
    let panel = cx.new(|cx| SourcesPanel::new(backend, cx));
    cx.set_global(Sources(panel));
}

/// The installed panel, if any.
#[must_use]
pub fn panel(cx: &App) -> Option<Entity<SourcesPanel>> {
    cx.try_global::<Sources>().map(|sources| sources.0.clone())
}

/// Re-reads the sources from the backend, for changes it doesn't push (layer
/// health, NIMBY Rails activity). The panel redraws only when they changed.
pub fn refresh(cx: &mut App) {
    if let Some(panel) = panel(cx) {
        panel.update(cx, SourcesPanel::refresh);
    }
}

/// How many maps and saved entries need the user, for the page's tab.
#[must_use]
pub fn problem_count(cx: &App) -> usize {
    panel(cx).map_or(0, |panel| model::problem_count(&panel.read(cx).snapshot))
}

/// The Map sources page's list: the installed panel, or the section header
/// when none is.
#[derive(IntoElement)]
pub struct SourcesSection;

impl RenderOnce for SourcesSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(sources) = cx.try_global::<Sources>() {
            return sources.0.clone().into_any_element();
        }
        super::section(TITLE, SUBTITLE, cx).into_any_element()
    }
}
