//! Notices about things that keep NIMBY Rails from getting Turnout's maps
//! (ux-onboarding 5.2, 5.3 and 9), each on the main window's page it concerns:
//! - [`AppBanner`], above every page: a fixed port another program holds
//!   (F2), for the rail overlay and `CartoMetro` (map sources show their own
//!   in their card);
//! - [`RailNotices`], on the Rail overlay page: slow drawing (F5), an
//!   unreachable railway data server (F7), and Get started's banner and
//!   "Finish setting up" card;
//! - [`SourcesNotices`], on the Map sources page: an old link to the first map
//!   source that now reaches the rail overlay (F3).
//!
//! Two native prompts the shell asks for: [`install_close_notice`] on the main
//! window, which explains the tray the first time the window closes (F1), and
//! [`confirm_quit`] before quitting while NIMBY Rails is using Turnout (F1).
//!
//! Everything comes through [`NoticesBackend`]. The shell handles the actions
//! the notices dispatch: `ui::settings::RestartTurnout`, [`ChooseGraphicsCard`]
//! and [`OpenRailOverlayServer`].

pub mod seam;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, Global, Hsla, InteractiveElement,
    IntoElement, ParentElement, PromptLevel, RenderOnce, SharedString, StatefulInteractiveElement,
    Styled, Task, TestSupportExt, Window, div, px,
};

pub use seam::{FixedServer, NoticesBackend, OrmWarnings, PortProblem};

use crate::ui::get_started::{self, model as guide_model};
use crate::ui::rail::{self, indexed_id, model::ORM_VIEW};
use crate::ui::settings::RestartTurnout;

/// How often the notices re-read the servers' state when no event asks.
const REFRESH_EVERY: Duration = Duration::from_secs(30);
const GAP: f32 = 8.0;
const PADDING: f32 = 10.0;
const BANNER_PADDING: f32 = 12.0;

/// Element ids, used by the tests and the driver.
pub const NOTICES_ID: &str = "notices";
pub const BANNER_ID: &str = "notices-banner";
pub const SOURCES_NOTICES_ID: &str = "notices-sources";
/// A port notice, indexed in the order the backend reports them.
pub const PORT_ID: &str = "notice-port";
pub const RESTART_ID: &str = "notice-restart";
pub const SLOW_ID: &str = "notice-slow";
pub const GRAPHICS_ID: &str = "notice-graphics-card";
pub const UPSTREAM_ID: &str = "notice-upstream";
pub const SERVER_SETTINGS_ID: &str = "notice-server-settings";
pub const RETRY_ID: &str = "notice-retry";
pub const OLD_LINK_ID: &str = "notice-old-link";

const PORT_TITLE: &str = "Turnout couldn't use its usual port";
const PORT_RAIL_BODY: &str = "Another program is using it. Links already in NIMBY Rails won't load until you close that program and restart Turnout.";
const PORT_CARTOMETRO_BODY: &str = "Another program is using it, so CartoMetro maps won't load until you close that program and restart Turnout.";
const RESTART_LABEL: &str = "Restart Turnout";
const SLOW_TITLE: &str = "Drawing is slow on this graphics card";
const SLOW_BODY: &str = "Tiles take seconds each, which usually means a software renderer. If you have another graphics card, pick it in Settings.";
const GRAPHICS_LABEL: &str = "Choose another graphics card";
const UPSTREAM_TITLE: &str = "Can't reach the railway data server";
const UPSTREAM_BODY: &str = "Turnout gets railway data from orm.sorlie.io (or the server in Settings). New areas won't draw until it's reachable.";
const SERVER_SETTINGS_LABEL: &str = "Open Settings";
const RETRY_LABEL: &str = "Retry";
const OLD_LINK_TITLE: &str = "An old link shows the rail overlay";

const CLOSE_TITLE: &str = "Turnout is still running";
const CLOSE_TRAY: &str =
    "Turnout is still running in the tray, so NIMBY Rails keeps its maps. Quit from the tray icon.";
const CLOSE_MENU_BAR: &str = "Turnout is still running in the menu bar, so NIMBY Rails keeps its maps. Quit from the menu bar icon.";
const CLOSE_LAUNCH_HINT: &str =
    "Want Turnout to start with the game? See Start with NIMBY Rails in Settings.";
const CLOSE_OK: &str = "OK";
const QUIT_TITLE: &str = "Quit Turnout?";
const QUIT_DETAIL: &str = "NIMBY Rails can't load Turnout's maps until you open it again.";
/// The quit prompt's answers. The first quits.
pub const QUIT_ANSWERS: [&str; 2] = ["Quit", "Keep running"];

gpui_kit::actions!(
    turnout_notices,
    [
        /// Open Settings at "Graphics card".
        ChooseGraphicsCard,
        /// Open Settings at "Rail overlay server".
        OpenRailOverlayServer,
    ]
);

