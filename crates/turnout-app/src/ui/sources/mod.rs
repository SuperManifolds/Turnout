//! The map sources section of the sidebar: one card per NIMBY Rails map source,
//! with its link, layers, visibility, opacity, order and NIMBY Rails status.
//!
//! The panel reaches the backend only through
//! [`SourcesBackend`](backend::SourcesBackend), which the backend facade
//! implements. Until that wiring lands, the panel is built for its tests
//! (`test-support`) and for `driver` builds, where [`init`] installs it over
//! [`NoSources`](backend::NoSources), or over sample data when
//! `TURNOUT_DEMO_SOURCES` is set. Other builds show the section header. The
//! panel reports what it needs from the rest of the app (zoom the map, open
//! Settings, report a problem) as [`SourcesEvent`](panel::SourcesEvent)s.

#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod add_dialog;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod backend;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod copy;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod fake;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod model;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
mod panel;
#[cfg(all(test, feature = "test-support"))]
mod tests;

#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
use std::rc::Rc;

use gpui_kit::{App, IntoElement, RenderOnce, Window};
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
use gpui_kit::{AppContext as _, Entity, Global};

#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
use backend::SourcesBackend;
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
use panel::SourcesPanel;

const TITLE: &str = "Your map sources";
const SUBTITLE: &str = "Each one shows up as one map source in NIMBY Rails. \
                        The maps inside it are stacked into one picture.";
/// A non-empty value fills the panel with sample sources, for screenshots of
/// every state.
#[cfg(feature = "driver")]
const DEMO_VARIABLE: &str = "TURNOUT_DEMO_SOURCES";

/// The panel, shared by every main window that opens.
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
struct Sources(Entity<SourcesPanel>);

#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
impl Global for Sources {}

/// Installs the panel over the seam with no servers, or over sample data
/// when `TURNOUT_DEMO_SOURCES` is set.
#[cfg(feature = "driver")]
pub fn init(cx: &mut App) {
    let demo = std::env::var_os(DEMO_VARIABLE).is_some_and(|v| !v.is_empty());
    let backend: Rc<dyn SourcesBackend> = if demo {
        Rc::new(fake::demo())
    } else {
        Rc::new(backend::NoSources)
    };
    install(backend, cx);
}

/// Creates the panel over `backend` and makes it the one the sidebar shows.
#[cfg(any(feature = "driver", all(test, feature = "test-support")))]
fn install(backend: Rc<dyn SourcesBackend>, cx: &mut App) {
    let panel = cx.new(|cx| SourcesPanel::new(backend, cx));
    cx.set_global(Sources(panel));
}

/// The sidebar section under the rail overlay: the installed panel, or the
/// section header when none is.
#[derive(IntoElement)]
pub struct SourcesSection;

impl RenderOnce for SourcesSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        #[cfg(any(feature = "driver", all(test, feature = "test-support")))]
        if let Some(sources) = cx.try_global::<Sources>() {
            return sources.0.clone().into_any_element();
        }
        super::section(TITLE, SUBTITLE, cx).into_any_element()
    }
}
