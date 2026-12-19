//! The main window's workspace: the panel beside the map shows one page at a
//! time, picked with the segmented control in the title bar (layout C of the
//! UI design pass).
//!
//! - [`Page::RailOverlay`]: presets, Customize (a sub-page with a back
//!   crumb), "Copy link for NIMBY Rails" and the copied links.
//! - [`Page::MapSources`]: the sources and their maps, with an inspector for
//!   the selected map pinned under the list.
//! - [`Page::GetStarted`]: the guide, with its progress in the tab. The tab
//!   shows until the guide is finished or dismissed, and again whenever Help >
//!   Get started opens it.
//!
//! Notices sit on the page they concern; the only app-wide one (a fixed port
//! another program holds) shows above every page.
//!
//! The workspace is app-wide state, so the menus and the page shortcuts work
//! whether or not the main window has focus, and a window that reopens shows
//! the page it closed on. [`init`] installs it; [`ShowRailOverlay`],
//! [`ShowMapSources`] and [`TogglePanel`] are handled here, and
//! `ui::get_started::ShowGetStarted` brings the Get started page forward by
//! opening the guide.

#[cfg(all(test, feature = "test-support"))]
mod tests;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable, h_flex, h_resizable, resizable_panel, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, Global, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement,
    Styled, Subscription, TestSupportExt, Window, div, px,
};

use super::{get_started, notices, rail, sources, style};
use crate::assets::Lucide;

/// The panel's width when the window opens, and how far it can be dragged.
pub const PANEL_WIDTH: f32 = 380.0;
pub const PANEL_MIN_WIDTH: f32 = 320.0;
pub const PANEL_MAX_WIDTH: f32 = 560.0;
const COMPACT_WIDTH: f32 = 960.0;
const MAX_PANEL_SHARE: f32 = 0.45;
const PAGE_PADDING: f32 = style::SPACE_XL;
const PAGE_GAP: f32 = style::SPACE_2XL;
const CRUMB_GAP: f32 = style::SPACE_MD;
const BADGE_PADDING_X: f32 = style::SPACE_SM;
const TAB_ICON_SIZE: f32 = style::ICON_SMALL;
const TAB_ICON_PADDING: f32 = style::SPACE_MD;
const BADGE_FILL: f32 = 0.22;
const CUSTOMIZE_LABEL: &str = "Customize";
const HIDE_PANEL: &str = "Hide the panel";
const SHOW_PANEL: &str = "Show the panel";

/// Element ids, used by the tests and the driver.
pub const TABS_ID: &str = "workspace-tabs";
pub const BODY_ID: &str = "workspace";
pub const PANEL_ID: &str = "workspace-panel";
pub const PAGE_ID: &str = "workspace-page";
pub const BACK_ID: &str = "workspace-back";
pub const TOGGLE_PANEL_ID: &str = "workspace-toggle-panel";
pub const BADGE_ID: &str = "workspace-badge";

gpui_kit::actions!(
    turnout_workspace,
    [
        /// Show the Rail overlay page.
        ShowRailOverlay,
        /// Show the Map sources page.
        ShowMapSources,
        /// Hide or show the panel beside the map.
        TogglePanel,
    ]
);

/// One page of the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    RailOverlay,
    MapSources,
    GetStarted,
}

impl Page {
    /// Every page, in tab order.
    pub const ALL: [Self; 3] = [Self::RailOverlay, Self::MapSources, Self::GetStarted];

    /// The page's name on its tab.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::RailOverlay => "Rail overlay",
            Self::MapSources => "Map sources",
            Self::GetStarted => "Get started",
        }
    }

    fn shortcut(self) -> String {
        let modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl+"
        };
        let number = match self {
            Self::RailOverlay => 1,
            Self::MapSources => 2,
            Self::GetStarted => 3,
        };
        format!("{modifier}{number}")
    }

    #[must_use]
    pub fn icon(self) -> Lucide {
        match self {
            Self::RailOverlay => Lucide::TrainTrack,
            Self::MapSources => Lucide::Layers,
            Self::GetStarted => Lucide::Flag,
        }
    }
}

/// The pages with a tab. Get started has one only while `guide_tab`.
#[must_use]
pub fn tab_pages(guide_tab: bool) -> Vec<Page> {
    Page::ALL
        .into_iter()
        .filter(|page| guide_tab || *page != Page::GetStarted)
        .collect()
}

