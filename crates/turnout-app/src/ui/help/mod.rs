//! Help (ux-onboarding 2.6, 2.7): getting Turnout into NIMBY Rails, starting
//! it with the game, Report a problem, the wiki and About. The settings window
//! shows [`HelpPage`] as its Help page; the Help menu offers the same actions.
//!
//! Actions this module dispatches:
//! - [`ShowAddInNimby`]: show Get started at the "Add it in NIMBY Rails" step,
//!   handled by `ui::get_started` once its `init` ran, as is
//!   `ui::get_started::ShowGetStarted`.
//! - [`ShowStartWithNimby`]: open Settings at "Start with NIMBY Rails", for the
//!   app shell to handle.
//!
//! The guides (vertical levels, troubleshooting) open in a dialog over the
//! window they're asked from.
//!
//! [`ReportProblem`] is handled here once [`init`] has registered the report's
//! attachment sources: it opens the report window.

pub mod feedback;
pub mod report;

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{IconName, v_flex};
use gpui_kit::{
    App, ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce,
    Styled, Window, div, px,
};

use super::get_started::ShowGetStarted;
use super::guides::{self, Guide};
use super::settings::layout;
use report::ReportSources;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The Turnout wiki: guides and troubleshooting.
pub const WIKI_URL: &str = "https://github.com/SuperManifolds/Turnout/wiki";
/// Turnout's source code and issue tracker.
pub const SOURCE_URL: &str = "https://github.com/SuperManifolds/Turnout";

const GET_STARTED_TITLE: &str = "Get started";
const GET_STARTED_DESCRIPTION: &str =
    "The steps from a fresh Turnout to OpenRailwayMap in NIMBY Rails, in the main window.";
const GET_STARTED_LABEL: &str = "Open Get started";
const GUIDE_LABEL: &str = "Read the guide";
const ADD_TITLE: &str = "How to add Turnout to NIMBY Rails";
const ADD_DESCRIPTION: &str = "The steps inside NIMBY Rails that show Turnout's maps in the game.";
const ADD_LABEL: &str = "Show the steps";
const START_TITLE: &str = "Start Turnout with NIMBY Rails";
const START_DESCRIPTION: &str =
    "Steam can open Turnout every time you play, so the game always has its maps.";
const START_LABEL: &str = "Set it up";
const REPORT_TITLE: &str = "Report a problem";
const REPORT_DESCRIPTION: &str = "Tell the Turnout developer what went wrong. A picture of the map and Turnout's recent log are sent with your report.";
const REPORT_LABEL: &str = "Report a problem...";
const WIKI_TITLE: &str = "Turnout wiki";
const WIKI_DESCRIPTION: &str =
    "Guides, and answers to common problems such as a TransportError in NIMBY Rails.";
const WIKI_LABEL: &str = "Open the wiki";

const ABOUT_TITLE: &str = "About Turnout";
const ABOUT_TEXT: &str = "Turnout serves map overlays to NIMBY Rails: OpenRailwayMap's railway data drawn on your computer, and maps of your own.";
const ABOUT_CREDITS: &str =
    "Railway data from OpenRailwayMap. Map data © OpenStreetMap contributors.";
const ABOUT_LICENSE: &str = "Turnout is free software under the MIT licence.";
const SOURCE_LABEL: &str = "Source code";

const ABOUT_GAP: f32 = 6.0;
const ABOUT_PADDING_TOP: f32 = 16.0;
const ABOUT_MAX_WIDTH: f32 = 460.0;

gpui_kit::actions!(
    turnout_help,
    [
        /// Show Get started at the step that adds Turnout in NIMBY Rails.
        ShowAddInNimby,
        /// Open Settings at "Start with NIMBY Rails".
        ShowStartWithNimby,
        /// Open the "Report a problem" form.
        ReportProblem,
    ]
);

