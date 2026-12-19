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
//! Two prompts the shell asks for: [`install_close_notice`] on the main
//! window, which explains the tray the first time the window closes (F1), and
//! [`confirm_quit`] before quitting while NIMBY Rails is using Turnout (F1).
//!
//! Everything comes through [`NoticesBackend`]. The shell handles the actions
//! the notices dispatch: `ui::settings::RestartTurnout`, [`ChooseGraphicsCard`]
//! and [`OpenRailOverlayServer`].

pub mod seam;
#[cfg(all(test, feature = "test-support"))]
mod tests;

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, Global, InteractiveElement, IntoElement,
    ParentElement, PromptLevel, RenderOnce, Styled, Task, Window, px,
};

pub use seam::{FixedServer, NoticesBackend, OrmWarnings, PortProblem};

use crate::ui::alert::Alert;
use crate::ui::get_started::{self, model as guide_model};
use crate::ui::rail::{self, indexed_id, model::ORM_VIEW};
use crate::ui::settings::RestartTurnout;
use crate::ui::style::{self, ButtonRole};

/// How often the notices re-read the servers' state when no event asks.
const REFRESH_EVERY: Duration = Duration::from_secs(30);

/// Element ids, used by the tests and the driver.
pub const NOTICES_ID: &str = "notices";
pub const BANNER_ID: &str = "notices-banner";
pub const SOURCES_NOTICES_ID: &str = "notices-sources";
/// A port notice, indexed in the order the backend reports them.
pub const PORT_ID: &str = "notice-port";
pub const PORT_DETAILS_ID: &str = "notice-port-details";
pub const RESTART_ID: &str = "notice-restart";
pub const SLOW_ID: &str = "notice-slow";
pub const GRAPHICS_ID: &str = "notice-graphics-card";
pub const UPSTREAM_ID: &str = "notice-upstream";
pub const SERVER_SETTINGS_ID: &str = "notice-server-settings";
pub const RETRY_ID: &str = "notice-retry";
pub const OLD_LINK_ID: &str = "notice-old-link";

const PORT_RAIL_TITLE: &str = "Rail overlay links won't load";
const PORT_CARTOMETRO_TITLE: &str = "CartoMetro maps won't load";
const RESTART_LABEL: &str = "Restart Turnout";
const SLOW_TITLE: &str = "Drawing is slow on this graphics card";
const SLOW_BODY: &str = "Tiles take seconds each, which usually means a software renderer. If you have another graphics card, pick it in Settings.";
const GRAPHICS_LABEL: &str = "Choose another graphics card";
const UPSTREAM_TITLE: &str = "Railway tiles are unavailable";
const UPSTREAM_BODY: &str = "Turnout couldn't draw new tiles. Check your connection and the railway data server in Settings.";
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
        /// Closing the main window with background operation turned off.
        QuitOnClose,
        /// Open Settings at "Rail overlay server".
        OpenRailOverlayServer,
    ]
);

/// The servers' state the notices show, re-read from the backend.
pub struct NoticesState {
    backend: Rc<dyn NoticesBackend>,
    ports: Vec<PortProblem>,
    expanded_ports: HashSet<u16>,
    warnings: OrmWarnings,
    expanded: bool,
    camera_error: Option<String>,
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
            expanded_ports: HashSet::new(),
            warnings: backend.orm_warnings(),
            expanded: false,
            camera_error: backend.camera_error(),
            backend,
            _refresh: refresh,
        }
    }

    /// Re-reads the ports and the rail overlay's warnings, redrawing only when
    /// they changed: a redraw keeps the GPU driver's memory pool for a second.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let ports = self.backend.port_problems();
        let warnings = self.backend.orm_warnings();
        let camera_error = self.backend.camera_error();
        if ports == self.ports && warnings == self.warnings && camera_error == self.camera_error {
            return;
        }
        self.ports = ports;
        self.warnings = warnings;
        self.camera_error = camera_error;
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