/// The page to show once the guide opens or closes: an opening guide comes
/// forward, and a closing one hands its page back to the rail overlay.
#[must_use]
pub fn after_guide(page: Page, was_open: bool, open: bool) -> Page {
    match (was_open, open) {
        (false, true) => Page::GetStarted,
        (true, false) if page == Page::GetStarted => Page::RailOverlay,
        _ => page,
    }
}

/// The app-wide workspace state the main window renders.
pub struct Workspace {
    page: Page,
    /// The Rail overlay page shows Customize instead of its overview.
    customizing: bool,
    panel_open: bool,
    /// Whether the guide was open when last seen, to notice it opening.
    guide_open: bool,
    _guide: Option<Subscription>,
}

impl Workspace {
    fn new(cx: &mut Context<Self>) -> Self {
        let guide = get_started::state(cx);
        let guide_open = guide.as_ref().is_some_and(|guide| guide.read(cx).is_open());
        let subscription = guide.map(|guide| {
            cx.observe(&guide, |this, guide, cx| {
                let open = guide.read(cx).is_open();
                this.follow_guide(open, cx);
            })
        });
        Self {
            page: if guide_open {
                Page::GetStarted
            } else {
                Page::RailOverlay
            },
            customizing: false,
            panel_open: true,
            guide_open,
            _guide: subscription,
        }
    }

    #[must_use]
    pub fn page(&self) -> Page {
        self.page
    }

    /// Whether the Rail overlay page shows Customize.
    #[must_use]
    pub fn customizing(&self) -> bool {
        self.customizing
    }

    #[must_use]
    pub fn panel_open(&self) -> bool {
        self.panel_open
    }

    /// Shows `page`, opening the panel if it was hidden. Get started opens the
    /// guide where it was left.
    pub fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.panel_open = true;
        cx.notify();
        if page == Page::GetStarted && !get_started::is_active(cx) {
            resume_guide(cx);
        }
    }

    /// Opens or leaves the Customize sub-page of the rail overlay.
    pub fn set_customizing(&mut self, customizing: bool, cx: &mut Context<Self>) {
        self.customizing = customizing;
        if customizing {
            self.page = Page::RailOverlay;
            self.panel_open = true;
        }
        cx.notify();
    }

    pub fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.panel_open = !self.panel_open;
        cx.notify();
    }

    fn follow_guide(&mut self, open: bool, cx: &mut Context<Self>) {
        let page = after_guide(self.page, self.guide_open, open);
        self.guide_open = open;
        if page != self.page {
            self.page = page;
            self.panel_open = true;
            cx.notify();
        }
    }
}

fn resume_guide(cx: &mut App) {
    if let Some(guide) = get_started::state(cx) {
        guide.update(cx, get_started::GetStartedState::resume);
    }
}

struct Workspaces(Entity<Workspace>);

impl Global for Workspaces {}

/// Installs the workspace and its actions. Call once at startup, after
/// `ui::get_started::init`; later calls do nothing. `show_main_window` opens
/// or focuses the main window, for the page actions from the menus.
pub fn init(show_main_window: fn(&mut App), cx: &mut App) {
    if cx.has_global::<Workspaces>() {
        return;
    }
    let workspace = cx.new(Workspace::new);
    cx.set_global(Workspaces(workspace));
    cx.on_action(move |_: &ShowRailOverlay, cx| {
        select(Page::RailOverlay, cx);
        show_main_window(cx);
    });
    cx.on_action(move |_: &ShowMapSources, cx| {
        select(Page::MapSources, cx);
        show_main_window(cx);
    });
    cx.on_action(|_: &TogglePanel, cx| {
        if let Some(workspace) = state(cx) {
            workspace.update(cx, Workspace::toggle_panel);
        }
    });
}

/// The app-wide workspace, once [`init`] ran.
#[must_use]
pub fn state(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Workspaces>()
        .map(|workspaces| workspaces.0.clone())
}

/// Shows `page`.
pub fn select(page: Page, cx: &mut App) {
    if let Some(workspace) = state(cx) {
        workspace.update(cx, |workspace, cx| workspace.show(page, cx));
    }
}

/// Opens (or leaves) the Customize sub-page of the rail overlay.
pub fn customize(open: bool, cx: &mut App) {
    if let Some(workspace) = state(cx) {
        workspace.update(cx, |workspace, cx| workspace.set_customizing(open, cx));
    }
}

