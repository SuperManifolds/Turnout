//! Help's guides to NIMBY Rails (ux-onboarding 7): "Vertical levels in NIMBY
//! Rails" (F10) and "Troubleshooting" (F1, F17). Each opens in a dialog over
//! the window it's asked from. Adding Turnout's link in NIMBY Rails is Get
//! started's step 3, which Help opens directly.

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div, px,
};

use crate::ui::help::{ReportProblem, ShowStartWithNimby};
use crate::ui::rail::indexed_id;

const WORKSHOP_URL: &str = "https://steamcommunity.com/sharedfiles/filedetails/?id=3763998309";
const DIALOG_WIDTH: f32 = 560.0;
/// The guide's text scrolls past this height, so the dialog fits small windows.
const CONTENT_MAX_HEIGHT: f32 = 440.0;
const GAP: f32 = 12.0;
const LINE_GAP: f32 = 4.0;

/// Element ids, used by the tests and the driver.
pub const GUIDE_ID: &str = "guide";
/// The guide's text, which scrolls.
pub const TEXT_ID: &str = "guide-text";
/// A guide's sections, indexed in order.
pub const SECTION_ID: &str = "guide-section";
pub const START_WITH_NIMBY_ID: &str = "guide-start-with-nimby";
pub const REPORT_ID: &str = "guide-report";

/// One guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guide {
    Levels,
    Troubleshooting,
}

impl Guide {
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Levels => "Vertical levels in NIMBY Rails",
            Self::Troubleshooting => "Troubleshooting",
        }
    }

    /// One line for Help's list.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Levels => {
                "Show underground, ground and elevated tracks as separate levels you can switch on and off in the game. Turnout isn't needed for this."
            }
            Self::Troubleshooting => {
                "TransportError, a blank source, a tiny overlay, and NIMBY Rails on another computer."
            }
        }
    }

    fn sections(self) -> &'static [Section] {
        match self {
            Self::Levels => LEVELS,
            Self::Troubleshooting => TROUBLESHOOTING,
        }
    }
}

/// A heading and its lines.
struct Section {
    heading: &'static str,
    lines: &'static [&'static str],
}

/// From the Turnout wiki's "The ORM levels endpoint with a style mod".
const LEVELS: &[Section] = &[
    Section {
        heading: "What it is",
        lines: &[
            "Turnout's OpenRailwayMap server at orm.sorlie.io also sends the railway data itself, sorted into 11 levels from Underground 5 to Elevated 5. The ORM Vertical Layers mod from the Steam Workshop draws it, and you can tick each level on or off in the game.",
            "It shows tracks and platforms only, with no signals and no disused lines. Turnout doesn't need to be running for it.",
        ],
    },
    Section {
        heading: "Set it up",
        lines: &[
            "1. Subscribe to ORM Vertical Layers in the Steam Workshop.",
            "2. In NIMBY Rails, open Map options > Sources and click New source.",
            "3. Origin: HTTP. URL: https://orm.sorlie.io/levels.json. Data format: Mapbox Vector Tile. Click Create.",
            "4. Quit to the main menu and load your save again. The levels only show up after a reload.",
            "5. Select the new source, open the Style tab and tick ORM Vertical Layers.",
            "6. Click the arrow next to the source to see its levels, and tick the ones you want.",
        ],
    },
];

const TROUBLESHOOTING: &[Section] = &[
    Section {
        heading: "NIMBY Rails shows TransportError",
        lines: &[
            "Turnout wasn't running when the game asked for the map. Start Turnout, then load your save again. If the error stays, remove the source in Map options > Sources and add the link again.",
            "On Windows and Linux, Steam can start Turnout every time you play.",
        ],
    },
    Section {
        heading: "The source shows nothing",
        lines: &[
            "Check that Data format is Generic raster, then zoom in on a city with railways.",
            "If it still shows nothing, press F11 in NIMBY Rails, click clear map render and DB cache, and press F11 again.",
        ],
    },
    Section {
        heading: "The overlay is tiny or the wrong colours",
        lines: &[
            "Pick a bigger Size in NIMBY Rails and the Overlay colours that match your map under Rail overlay > Customize, then copy a new link. A copied link keeps its settings, so add the new one as another source.",
        ],
    },
    Section {
        heading: "NIMBY Rails runs on another computer or in a virtual machine",
        lines: &[
            "NIMBY Rails must run on the same computer as Turnout. Turnout only serves this computer (127.0.0.1), so a game on another PC or in a virtual machine sees nothing.",
        ],
    },
    Section {
        heading: "Something else",
        lines: &[
            "Tell Turnout's developer. The NIMBY Rails developer can't help with Turnout's maps.",
        ],
    },
];

/// Opens `guide` in a dialog over `window`.
pub fn open(guide: Guide, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(guide.title())
            .w(px(DIALOG_WIDTH))
            .child(GuideContent(guide))
    });
}

/// A guide's text, with its buttons.
#[derive(IntoElement)]
pub struct GuideContent(pub Guide);