/// State the main window observes to keep its status line in sync.
#[must_use]
pub fn state(cx: &App) -> Option<Entity<NoticesState>> {
    cx.try_global::<Notices>().map(|notices| notices.0.clone())
}

/// A renderer failure belongs beside Copy. The app banner covers port failures.
pub(super) fn rail_draw_error(rail: &rail::RailState, cx: &App) -> Option<String> {
    let reason = rail.unavailable()?;
    let in_banner = state(cx).is_some_and(|state| {
        state
            .read(cx)
            .ports
            .iter()
            .any(|problem| problem.server == FixedServer::RailOverlay)
    });
    (!in_banner).then(|| reason.to_owned())
}

/// Whether closing the main window leaves the tile servers running.
pub(super) fn keep_running(cx: &App) -> bool {
    state(cx).is_none_or(|state| state.read(cx).backend.keep_running())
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
                .map(|(index, problem)| port_notice(&state, index, problem, cx))
                .chain(state.read(cx).camera_error.as_ref().map(|error| {
                    Alert::error("camera-save-error", "Couldn't save the map position")
                        .body(error.clone())
                        .into_any_element()
                }))
                .collect()
        });
        column(BANNER_ID, notices)
            .px(px(style::SPACE_XL))
            .pt(px(style::SPACE_XL))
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
            let count =
                notices.len() + usize::from(warnings.slow) + usize::from(warnings.upstream_failing);
            if count > 1 {
                let expanded = state.read(cx).expanded;
                let toggle = state.clone();
                let button = style::button(
                    "notice-toggle",
                    ButtonRole::Ghost,
                    if expanded {
                        "Hide details"
                    } else {
                        "Show details"
                    },
                    cx,
                )
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |state, cx| {
                        state.expanded = !expanded;
                        cx.notify();
                    });
                });
                if !expanded {
                    let summary =
                        Alert::warning("notice-summary", format!("{count} things need attention"))
                            .action(button);
                    return column(NOTICES_ID, vec![summary.into_any_element()]);
                }
                notices.insert(0, button.into_any_element());
            }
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
        .gap(px(style::SPACE_MD))
        .when(notices.is_empty(), Styled::hidden)
        .children(notices)
}

fn port_notice(
    state: &Entity<NoticesState>,
    index: usize,
    problem: &PortProblem,
    cx: &App,
) -> AnyElement {
    let title = match problem.server {
        FixedServer::RailOverlay => PORT_RAIL_TITLE,
        FixedServer::CartoMetro => PORT_CARTOMETRO_TITLE,
    };
    let port = problem.port;
    let expanded = state.read(cx).expanded_ports.contains(&port);
    let mut body = format!("Close the program using port {port}, then restart Turnout.");
    if expanded {
        body.push('\n');
        body.push_str(&problem.reason);
    }
    let toggle = state.clone();
    let label = if expanded {
        "Hide details"
    } else {
        "Show details"
    };
    Alert::error(indexed_id(PORT_ID, index), title)
        .body(body)
        .action(
            style::button(
                indexed_id(RESTART_ID, index),
                ButtonRole::Secondary,
                RESTART_LABEL,
                cx,
            )
            .on_click(|_, window, cx| window.dispatch_action(Box::new(RestartTurnout), cx)),
        )
        .action(
            style::button(
                indexed_id(PORT_DETAILS_ID, index),
                ButtonRole::Ghost,
                label,
                cx,
            )
            .accessibility_label(format!("{label} for port {port}"))
            .aria_expanded(expanded)
            .on_click(move |_, _, cx| {
                toggle.update(cx, |state, cx| {
                    if !state.expanded_ports.insert(port) {
                        state.expanded_ports.remove(&port);
                    }
                    cx.notify();
                });
            }),
        )
        .into_any_element()
}

fn slow_notice(cx: &App) -> AnyElement {
    Alert::warning(SLOW_ID, SLOW_TITLE)
        .body(SLOW_BODY)
        .action(
            style::button(GRAPHICS_ID, ButtonRole::Secondary, GRAPHICS_LABEL, cx).on_click(
                |_, window, cx| {
                    window.dispatch_action(Box::new(ChooseGraphicsCard), cx);
                },
            ),
        )
        .into_any_element()
}