/// The servers' state the notices show, re-read from the backend.
pub struct NoticesState {
    backend: Rc<dyn NoticesBackend>,
    ports: Vec<PortProblem>,
    warnings: OrmWarnings,
    _refresh: Task<()>,
}

impl NoticesState {
    pub fn new(backend: Rc<dyn NoticesBackend>, cx: &mut Context<Self>) -> Self {
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                if this.update(cx, NoticesState::refresh).is_err() {
                    break;
                }
            }
        });
        Self {
            ports: backend.port_problems(),
            warnings: backend.orm_warnings(),
            backend,
            _refresh: refresh,
        }
    }

    /// Re-reads the ports and the rail overlay's warnings, redrawing only when
    /// they changed: a redraw keeps the GPU driver's memory pool for a second.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let ports = self.backend.port_problems();
        let warnings = self.backend.orm_warnings();
        if ports == self.ports && warnings == self.warnings {
            return;
        }
        self.ports = ports;
        self.warnings = warnings;
        cx.notify();
    }
}

struct Notices(Entity<NoticesState>);

impl Global for Notices {}

/// Installs the notices over `backend`. Call once at startup.
pub fn init(backend: Rc<dyn NoticesBackend>, cx: &mut App) {
    let state = cx.new(|cx| NoticesState::new(backend, cx));
    cx.set_global(Notices(state));
}

fn state(cx: &App) -> Option<Entity<NoticesState>> {
    cx.try_global::<Notices>().map(|notices| notices.0.clone())
}

/// Re-reads the servers' state, for a backend event about a port or the rail
/// overlay's health.
pub fn refresh(cx: &mut App) {
    if let Some(state) = state(cx) {
        state.update(cx, NoticesState::refresh);
    }
}

/// The app-wide notices, one banner above every page of the main window's
/// panel: a fixed port another program holds. Empty when nothing is wrong.
#[derive(IntoElement)]
pub struct AppBanner;

impl RenderOnce for AppBanner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let notices = state(cx).map_or_else(Vec::new, |state| {
            state
                .read(cx)
                .ports
                .iter()
                .enumerate()
                .map(|(index, problem)| port_notice(index, problem, cx))
                .collect()
        });
        column(BANNER_ID, notices).p(px(BANNER_PADDING))
    }
}

/// The notices on the Rail overlay page: Get started's banner or "Finish
/// setting up", slow drawing and an unreachable railway data server.
#[derive(IntoElement)]
pub struct RailNotices;

impl RenderOnce for RailNotices {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let mut notices = get_started::cards(cx);
        if let Some(state) = state(cx) {
            let warnings = state.read(cx).warnings;
            if warnings.slow {
                notices.push(slow_notice(cx));
            }
            if warnings.upstream_failing {
                notices.push(upstream_notice(&state, cx));
            }
        }
        column(NOTICES_ID, notices)
    }
}

/// The notices on the Map sources page: an old link to the first map source
/// that now reaches the rail overlay.
#[derive(IntoElement)]
pub struct SourcesNotices;

impl RenderOnce for SourcesNotices {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let notices = state(cx)
            .and_then(|state| old_link_notice(&state.read(cx).backend, cx))
            .into_iter()
            .collect();
        column(SOURCES_NOTICES_ID, notices)
    }
}

/// A column of notices, hidden when empty so the page adds no gap for it.
fn column(id: &'static str, notices: Vec<AnyElement>) -> gpui_kit::Stateful<gpui_kit::Div> {
    v_flex()
        .id(id)
        .gap(px(GAP))
        .when(notices.is_empty(), Styled::hidden)
        .children(notices)
}

fn port_notice(index: usize, problem: &PortProblem, cx: &App) -> AnyElement {
    let body = match problem.server {
        FixedServer::RailOverlay => PORT_RAIL_BODY,
        FixedServer::CartoMetro => PORT_CARTOMETRO_BODY,
    };
    notice(
        indexed_id(PORT_ID, index),
        &format!("{PORT_TITLE} {}", problem.port),
        body,
        cx.theme().danger,
        cx,
    )
    .child(muted(&problem.reason, cx))
    .child(
        h_flex().child(
            Button::new(indexed_id(RESTART_ID, index))
                .label(RESTART_LABEL)
                .small()
                .outline()
                .on_click(|_, window, cx| window.dispatch_action(Box::new(RestartTurnout), cx)),
        ),
    )
    .test_support()
    .into_any_element()
}

fn slow_notice(cx: &App) -> AnyElement {
    notice(SLOW_ID, SLOW_TITLE, SLOW_BODY, cx.theme().warning, cx)
        .child(
            h_flex().child(
                Button::new(GRAPHICS_ID)
                    .label(GRAPHICS_LABEL)
                    .small()
                    .outline()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(ChooseGraphicsCard), cx);
                    }),
            ),
        )
        .test_support()
        .into_any_element()
}

