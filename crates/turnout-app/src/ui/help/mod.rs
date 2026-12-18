//! Help (ux-onboarding 2.6, 2.7): getting Turnout into NIMBY Rails, starting
//! it with the game, the guides, Report a problem, the wiki and About. The
//! main window's title bar shows them as [`HelpMenu`]; the app's Help menu
//! offers the same actions, and About Turnout opens its own window.
//!
//! Actions this module dispatches:
//! - [`ShowAddInNimby`]: show Get started at the "Add it in NIMBY Rails" step,
//!   handled by `ui::get_started` once its `init` ran, as is
//!   `ui::get_started::ShowGetStarted`.
//! - [`ShowStartWithNimby`]: open Settings at "Start with NIMBY Rails", and
//!   [`ShowAbout`]: open the About window, for the app shell to handle.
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
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{Icon, IconName, Sizable, v_flex};
use gpui_kit::{
    Anchor, App, ClipboardItem, InteractiveElement, IntoElement, ParentElement, RenderOnce, Styled,
    TestSupportExt, Window, div, px,
};

use super::get_started::ShowGetStarted;
use super::guides::{self, Guide};
use super::style::{self, ButtonRole};
use crate::assets::Lucide;
use report::ReportSources;

/// Element id of the title bar's Help button.
pub const HELP_MENU_ID: &str = "open-help";

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The Turnout wiki: guides and troubleshooting.
pub const WIKI_URL: &str = "https://github.com/SuperManifolds/Turnout/wiki";
/// Turnout's source code and issue tracker.
pub const SOURCE_URL: &str = "https://github.com/SuperManifolds/Turnout";

const MENU_LABEL: &str = "Help";
const ABOUT_ICON: f32 = 64.0;
const ABOUT_TEXT: &str = "Turnout serves map overlays to NIMBY Rails: OpenRailwayMap's railway data drawn on your computer, and maps of your own.";
const ABOUT_CREDITS: &str =
    "Railway data from OpenRailwayMap. Map data © OpenStreetMap contributors.";
const ABOUT_LICENSE: &str = "Turnout is free software under the MIT licence.";
const SOURCE_LABEL: &str = "Source code";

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
        /// Open the About window.
        ShowAbout,
    ]
);

/// Handles [`ReportProblem`] anywhere in the app by opening the report form,
/// with attachments from `sources`.
pub fn init(sources: Rc<dyn ReportSources>, cx: &mut App) {
    cx.on_action(move |_: &ReportProblem, cx| report::open_window(Rc::clone(&sources), cx));
}

/// One entry of the Help menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpItem {
    GetStarted,
    AddInNimby,
    Guide(Guide),
    StartWithNimby,
    ReportProblem,
    Wiki,
    About,
}

impl HelpItem {
    /// Every entry, in menu order. `None` is a separator.
    pub const MENU: [Option<Self>; 11] = [
        Some(Self::GetStarted),
        Some(Self::AddInNimby),
        None,
        Some(Self::Guide(Guide::Levels)),
        Some(Self::Guide(Guide::Troubleshooting)),
        Some(Self::StartWithNimby),
        None,
        Some(Self::ReportProblem),
        Some(Self::Wiki),
        None,
        Some(Self::About),
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::GetStarted => "Get started",
            Self::AddInNimby => "How to add Turnout to NIMBY Rails",
            Self::Guide(guide) => guide.title(),
            Self::StartWithNimby => "Start Turnout with NIMBY Rails",
            Self::ReportProblem => "Report a problem…",
            Self::Wiki => "Turnout wiki",
            Self::About => "About Turnout",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::GetStarted => Icon::new(Lucide::Flag),
            Self::AddInNimby | Self::Guide(_) => Icon::new(IconName::BookOpen),
            Self::StartWithNimby => Icon::new(IconName::Play),
            Self::ReportProblem => Icon::new(IconName::TriangleAlert),
            Self::Wiki => Icon::new(IconName::ExternalLink),
            Self::About => Icon::new(IconName::Info),
        }
    }
}

/// Does what `item` names, from `window`: guides open over it, the rest are
/// actions for the app or a link.
pub fn run(item: HelpItem, window: &mut Window, cx: &mut App) {
    match item {
        HelpItem::GetStarted => window.dispatch_action(Box::new(ShowGetStarted), cx),
        HelpItem::AddInNimby => window.dispatch_action(Box::new(ShowAddInNimby), cx),
        HelpItem::Guide(guide) => guides::open(guide, window, cx),
        HelpItem::StartWithNimby => window.dispatch_action(Box::new(ShowStartWithNimby), cx),
        HelpItem::ReportProblem => window.dispatch_action(Box::new(ReportProblem), cx),
        HelpItem::Wiki => cx.open_url(WIKI_URL),
        HelpItem::About => window.dispatch_action(Box::new(ShowAbout), cx),
    }
}