fn upstream_notice(state: &Entity<NoticesState>, cx: &App) -> AnyElement {
    let retry = state.clone();
    Alert::warning(UPSTREAM_ID, UPSTREAM_TITLE)
        .body(UPSTREAM_BODY)
        .action(
            style::button(
                SERVER_SETTINGS_ID,
                ButtonRole::Secondary,
                SERVER_SETTINGS_LABEL,
                cx,
            )
            .on_click(|_, window, cx| {
                window.dispatch_action(Box::new(OpenRailOverlayServer), cx);
            }),
        )
        .action(
            style::button(RETRY_ID, ButtonRole::Ghost, RETRY_LABEL, cx)
                .on_click(move |_, _, cx| retry.update(cx, NoticesState::refresh)),
        )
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
        Alert::info(OLD_LINK_ID, OLD_LINK_TITLE)
            .body(body)
            .into_any_element()
    })
}

/// Explains the tray the first time `window` closes: the window stays open
/// behind a native notice, and closes once it's read. Later closes go ahead.
/// The shell calls this when it opens the main window.
pub fn install_close_notice(window: &mut Window, cx: &App) {
    window.on_window_should_close(cx, first_close);
}

/// Whether the main window may close now. Either request a quit or keep
/// serving maps, explaining the tray once before the first close.
pub fn first_close(window: &mut Window, cx: &mut App) -> bool {
    let Some(state) = state(cx) else {
        return true;
    };
    let backend = Rc::clone(&state.read(cx).backend);
    if !backend.keep_running() {
        // Quit may need the main window to confirm, after this callback returns.
        cx.defer(|cx| cx.dispatch_action(&QuitOnClose));
        return false;
    }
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

/// Includes map-source requests even when the rail panel is closed.
pub fn active_game(cx: &App) -> bool {
    let last_tile = rail::state(cx).and_then(|rail| rail.read(cx).last_tile());
    guide_model::nimby_recently_active(last_tile, SystemTime::now())
}

/// Asks before quitting when NIMBY Rails loaded Turnout's tiles recently,
/// and resolves to whether to quit. Without recent tiles it quits at once.
/// The shell calls this from Quit in the tray and the app menu, in the main
/// window when one is open.
pub fn confirm_quit(window: &mut Window, cx: &mut App) -> Task<bool> {
    if !active_game(cx) {
        return Task::ready(true);
    }
    quit_prompt(window, cx)
}

#[cfg(target_os = "linux")]
fn quit_prompt(window: &mut Window, cx: &mut App) -> Task<bool> {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::button::ButtonVariant;

    // Only Quit sends a reply. Dismissing the dialog or closing its window
    // drops the sender and keeps the servers running.
    let (confirm, answer) = futures::channel::oneshot::channel();
    let confirm = Rc::new(std::cell::Cell::new(Some(confirm)));
    window.activate_window();
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let confirm = Rc::clone(&confirm);
        dialog
            .title(QUIT_TITLE)
            .description(QUIT_DETAIL)
            .show_cancel(true)
            .cancel_text(QUIT_ANSWERS[1])
            .ok_text(QUIT_ANSWERS[0])
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, _| {
                if let Some(confirm) = confirm.take() {
                    let _ = confirm.send(());
                }
                true
            })
    });
    cx.background_spawn(async move { answer.await.is_ok() })
}

#[cfg(not(target_os = "linux"))]
fn quit_prompt(window: &mut Window, cx: &mut App) -> Task<bool> {
    let answer = window.prompt(
        PromptLevel::Warning,
        QUIT_TITLE,
        Some(QUIT_DETAIL),
        &QUIT_ANSWERS,
        cx,
    );
    cx.background_spawn(async move { answer.await.is_ok_and(|index| index == 0) })
}