fn upstream_notice(state: &Entity<NoticesState>, cx: &App) -> AnyElement {
    let retry = state.clone();
    notice(
        UPSTREAM_ID,
        UPSTREAM_TITLE,
        UPSTREAM_BODY,
        cx.theme().warning,
        cx,
    )
    .child(
        h_flex()
            .gap(px(GAP))
            .child(
                Button::new(SERVER_SETTINGS_ID)
                    .label(SERVER_SETTINGS_LABEL)
                    .small()
                    .outline()
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(OpenRailOverlayServer), cx);
                    }),
            )
            .child(
                Button::new(RETRY_ID)
                    .label(RETRY_LABEL)
                    .small()
                    .ghost()
                    .on_click(move |_, _, cx| retry.update(cx, NoticesState::refresh)),
            ),
    )
    .test_support()
    .into_any_element()
}

/// F3: NIMBY Rails reads `TileJSON` from the ORM port without options while
/// the first map source exists. Before map sources moved off that port, the
/// first one used it, so the source in the game may have been meant for it.
fn old_link_notice(backend: &Rc<dyn NoticesBackend>, cx: &App) -> Option<AnyElement> {
    let name = backend.first_source_name()?;
    let rail = rail::state(cx)?;
    let old_link_used = rail.read(cx).rows().iter().any(|row| {
        row.activity
            .as_ref()
            .is_some_and(|seen| seen.query.is_none() && seen.view == ORM_VIEW)
    });
    old_link_used.then(|| {
        let body = format!(
            "A NIMBY Rails source uses an old link that now shows the rail overlay. If it was meant for “{name}”, copy that source's link again."
        );
        notice(OLD_LINK_ID, OLD_LINK_TITLE, &body, cx.theme().info, cx)
            .test_support()
            .into_any_element()
    })
}

/// A bordered notice with its title and body. Its accessible label is both.
fn notice(
    id: impl Into<gpui_kit::ElementId>,
    title: &str,
    body: &str,
    colour: Hsla,
    cx: &App,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let theme = cx.theme();
    v_flex()
        .id(id)
        .p(px(PADDING))
        .gap(px(GAP))
        .rounded(theme.radius)
        .border_1()
        .border_color(colour)
        .child(
            div()
                .id("notice-text")
                .test_support()
                .aria_label(SharedString::from(format!("{title}. {body}")))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title.to_owned()),
                )
                .child(muted(body, cx)),
        )
}

fn muted(text: &str, cx: &App) -> gpui_kit::Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.to_owned())
}

/// Explains the tray the first time `window` closes: the window stays open
/// behind a native notice, and closes once it's read. Later closes go ahead.
/// The shell calls this when it opens the main window.
pub fn install_close_notice(window: &mut Window, cx: &App) {
    window.on_window_should_close(cx, first_close);
}

/// Whether `window` may close now. The first time, it shows the tray notice
/// instead and closes the window once the notice is read.
pub fn first_close(window: &mut Window, cx: &mut App) -> bool {
    let Some(state) = state(cx) else {
        return true;
    };
    let backend = Rc::clone(&state.read(cx).backend);
    if backend.tray_notice_shown() {
        return true;
    }
    if let Err(error) = backend.set_tray_notice_shown() {
        tracing::warn!("couldn't record the tray notice: {error}");
    }
    let message = if cfg!(target_os = "macos") {
        CLOSE_MENU_BAR.to_owned()
    } else {
        format!("{CLOSE_TRAY} {CLOSE_LAUNCH_HINT}")
    };
    let answer = window.prompt(
        PromptLevel::Info,
        CLOSE_TITLE,
        Some(&message),
        &[CLOSE_OK],
        cx,
    );
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let _ = answer.await;
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    })
    .detach();
    false
}

/// Asks before quitting when NIMBY Rails loaded Turnout's tiles recently,
/// and resolves to whether to quit. Without recent tiles it quits at once.
/// The shell calls this from Quit in the tray and the app menu, in the main
/// window when one is open.
pub fn confirm_quit(window: &mut Window, cx: &mut App) -> Task<bool> {
    let rows = rail::state(cx).map_or_else(Vec::new, |rail| rail.read(cx).rows());
    if !guide_model::nimby_recently_active(&rows, SystemTime::now()) {
        return Task::ready(true);
    }
    let answer = window.prompt(
        PromptLevel::Warning,
        QUIT_TITLE,
        Some(QUIT_DETAIL),
        &QUIT_ANSWERS,
        cx,
    );
    cx.background_spawn(async move { answer.await.is_ok_and(|index| index == 0) })
}
