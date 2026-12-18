//! The first-run guide, on its own page of the main window until it is
//! finished (ux-onboarding 4). Its progress is the `onboarding_v3` setting.
//!
//! - [`seam`]: what the guide asks of the rest of Turnout
//!   ([`GetStartedBackend`]), and a fake for tests and the example.
//! - [`model`]: the steps, where the guide opens, and the live check under
//!   step 3. Plain Rust.
//! - [`copy`]: every word it shows.
//! - [`GetStarted`]: the element the Get started page shows, [`has_tab`] and
//!   [`progress_label`] for its tab, and [`cards`]: the existing-user banner
//!   and "Finish setting up", which `ui::notices` shows on the Rail overlay
//!   page.
//!
//! The guide drives the rail overlay through its shared state
//! (`ui::rail::state`): presets, the two game-only settings, copying a link
//! and what NIMBY Rails fetched through it.
//!
//! [`init`] installs the state once at startup and handles [`ShowGetStarted`]
//! and `ui::help::ShowAddInNimby` (step 3) by opening the guide and the main
//! window.

pub mod copy;
pub mod model;
pub mod seam;
mod state;
#[cfg(all(test, feature = "test-support"))]
mod tests;
mod view;

use std::rc::Rc;

use gpui_kit::{AnyElement, App, AppContext, Entity, Global, IntoElement, RenderOnce, Window};

pub use model::GetStartedStep;
pub use seam::{GetStartedBackend, Progress};
pub use state::GetStartedState;
pub use view::{
    ACKNOWLEDGE_ID, ADD_LINE_ID, BANNER_DISMISS_ID, BANNER_ID, BODY_ID, CARD_DISMISS_ID, CHECK_ID,
    CHECK_ITEM_ID, CHECK_REPORT_ID, CONTINUE_ID, COPIED_ID, COPY_ID, CRASH_REPORTS_ID, DISCORD_ID,
    FINISH_CARD_ID, FINISH_ID, GUIDE_ID, GetStartedView, ISSUES_ID, LAUNCH_ID, LINK_ID, NAME_ID,
    NEXT_ID, NO_TRAY_ID, PRESET_ID, SKIP_ID, START_ID, STEP_ID, TAKE_TOUR_ID, TRAY_ID,
    UNAVAILABLE_ID, WELCOME_ID, title,
};

use crate::ui::help::ShowAddInNimby;

/// The key the page keeps the guide's view under in each window.
const VIEW_KEY: &str = "get-started-view";

gpui_kit::actions!(
    turnout_get_started,
    [
        /// Open Get started where it was left, or from the start once finished.
        ShowGetStarted,
    ]
);

/// The app-wide guide state, and how to bring the main window forward.
struct Guide {
    state: Entity<GetStartedState>,
    show_main_window: fn(&mut App),
}

impl Global for Guide {}

/// Installs Get started over `backend`. Call once at startup, after
/// `ui::rail::init`. `show_main_window` opens or focuses the main window, for
/// the actions that open the guide from elsewhere.
pub fn init(backend: Rc<dyn GetStartedBackend>, show_main_window: fn(&mut App), cx: &mut App) {
    let state = cx.new(|cx| GetStartedState::new(backend, cx));
    cx.set_global(Guide {
        state,
        show_main_window,
    });
    cx.on_action(|_: &ShowGetStarted, cx| open(cx, GetStartedState::resume));
    cx.on_action(|_: &ShowAddInNimby, cx| {
        open(cx, |state, cx| state.show(GetStartedStep::AddInNimby, cx));
    });
}

fn open(
    cx: &mut App,
    change: impl FnOnce(&mut GetStartedState, &mut gpui_kit::Context<GetStartedState>),
) {
    let Some(guide) = cx.try_global::<Guide>() else {
        return;
    };
    let (state, show) = (guide.state.clone(), guide.show_main_window);
    state.update(cx, change);
    super::workspace::select(super::workspace::Page::GetStarted, cx);
    show(cx);
}

/// The app-wide Get started state, once [`init`] ran.
#[must_use]
pub fn state(cx: &App) -> Option<Entity<GetStartedState>> {
    cx.try_global::<Guide>().map(|guide| guide.state.clone())
}

/// Whether the guide is open on its page.
pub fn is_active(cx: &App) -> bool {
    state(cx).is_some_and(|state| state.read(cx).is_open())
}

/// Whether the main window has a Get started tab: while the guide is open,
/// and until it is finished.
pub fn has_tab(cx: &App) -> bool {
    state(cx).is_some_and(|state| {
        let state = state.read(cx);
        state.is_open() || !state.finished()
    })
}

/// How far the guide got, such as "3/5", for its tab. `None` on the welcome
/// and once finished.
pub fn progress_label(cx: &App) -> Option<String> {
    let state = state(cx)?;
    let state = state.read(cx);
    let step = state.step();
    (!state.finished() && step != GetStartedStep::Welcome)
        .then(|| format!("{}/{}", step.index(), GetStartedStep::numbered().count()))
}

/// The guide, as the Get started page shows it. Each window keeps its own
/// [`GetStartedView`] over the shared [`GetStartedState`].
#[derive(IntoElement)]
pub struct GetStarted;

impl RenderOnce for GetStarted {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(state) = state(cx) else {
            return gpui_kit::Empty.into_any_element();
        };
        let rail = crate::ui::rail::state(cx);
        window
            .use_keyed_state(VIEW_KEY, cx, |window, cx| {
                GetStartedView::new(state, rail, window, cx)
            })
            .into_any_element()
    }
}

/// The existing-user banner or "Finish setting up", whichever shows, for the
/// top of the Rail overlay page.
#[must_use]
pub fn cards(cx: &App) -> Vec<AnyElement> {
    let Some(state) = state(cx) else {
        return Vec::new();
    };
    view::banner(&state, cx)
        .into_iter()
        .chain(view::finish_card(&state, cx))
        .collect()
}