/// Handles [`ReportProblem`] anywhere in the app by opening the report form,
/// with attachments from `sources`.
pub fn init(sources: Rc<dyn ReportSources>, cx: &mut App) {
    cx.on_action(move |_: &ReportProblem, cx| report::open_window(Rc::clone(&sources), cx));
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The help page.
#[derive(IntoElement, Default)]
pub struct HelpPage {
    on_start_with_nimby: Option<ClickHandler>,
}

impl HelpPage {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `handler` for "Start Turnout with NIMBY Rails" instead of
    /// dispatching [`ShowStartWithNimby`], as the settings window does to
    /// switch pages in place.
    #[must_use]
    pub fn on_start_with_nimby(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_start_with_nimby = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for HelpPage {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let start_with_nimby = self.on_start_with_nimby;
        let get_started = action_button("help-get-started", IconName::Map, GET_STARTED_LABEL)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowGetStarted), cx));
        let levels = guide_button("help-levels", Guide::Levels);
        let troubleshooting = guide_button("help-troubleshooting", Guide::Troubleshooting);
        let add = action_button("help-add-in-nimby", IconName::BookOpen, ADD_LABEL)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowAddInNimby), cx));
        let start = action_button("help-start-with-nimby", IconName::Play, START_LABEL).on_click(
            move |event, window, cx| match &start_with_nimby {
                Some(handler) => handler(event, window, cx),
                None => window.dispatch_action(Box::new(ShowStartWithNimby), cx),
            },
        );
        let report = action_button("help-report-problem", IconName::TriangleAlert, REPORT_LABEL)
            .on_click(|_, window, cx| window.dispatch_action(Box::new(ReportProblem), cx));
        let wiki = action_button("help-wiki", IconName::ExternalLink, WIKI_LABEL)
            .on_click(|_, _, cx| cx.open_url(WIKI_URL));
        v_flex()
            .w_full()
            .child(layout::row(
                GET_STARTED_TITLE,
                GET_STARTED_DESCRIPTION,
                get_started,
                cx,
            ))
            .child(layout::row(ADD_TITLE, ADD_DESCRIPTION, add, cx))
            .child(guide_row(Guide::Levels, levels, cx))
            .child(guide_row(Guide::Troubleshooting, troubleshooting, cx))
            .child(layout::row(START_TITLE, START_DESCRIPTION, start, cx))
            .child(layout::row(REPORT_TITLE, REPORT_DESCRIPTION, report, cx))
            .child(layout::row(WIKI_TITLE, WIKI_DESCRIPTION, wiki, cx))
            .child(About)
    }
}

fn guide_button(id: &'static str, guide: Guide) -> Button {
    action_button(id, IconName::BookOpen, GUIDE_LABEL)
        .on_click(move |_, window, cx| guides::open(guide, window, cx))
}

fn guide_row(guide: Guide, button: Button, cx: &App) -> impl IntoElement {
    layout::row(guide.title(), guide.description(), button, cx)
}

fn action_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id).icon(icon).label(label).outline()
}

/// What Turnout is, its version, credits and licence.
#[derive(IntoElement)]
pub struct About;

impl RenderOnce for About {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        v_flex()
            .id("about-turnout")
            .items_start()
            .max_w(px(ABOUT_MAX_WIDTH))
            .pt(px(ABOUT_PADDING_TOP))
            .gap(px(ABOUT_GAP))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(ABOUT_TITLE),
            )
            .child(div().text_sm().child(format!("Version {VERSION}")))
            .child(div().text_sm().child(ABOUT_TEXT))
            .child(layout::muted(ABOUT_CREDITS, cx))
            .child(layout::muted(ABOUT_LICENSE, cx))
            .child(
                Button::new("about-source")
                    .icon(IconName::Github)
                    .label(SOURCE_LABEL)
                    .ghost()
                    .on_click(|_, _, cx| cx.open_url(SOURCE_URL)),
            )
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Context, IntoElement, Render, TestAppContext, Window, WindowHandle, div, px,
        size,
    };

    use super::report::fake::FakeSources;
    use super::*;

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(HelpPage::new())
        }
    }

    fn open(cx: &mut TestAppContext) -> WindowHandle<Root> {
        cx.update(gpui_kit::init);
        let window = cx.open_window(size(px(720.), px(720.)), |window, cx| {
            let page = cx.new(|_| Page);
            Root::new(page, window, cx)
        });
        cx.run_until_parked();
        window
    }

    fn click(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    fn counter<A: gpui_kit::Action>(cx: &mut TestAppContext) -> Rc<Cell<usize>> {
        let count = Rc::new(Cell::new(0));
        let seen = Rc::clone(&count);
        cx.update(|cx| {
            cx.on_action(move |_: &A, _| seen.set(seen.get() + 1));
        });
        count
    }

    #[gpui_kit::test]
    fn the_nimby_guide_and_launch_options_are_asked_of_the_shell(cx: &mut TestAppContext) {
        let window = open(cx);
        let guide = counter::<ShowAddInNimby>(cx);
        let launch = counter::<ShowStartWithNimby>(cx);
        click(window, "help-add-in-nimby", cx);
        click(window, "help-start-with-nimby", cx);
        assert_eq!((guide.get(), launch.get()), (1, 1));
    }

    #[gpui_kit::test]
    fn report_a_problem_opens_one_report_window(cx: &mut TestAppContext) {
        let window = open(cx);
        cx.update(|cx| init(Rc::new(FakeSources), cx));
        click(window, "help-report-problem", cx);
        assert_eq!(cx.windows().len(), 2);
        click(window, "help-report-problem", cx);
        assert_eq!(
            cx.windows().len(),
            2,
            "a second request focuses the open form"
        );
    }

    #[gpui_kit::test]
    fn the_wiki_opens_in_the_browser(cx: &mut TestAppContext) {
        let window = open(cx);
        click(window, "help-wiki", cx);
        assert_eq!(cx.opened_url().as_deref(), Some(WIKI_URL));
    }
}