/// The page on show, or the rail overlay before [`init`].
#[must_use]
pub fn page(cx: &App) -> Page {
    state(cx).map_or_else(Page::default, |workspace| workspace.read(cx).page())
}

/// Whether the panel beside the map shows.
#[must_use]
pub fn panel_open(cx: &App) -> bool {
    state(cx).is_none_or(|workspace| workspace.read(cx).panel_open())
}

/// Shorten the title bar controls together so the window actions stay visible.
#[must_use]
pub fn compact(window: &Window) -> bool {
    window.viewport_size().width < px(COMPACT_WIDTH)
}

/// The segmented control that picks the page, for the title bar. The Map
/// sources tab counts the maps with problems, and Get started shows how far
/// the guide got.
#[derive(IntoElement)]
pub struct PageTabs;

impl RenderOnce for PageTabs {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pages = tab_pages(get_started::has_tab(cx));
        let current = page(cx);
        let selected = pages.iter().position(|page| *page == current).unwrap_or(0);
        let tabs = pages
            .iter()
            .map(|page| page_tab(*page, compact(window), cx))
            .collect::<Vec<_>>();
        let clicked = pages.clone();
        div()
            // A click on the title bar starts a window drag; the tabs keep theirs.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                TabBar::new(TABS_ID)
                    .segmented()
                    .small()
                    .selected_index(selected)
                    .children(tabs)
                    .on_click(move |index, _, cx| {
                        if let Some(page) = clicked.get(*index) {
                            select(*page, cx);
                        }
                    }),
            )
    }
}

fn page_tab(page: Page, compact: bool, cx: &App) -> Tab {
    let badge = match page {
        Page::RailOverlay => None,
        Page::MapSources => {
            let problems = sources::problem_count(cx);
            (problems > 0).then(|| {
                badge(
                    problems.to_string(),
                    cx.theme().warning_foreground,
                    cx.theme().warning,
                )
            })
        }
        Page::GetStarted => get_started::progress_label(cx).map(|label| {
            badge(
                label,
                cx.theme().muted_foreground,
                cx.theme().muted_foreground.opacity(BADGE_FILL),
            )
        }),
    };
    Tab::new()
        .prefix(
            div()
                .id(page.title())
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(format!(
                        "{} ({})",
                        page.title(),
                        page.shortcut()
                    ))
                    .build(window, cx)
                })
                .when(!compact, |icon| icon.pl(px(TAB_ICON_PADDING)))
                .child(Icon::new(page.icon()).size(px(TAB_ICON_SIZE))),
        )
        .aria_label(page.title())
        .when(!compact, |tab| tab.label(page.title()))
        .when_some(badge, Tab::suffix)
}

/// A small count or progress pill after a tab's name.
fn badge(text: String, colour: Hsla, fill: Hsla) -> AnyElement {
    div()
        .id(SharedString::from(format!("{BADGE_ID}-{text}")))
        .px(px(BADGE_PADDING_X))
        .rounded_full()
        .bg(fill)
        .text_color(colour)
        .text_size(px(style::TEXT_OVERLINE))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
        .test_support()
        .into_any_element()
}

/// The title-bar button that hides or shows the panel.
#[derive(IntoElement)]
pub struct PanelToggle;

impl RenderOnce for PanelToggle {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let open = panel_open(cx);
        Button::new(TOGGLE_PANEL_ID)
            .icon(if open {
                IconName::PanelLeftClose
            } else {
                IconName::PanelLeftOpen
            })
            .small()
            .ghost()
            .tooltip(if open { HIDE_PANEL } else { SHOW_PANEL })
            .on_click(|_, window, cx| window.dispatch_action(Box::new(TogglePanel), cx))
    }
}

/// Equal flexible wings centre the tabs while leaving room for the native
/// menu and window controls. The right wing gives up status text first.
#[must_use]
pub fn page_controls(leading: impl IntoElement, actions: impl IntoElement) -> impl IntoElement {
    h_flex()
        .flex_1()
        .min_w_0()
        .gap(px(style::SPACE_MD))
        .child(
            h_flex()
                .flex_1()
                .gap(px(style::SPACE_MD))
                .child(leading)
                .child(PanelToggle),
        )
        .child(div().flex_none().child(PageTabs))
        .child(h_flex().flex_1().min_w_0().justify_end().child(actions))
}