/// The title bar's Help button and its menu.
#[derive(IntoElement)]
pub struct HelpMenu;

impl RenderOnce for HelpMenu {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        Button::new(HELP_MENU_ID)
            .icon(Lucide::CircleQuestionMark)
            .small()
            .ghost()
            .tooltip(MENU_LABEL)
            .dropdown_menu_with_anchor(Anchor::TopRight, |menu, _, _| {
                HelpItem::MENU.iter().fold(menu, |menu, item| match item {
                    Some(item) => {
                        let item = *item;
                        menu.item(
                            PopupMenuItem::new(item.label())
                                .icon(item.icon())
                                .on_click(move |_, window, cx| run(item, window, cx)),
                        )
                    }
                    None => menu.separator(),
                })
            })
    }
}

/// What Turnout is, its version, credits and licence.
#[derive(IntoElement)]
pub struct About;

impl RenderOnce for About {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        v_flex()
            .id("about-turnout")
            .test_support()
            .items_start()
            .max_w(px(ABOUT_MAX_WIDTH))
            .pt(px(style::SPACE_XL))
            .gap(px(style::SPACE_MD))
            .child(
                gpui_kit::component::h_flex()
                    .gap(px(style::SPACE_LG))
                    .child(gpui::img(crate::assets::APP_ICON).size(px(ABOUT_ICON)))
                    .child(
                        v_flex().child(style::title("Turnout")).child(
                            gpui_kit::component::h_flex()
                                .gap(px(style::SPACE_MD))
                                .child(style::secondary(format!("Version {VERSION}"), cx))
                                .child(
                                    style::button(
                                        "about-copy-version",
                                        ButtonRole::Ghost,
                                        "Copy version",
                                        cx,
                                    )
                                    .on_click(|_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            VERSION.to_owned(),
                                        ));
                                    }),
                                ),
                        ),
                    ),
            )
            .child(div().text_size(px(style::TEXT_BODY)).child(ABOUT_TEXT))
            .child(style::secondary(ABOUT_CREDITS, cx))
            .child(style::secondary(ABOUT_LICENSE, cx))
            .child(
                style::button("about-source", ButtonRole::Secondary, SOURCE_LABEL, cx)
                    .icon(IconName::Github)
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
            div().size_full().child(HelpMenu)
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

    fn pick(window: WindowHandle<Root>, item: HelpItem, cx: &mut TestAppContext) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            run(item, window, cx);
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

    #[test]
    fn the_menu_lists_each_entry_once() {
        let items: Vec<HelpItem> = HelpItem::MENU.iter().flatten().copied().collect();
        for (index, item) in items.iter().enumerate() {
            assert!(!items[index + 1..].contains(item), "{item:?}");
        }
        assert_eq!(items.len(), 8);
    }

    #[gpui_kit::test]
    fn the_menu_button_shows(cx: &mut TestAppContext) {
        let window = open(cx);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find(HELP_MENU_ID).is_some());
        })
        .expect("the window is open");
    }

    #[gpui_kit::test]
    fn the_shell_handles_the_nimby_guide_launch_options_and_about(cx: &mut TestAppContext) {
        let window = open(cx);
        let guide = counter::<ShowAddInNimby>(cx);
        let launch = counter::<ShowStartWithNimby>(cx);
        let get_started = counter::<ShowGetStarted>(cx);
        let about = counter::<ShowAbout>(cx);
        for item in [
            HelpItem::AddInNimby,
            HelpItem::StartWithNimby,
            HelpItem::GetStarted,
            HelpItem::About,
        ] {
            pick(window, item, cx);
        }
        assert_eq!(
            (guide.get(), launch.get(), get_started.get(), about.get()),
            (1, 1, 1, 1)
        );
    }

    #[gpui_kit::test]
    fn report_a_problem_opens_one_report_window(cx: &mut TestAppContext) {
        let window = open(cx);
        cx.update(|cx| init(Rc::new(FakeSources), cx));
        pick(window, HelpItem::ReportProblem, cx);
        assert_eq!(cx.windows().len(), 2);
        pick(window, HelpItem::ReportProblem, cx);
        assert_eq!(
            cx.windows().len(),
            2,
            "a second request focuses the open form"
        );
    }

    #[gpui_kit::test]
    fn the_wiki_opens_in_the_browser(cx: &mut TestAppContext) {
        let window = open(cx);
        pick(window, HelpItem::Wiki, cx);
        assert_eq!(cx.opened_url().as_deref(), Some(WIKI_URL));
    }
}