impl RenderOnce for GuideContent {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let guide = self.0;
        let sections = guide
            .sections()
            .iter()
            .enumerate()
            .map(|(index, section)| render_section(index, section, cx));
        let buttons = match guide {
            Guide::Levels => h_flex()
                .gap(px(LINE_GAP))
                .child(
                    Button::new("levels-workshop")
                        .label("Open Steam Workshop")
                        .small()
                        .outline()
                        .on_click(|_, _, cx| cx.open_url(WORKSHOP_URL)),
                )
                .child(
                    Button::new("levels-copy")
                        .label("Copy levels link")
                        .small()
                        .outline()
                        .on_click(|_, _, cx| {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                turnout_core::orm_levels::LEVELS_TILEJSON_URL.to_owned(),
                            ));
                        }),
                ),
            Guide::Troubleshooting => h_flex()
                .gap(px(LINE_GAP))
                .child(
                    Button::new(START_WITH_NIMBY_ID)
                        .label("Start with NIMBY Rails")
                        .small()
                        .outline()
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ShowStartWithNimby), cx);
                        }),
                )
                .child(
                    Button::new(REPORT_ID)
                        .label("Report a problem")
                        .small()
                        .outline()
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ReportProblem), cx);
                        }),
                ),
        };
        let text = v_flex()
            .id(TEXT_ID)
            .max_h(px(CONTENT_MAX_HEIGHT))
            .overflow_y_scroll()
            .gap(px(GAP))
            .children(sections);
        v_flex()
            .id(GUIDE_ID)
            .gap(px(GAP))
            .child(text)
            .child(buttons)
            .test_support()
    }
}

fn render_section(index: usize, section: &Section, cx: &App) -> Div {
    let body = section.lines.join(" ");
    v_flex()
        .gap(px(LINE_GAP))
        .child(
            div()
                .id(indexed_id(SECTION_ID, index))
                .test_support()
                .aria_label(SharedString::from(format!("{}. {body}", section.heading)))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(section.heading),
        )
        .children(section.lines.iter().map(|line| {
            div()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(*line)
        }))
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Context, Render, TestAppContext, WindowHandle, size};

    use super::*;
    use crate::ui::get_started::ShowGetStarted;
    use crate::ui::help::{self, HelpItem};

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn pick(window: WindowHandle<Root>, item: HelpItem, cx: &mut TestAppContext) {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            help::run(item, window, cx);
        })
        .expect("the window is open");
        cx.run_until_parked();
    }

    fn open(cx: &mut TestAppContext) -> WindowHandle<Root> {
        cx.update(gpui_kit::init);
        let window = cx.open_window(size(px(720.), px(900.)), |window, cx| {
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

    fn section_labels(window: WindowHandle<Root>, cx: &mut TestAppContext) -> Vec<String> {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            (0..)
                .map_while(|index| window.try_find(indexed_id(SECTION_ID, index)))
                .filter_map(|found| found.label().map(str::to_owned))
                .collect()
        })
        .expect("the window is open")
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
    fn troubleshooting_covers_transport_errors_and_other_computers(cx: &mut TestAppContext) {
        let window = open(cx);
        pick(window, HelpItem::Guide(Guide::Troubleshooting), cx);
        let sections = section_labels(window, cx);
        assert_eq!(sections.len(), TROUBLESHOOTING.len());
        assert!(sections[0].starts_with("NIMBY Rails shows TransportError."));
        assert!(sections[3].contains("must run on the same computer as Turnout"));

        let launch = counter::<ShowStartWithNimby>(cx);
        click(window, START_WITH_NIMBY_ID, cx);
        assert_eq!(launch.get(), 1);
    }

    #[test]
    fn the_levels_instructions_match_the_copied_url() {
        assert!(
            LEVELS
                .iter()
                .flat_map(|section| section.lines)
                .any(|line| line.contains(turnout_core::orm_levels::LEVELS_TILEJSON_URL))
        );
    }

    #[gpui_kit::test]
    fn the_levels_guide_copies_the_link_and_opens_the_workshop(cx: &mut TestAppContext) {
        let window = open(cx);
        pick(window, HelpItem::Guide(Guide::Levels), cx);
        click(window, "levels-copy", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("https://orm.sorlie.io/levels.json")
        );
        click(window, "levels-workshop", cx);
        assert_eq!(cx.opened_url().as_deref(), Some(WORKSHOP_URL));
    }

    #[gpui_kit::test]
    fn the_levels_guide_names_the_mod_and_the_data_format(cx: &mut TestAppContext) {
        let window = open(cx);
        pick(window, HelpItem::Guide(Guide::Levels), cx);
        let text = section_labels(window, cx).join(" ");
        assert!(text.contains("ORM Vertical Layers"));
        assert!(text.contains("https://orm.sorlie.io/levels.json"));
        assert!(text.contains("Data format: Mapbox Vector Tile"));
    }

    #[gpui_kit::test]
    fn help_reopens_get_started(cx: &mut TestAppContext) {
        let window = open(cx);
        let reopened = counter::<ShowGetStarted>(cx);
        pick(window, HelpItem::GetStarted, cx);
        assert_eq!(reopened.get(), 1);
    }
}