/// The window's body: the panel with the page on show, resizable and
/// hideable, beside `map`.
#[must_use]
pub fn body<M: IntoElement>(map: M, window: &Window, cx: &App) -> impl IntoElement + use<M> {
    let max = (window.viewport_size().width * MAX_PANEL_SHARE)
        .clamp(px(PANEL_MIN_WIDTH), px(PANEL_MAX_WIDTH));
    h_resizable(BODY_ID)
        .child(
            resizable_panel()
                .size(px(PANEL_WIDTH).min(max))
                .size_range(px(PANEL_MIN_WIDTH)..max)
                .visible(panel_open(cx))
                .child(PagePanel),
        )
        .child(resizable_panel().child(map))
}

/// The panel beside the map: the app-wide banner, then the page on show.
/// The Map sources page keeps its inspector pinned under the scrolling list.
#[derive(IntoElement)]
pub struct PagePanel;

impl RenderOnce for PagePanel {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let current = page(cx);
        let customizing = state(cx).is_some_and(|workspace| workspace.read(cx).customizing());
        let body = page_body(current, customizing);
        let footer = (current == Page::MapSources).then_some(sources::Inspector);
        v_flex()
            .id(PANEL_ID)
            .size_full()
            .bg(style::panel(cx))
            .text_color(theme.foreground)
            .child({
                let content = v_flex().flex_none().child(notices::AppBanner).child(
                    v_flex()
                        .id(PAGE_ID)
                        .test_support()
                        .aria_label(page_label(current, customizing))
                        .p(px(PAGE_PADDING))
                        .gap(px(PAGE_GAP))
                        .children(body),
                );
                let area = v_flex().flex_1().min_h_0().child(content);
                if current == Page::MapSources
                    && let Some(panel) = sources::panel(cx)
                {
                    let scroll = &panel.read(cx).scroll;
                    area.id("source-scroll")
                        .overflow_y_scroll()
                        .track_scroll(scroll)
                        .vertical_scrollbar(scroll)
                        .into_any_element()
                } else {
                    area.overflow_y_scrollbar().into_any_element()
                }
            })
            .children(footer)
    }
}

fn page_body(page: Page, customizing: bool) -> Vec<AnyElement> {
    match page {
        Page::RailOverlay if customizing => vec![
            v_flex()
                .gap(px(style::SPACE_XS))
                .child(back_crumb(Page::RailOverlay))
                .child(rail::CustomizePage)
                .into_any_element(),
        ],
        Page::RailOverlay => vec![
            notices::RailNotices.into_any_element(),
            rail::RailSection.into_any_element(),
        ],
        Page::MapSources => vec![
            notices::SourcesNotices.into_any_element(),
            sources::SourcesSection.into_any_element(),
        ],
        Page::GetStarted => vec![get_started::GetStarted.into_any_element()],
    }
}

/// What the page on show is called, for screen readers and the tests.
#[must_use]
pub fn page_label(page: Page, customizing: bool) -> &'static str {
    if page == Page::RailOverlay && customizing {
        CUSTOMIZE_LABEL
    } else {
        page.title()
    }
}

/// "‹ Rail overlay": back from a sub-page to `page`.
fn back_crumb(page: Page) -> impl IntoElement {
    h_flex().gap(px(CRUMB_GAP)).child(
        Button::new(BACK_ID)
            .ml(px(-style::SPACE_MD))
            .icon(IconName::ChevronLeft)
            .label(page.title())
            .small()
            .ghost()
            .on_click(|_, _, cx| customize(false, cx)),
    )
}

#[cfg(test)]
mod page_tests {
    use super::*;

    #[test]
    fn get_started_has_a_tab_only_until_it_is_finished() {
        assert_eq!(tab_pages(true), Page::ALL.to_vec());
        assert_eq!(tab_pages(false), vec![Page::RailOverlay, Page::MapSources]);
    }

    #[test]
    fn the_guide_comes_forward_when_it_opens_and_hands_back_when_it_closes() {
        assert_eq!(after_guide(Page::MapSources, false, true), Page::GetStarted);
        assert_eq!(
            after_guide(Page::GetStarted, true, false),
            Page::RailOverlay
        );
        assert_eq!(
            after_guide(Page::MapSources, true, false),
            Page::MapSources,
            "closing the guide from another page leaves that page"
        );
        assert_eq!(
            after_guide(Page::MapSources, true, true),
            Page::MapSources,
            "a guide that stays open doesn't take the page back"
        );
    }
}
