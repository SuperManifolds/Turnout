//! The guide's view: a pinned header, then the welcome or the five steps, the
//! current one open and the ones passed folded to a tick and one line. Also
//! the two cards the sidebar shows when the guide is closed: the
//! existing-user banner and "Finish setting up".

use gpui_kit::component::button::{Button, ButtonVariants, Toggle, ToggleVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext, Context, Div, ElementId, Entity, FontWeight, HighlightStyle,
    InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Subscription, TestSupportExt, Window, div, px,
};
use serde_json::Value;

use super::copy;
use super::model::{self, GetStartedStep, LinkCheck};
use super::state::GetStartedState;
use crate::ui::alert::Alert;
use crate::ui::help::ReportProblem;
use crate::ui::rail::model::{
    COLOURS_ROW, NIMBY_SCALE_KEY, NIMBY_SCALE_MAX, NIMBY_SCALE_MIN, NIMBY_SCALE_STEP, PRESET_CARDS,
};
use crate::ui::rail::{RailState, indexed_id, model as rail_model};
use crate::ui::settings::launch::LaunchOptionsCard;
use crate::ui::settings::model::LaunchOs;
use crate::ui::style;

/// Element ids, used by the tests and the driver.
pub const GUIDE_ID: &str = "get-started";
pub const SKIP_ID: &str = "get-started-skip";
pub const WELCOME_ID: &str = "get-started-welcome";
pub const START_ID: &str = "get-started-start";
/// A step's header, indexed by step: `get-started-step-1` to `-5`.
pub const STEP_ID: &str = "get-started-step";
/// The open step's content, indexed by step.
pub const BODY_ID: &str = "get-started-body";
pub const NEXT_ID: &str = "get-started-next";
pub const PRESET_ID: &str = "get-started-preset";
pub const COLOURS_ID: &str = "get-started-colours";
pub const SIZE_ID: &str = "get-started-size";
pub const NAME_ID: &str = "get-started-link-name";
pub const COPY_ID: &str = "get-started-copy-link";
pub const LINK_ID: &str = "get-started-link";
pub const COPIED_ID: &str = "get-started-copied";
pub const UNAVAILABLE_ID: &str = "get-started-unavailable";
/// Step 3's lines: 0 is the introduction, 1 to 9 the numbered steps, 10 the
/// closing note.
pub const ADD_LINE_ID: &str = "get-started-add-line";
pub const CHECK_ID: &str = "get-started-check";
pub const CHECK_ITEM_ID: &str = "get-started-check-item";
pub const CHECK_REPORT_ID: &str = "get-started-check-report";
pub const KEEP_ID: &str = "get-started-keep";
pub const TRAY_ID: &str = "get-started-tray";
pub const NO_TRAY_ID: &str = "get-started-no-tray";
pub const LAUNCH_ID: &str = "get-started-launch";
pub const REPORT_ID: &str = "get-started-report";
pub const ISSUES_ID: &str = "get-started-issues";
pub const DISCORD_ID: &str = "get-started-discord";
pub const ACKNOWLEDGE_ID: &str = "get-started-acknowledge";
pub const CRASH_REPORTS_ID: &str = "get-started-crash-reports";
pub const FINISH_ID: &str = "get-started-finish";
pub const ERROR_ID: &str = "get-started-error";
pub const BANNER_ID: &str = "get-started-banner";
pub const TAKE_TOUR_ID: &str = "get-started-take-tour";
pub const BANNER_DISMISS_ID: &str = "get-started-banner-dismiss";
pub const FINISH_CARD_ID: &str = "get-started-finish-card";
pub const CONTINUE_ID: &str = "get-started-continue";
pub const CARD_DISMISS_ID: &str = "get-started-card-dismiss";

const GUIDE_GAP: f32 = style::SPACE_XL;
const STEP_GAP: f32 = style::SPACE_LG;
const ROW_GAP: f32 = style::SPACE_SM;
const BODY_INDENT: f32 = 28.0;
const MARKER_SIZE: f32 = 20.0;
const CARD_PADDING: f32 = style::SPACE_LG;
const SLIDER_INSET: f32 = style::SPACE_SM;
const NUMBER_WIDTH: f32 = 16.0;
const BULLET: &str = "•";
/// Step 3's numbered lines start after the introduction (line 0).
const FIRST_NUMBERED_LINE: usize = 1;

/// The guide in one window, over the app-wide [`GetStartedState`] and the
/// rail overlay's state.
pub struct GetStartedView {
    state: Entity<GetStartedState>,
    rail: Option<Entity<RailState>>,
    link_field: Entity<InputState>,
    scale: Entity<SliderState>,
    launch: Option<Entity<LaunchOptionsCard>>,
    _subscriptions: Vec<Subscription>,
}

impl GetStartedView {
    pub fn new(
        state: Entity<GetStartedState>,
        rail: Option<Entity<RailState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        state.update(cx, |state, cx| state.set_visible(true, cx));
        cx.on_release(|this, cx| {
            this.state
                .update(cx, |state, cx| state.set_visible(false, cx));
        })
        .detach();
        let link = rail.as_ref().and_then(|rail| rail.read(cx).next_link());
        let link_field = cx.new(|cx| {
            InputState::new(window, cx).default_value(link.map_or_else(String::new, |(_, url)| url))
        });
        let scale_value = rail.as_ref().map_or(NIMBY_SCALE_MIN, |rail| {
            rail_model::nimby_scale(rail.read(cx).options())
        });
        let scale = cx.new(|_| {
            SliderState::new()
                .min(NIMBY_SCALE_MIN)
                .max(NIMBY_SCALE_MAX)
                .step(NIMBY_SCALE_STEP)
                .default_value(scale_value)
        });
        let mut subscriptions = vec![
            cx.observe(&state, |_, _, cx| cx.notify()),
            cx.subscribe_in(&scale, window, Self::on_scale_changed),
        ];
        if let Some(rail) = &rail {
            subscriptions.push(cx.observe_in(rail, window, |this, rail, window, cx| {
                this.follow_rail(&rail, window, cx);
            }));
        }
        Self {
            state,
            rail,
            link_field,
            scale,
            launch: None,
            _subscriptions: subscriptions,
        }
    }

    /// Keeps the link field on the link a copy gives now.
    fn follow_rail(
        &mut self,
        rail: &Entity<RailState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = rail.read(cx).next_link().unwrap_or_default().1;
        if self.link_field.read(cx).value() != url.as_str() {
            self.link_field
                .update(cx, |field, cx| field.set_value(url, window, cx));
        }
        cx.notify();
    }

    fn on_scale_changed(
        &mut self,
        _: &Entity<SliderState>,
        event: &SliderEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SliderEvent::Change(_) => cx.notify(),
            SliderEvent::Release(value) => {
                let percent = value.end().round() as i64;
                if let Some(rail) = &self.rail {
                    rail.update(cx, |rail, cx| {
                        rail.set(NIMBY_SCALE_KEY, Value::from(percent), cx);
                    });
                }
            }
        }
    }

    fn header(&self) -> Div {
        let state = self.state.clone();
        h_flex()
            .justify_between()
            .gap(px(ROW_GAP))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(copy::HEADER_TITLE),
            )
            .child(
                Button::new(SKIP_ID)
                    .label(copy::SKIP_LABEL)
                    .small()
                    .ghost()
                    .on_click(move |_, _, cx| state.update(cx, GetStartedState::skip)),
            )
    }

    fn welcome(&self) -> impl IntoElement {
        let state = self.state.clone();
        v_flex()
            .id(WELCOME_ID)
            .gap(px(STEP_GAP))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(copy::WELCOME_TITLE),
            )
            .child(paragraph(format!("{WELCOME_ID}-text"), copy::WELCOME_BODY))
            .child(
                h_flex().child(
                    Button::new(START_ID)
                        .primary()
                        .label(copy::START_LABEL)
                        .on_click(move |_, _, cx| state.update(cx, GetStartedState::start)),
                ),
            )
            .test_support()
    }

    fn steps(&mut self, current: GetStartedStep, cx: &mut Context<Self>) -> Div {
        let rows: Vec<AnyElement> = GetStartedStep::numbered()
            .map(|step| self.step_row(step, current, cx))
            .collect();
        v_flex().gap(px(STEP_GAP)).children(rows)
    }

    fn step_row(
        &mut self,
        step: GetStartedStep,
        current: GetStartedStep,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = usize::from(step.index());
        let passed = step < current;
        let open = step == current;
        let theme = cx.theme();
        let marker = div()
            .size(px(MARKER_SIZE))
            .flex_shrink_0()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_xs();
        let marker = if passed {
            marker
                .bg(theme.success)
                .text_color(theme.success_foreground)
                .child(Icon::new(IconName::Check).xsmall())
        } else if open {
            marker
                .bg(theme.primary)
                .text_color(theme.primary_foreground)
                .child(index.to_string())
        } else {
            marker
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .child(index.to_string())
        };
        let summary = passed.then(|| self.summary(step, cx)).flatten();
        let state = self.state.clone();
        let header = h_flex()
            .id(indexed_id(STEP_ID, index))
            .test_support()
            .aria_label(title(step))
            .gap(px(ROW_GAP))
            .items_start()
            .child(marker)
            .child(
                v_flex()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .when(open, |title| title.font_weight(FontWeight::SEMIBOLD))
                            .child(title(step)),
                    )
                    .children(summary.map(|summary| muted(summary, cx))),
            )
            .when(passed, |header| {
                header
                    .cursor_pointer()
                    .on_click(move |_, _, cx| state.update(cx, |state, cx| state.revisit(step, cx)))
            });
        let body = open.then(|| {
            v_flex()
                .id(indexed_id(BODY_ID, index))
                .pl(px(BODY_INDENT))
                .gap(px(STEP_GAP))
                .child(self.body(step, cx))
                .test_support()
        });
        v_flex()
            .gap(px(ROW_GAP))
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// The one line a passed step folds to.
    fn summary(&self, step: GetStartedStep, cx: &App) -> Option<String> {
        let rail = self.rail.as_ref().map(|rail| rail.read(cx));
        match step {
            GetStartedStep::PickView => rail.map(|rail| {
                rail_model::active_preset(rail.options())
                    .map_or(copy::CUSTOM_VIEW, |card| card.label)
                    .to_owned()
            }),
            GetStartedStep::CopyLink => Some(rail.and_then(RailState::copied).map_or_else(
                || copy::NOT_COPIED.to_owned(),
                |link| format!("“{}”", link.name),
            )),
            GetStartedStep::AddInNimby => Some(
                if rail.is_some_and(|rail| link_check(rail, false).tiles_requested()) {
                    copy::ADD_DONE
                } else {
                    copy::ADD_NOT_SEEN
                }
                .to_owned(),
            ),
            GetStartedStep::KeepRunning => Some(
                if !crate::ui::notices::keep_running(cx) {
                    copy::KEEP_DONE_QUIT
                } else if self.os(cx) == LaunchOs::MacOs {
                    copy::KEEP_DONE_MAC
                } else {
                    copy::KEEP_DONE
                }
                .to_owned(),
            ),
            GetStartedStep::Welcome | GetStartedStep::Report => None,
        }
    }

    fn os(&self, cx: &App) -> LaunchOs {
        self.state.read(cx).backend().os()
    }

    fn body(&mut self, step: GetStartedStep, cx: &mut Context<Self>) -> AnyElement {
        match step {
            GetStartedStep::Welcome => self.welcome().into_any_element(),
            GetStartedStep::PickView => self.pick_view(cx).into_any_element(),
            GetStartedStep::CopyLink => self.copy_link(cx).into_any_element(),
            GetStartedStep::AddInNimby => self.add_in_nimby(cx).into_any_element(),
            GetStartedStep::KeepRunning => self.keep_running(cx).into_any_element(),
            GetStartedStep::Report => self.report(cx).into_any_element(),
        }
    }

    fn next_button(&self, label: &'static str) -> Div {
        let state = self.state.clone();
        h_flex().child(
            Button::new(NEXT_ID)
                .primary()
                .label(label)
                .on_click(move |_, _, cx| state.update(cx, GetStartedState::next)),
        )
    }

    fn pick_view(&self, cx: &mut Context<Self>) -> Div {
        let body = v_flex()
            .gap(px(STEP_GAP))
            .child(paragraph("get-started-pick-intro", copy::PICK_INTRO));
        let body = match &self.rail {
            Some(rail) => body
                .child(presets(rail, cx))
                .child(muted(copy::PICK_SETTINGS_NOTE, cx))
                .child(colours(rail, cx))
                .child(self.size(cx)),
            None => body,
        };
        body.child(muted(copy::PICK_FOOTER, cx))
            .child(self.next_button(copy::NEXT_LABEL))
    }

    fn size(&self, cx: &App) -> Div {
        let shown = self.scale.read(cx).value().end().round();
        v_flex()
            .gap(px(ROW_GAP))
            .child(label(copy::SIZE_LABEL))
            .child(muted(copy::SIZE_HELP, cx))
            .child(
                h_flex()
                    .gap(px(ROW_GAP))
                    .child(
                        div()
                            .id(SIZE_ID)
                            .flex_1()
                            .px(px(SLIDER_INSET))
                            .child(Slider::new(&self.scale).accessibility_label(copy::SIZE_LABEL)),
                    )
                    .child(div().text_sm().child(format!("{shown} %"))),
            )
    }

    fn copy_link(&self, cx: &mut Context<Self>) -> Div {
        let body = v_flex().gap(px(STEP_GAP));
        let Some(rail) = self.rail.clone() else {
            return body.child(self.next_button(copy::NEXT_LABEL));
        };
        let state = rail.read(cx);
        let (name, url) = state.next_link().unwrap_or_default();
        let unavailable = state.unavailable().map(str::to_owned);
        let copied = state
            .copied()
            .is_some_and(|link| rail_model::link_url(&link.query) == url);
        let error = state.error().map(str::to_owned);
        let copy_button = Button::new(COPY_ID)
            .primary()
            .icon(IconName::Copy)
            .label(copy::COPY_LABEL)
            .disabled(unavailable.is_some())
            .when_some(unavailable.clone(), Button::tooltip)
            .on_click(move |_, _, cx| {
                rail.update(cx, |rail, cx| {
                    rail.copy_link(cx);
                });
            });
        body.child(
            v_flex()
                .gap(px(ROW_GAP))
                .child(label(copy::NAME_LABEL))
                .child(
                    div()
                        .id(NAME_ID)
                        .test_support()
                        .aria_label(name.clone())
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(muted(copy::NAME_HELP, cx)),
        )
        .child(
            Input::new(&self.link_field)
                .id(LINK_ID)
                .aria_label(copy::LINK_LABEL)
                .readonly(true)
                .small(),
        )
        .children(
            unavailable.map(|reason| problem(UNAVAILABLE_ID, copy::UNAVAILABLE_TITLE, &reason)),
        )
        .child(h_flex().child(copy_button))
        .children(copied.then(|| {
            v_flex()
                .gap(px(ROW_GAP))
                .child(
                    div()
                        .id(COPIED_ID)
                        .test_support()
                        .aria_label(copy::COPIED)
                        .text_sm()
                        .text_color(cx.theme().success)
                        .child(copy::COPIED),
                )
                .child(div().text_xs().child(copy::COPIED_NOTE))
        }))
        .children(error.map(|error| problem(ERROR_ID, copy::SAVE_FAILED, &error)))
        .child(self.next_button(copy::NEXT_LABEL))
    }

    fn add_in_nimby(&self, cx: &mut Context<Self>) -> Div {
        let rail = self.rail.as_ref().map(|rail| rail.read(cx));
        let name = rail
            .and_then(shown_link)
            .map_or_else(|| copy::ADD_NAME_ANY.to_owned(), |(name, _)| name);
        let waited = self.state.read(cx).waited();
        let check = rail.map_or_else(
            || model::link_check(None, waited),
            |rail| link_check(rail, waited),
        );
        let unavailable = rail.and_then(RailState::unavailable).map(str::to_owned);
        let next_label = if check.tiles_requested() {
            copy::NEXT_LABEL
        } else {
            copy::SKIP_CHECK_LABEL
        };
        v_flex()
            .gap(px(STEP_GAP))
            .child(paragraph(indexed_id(ADD_LINE_ID, 0), copy::ADD_INTRO))
            .child(add_steps(&name, cx))
            .child(paragraph(
                indexed_id(ADD_LINE_ID, FIRST_NUMBERED_LINE + add_step_count()),
                copy::ADD_OUTRO,
            ))
            .child(live_check(check, unavailable, cx))
            .child(self.next_button(next_label))
    }

    fn keep_running(&mut self, cx: &mut Context<Self>) -> Div {
        let os = self.os(cx);
        let tray_shown = self.state.read(cx).backend().tray_shown();
        let keeps_running = crate::ui::notices::keep_running(cx);
        let tray = if !keeps_running {
            copy::KEEP_QUIT
        } else if os == LaunchOs::MacOs {
            copy::KEEP_MENU_BAR
        } else {
            copy::KEEP_TRAY
        };
        let no_tray = (keeps_running && os == LaunchOs::Linux && !tray_shown)
            .then(|| paragraph(NO_TRAY_ID, copy::NO_TRAY));
        let launch = if os == LaunchOs::MacOs {
            paragraph(format!("{LAUNCH_ID}-mac"), copy::LAUNCH_MAC).into_any_element()
        } else {
            v_flex()
                .gap(px(ROW_GAP))
                .child(paragraph(format!("{LAUNCH_ID}-intro"), copy::LAUNCH_INTRO))
                .child(
                    self.launch
                        .get_or_insert_with(|| {
                            let setup = self.state.read(cx).backend().launch_setup();
                            cx.new(|cx| LaunchOptionsCard::load(setup, cx))
                        })
                        .clone(),
                )
                .into_any_element()
        };
        let theme = cx.theme();
        v_flex()
            .gap(px(STEP_GAP))
            .child(paragraph(KEEP_ID, copy::KEEP_BODY))
            .child(paragraph(TRAY_ID, tray))
            .children(no_tray)
            .child(
                v_flex()
                    .id(LAUNCH_ID)
                    .p(px(CARD_PADDING))
                    .gap(px(ROW_GAP))
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(label(copy::LAUNCH_TITLE))
                    .child(launch),
            )
            .child(self.next_button(copy::NEXT_LABEL))
    }

    fn report(&self, cx: &mut Context<Self>) -> Div {
        let state = self.state.read(cx);
        let acknowledged = state.acknowledged();
        let crash_reporting = state.crash_reporting();
        let error = state.error().map(str::to_owned);
        let acknowledge = self.state.clone();
        let crash = self.state.clone();
        let finish = self.state.clone();
        v_flex()
            .gap(px(STEP_GAP))
            .child(paragraph(REPORT_ID, copy::REPORT_BODY))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(ROW_GAP))
                    .child(
                        Button::new(format!("{REPORT_ID}-problem"))
                            .icon(IconName::TriangleAlert)
                            .label(copy::REPORT_LABEL)
                            .small()
                            .outline()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ReportProblem), cx);
                            }),
                    )
                    .child(
                        Button::new(ISSUES_ID)
                            .icon(IconName::Github)
                            .label(copy::ISSUES_LABEL)
                            .small()
                            .outline()
                            .on_click(|_, _, cx| cx.open_url(copy::ISSUES_URL)),
                    )
                    .child(
                        Button::new(DISCORD_ID)
                            .icon(IconName::ExternalLink)
                            .label(copy::DISCORD_LABEL)
                            .small()
                            .outline()
                            .on_click(|_, _, cx| cx.open_url(copy::DISCORD_URL)),
                    ),
            )
            .child(
                Checkbox::new(ACKNOWLEDGE_ID)
                    .label(copy::ACKNOWLEDGE)
                    .checked(acknowledged)
                    .on_click(move |checked, _, cx| {
                        let checked = *checked;
                        acknowledge.update(cx, |state, cx| state.set_acknowledged(checked, cx));
                    }),
            )
            .child(
                Switch::new(CRASH_REPORTS_ID)
                    .label(copy::CRASH_REPORTS)
                    .checked(crash_reporting)
                    .on_click(move |checked, _, cx| {
                        let checked = *checked;
                        crash.update(cx, |state, cx| state.set_crash_reporting(checked, cx));
                    }),
            )
            .children(error.map(|error| problem(ERROR_ID, copy::SAVE_FAILED, &error)))
            .child(
                h_flex().child(
                    Button::new(FINISH_ID)
                        .primary()
                        .label(copy::FINISH_LABEL)
                        .disabled(!acknowledged)
                        .on_click(move |_, _, cx| finish.update(cx, GetStartedState::finish)),
                ),
            )
    }
}

impl Render for GetStartedView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let step = self.state.read(cx).step();
        let content = if step == GetStartedStep::Welcome {
            self.welcome().into_any_element()
        } else {
            self.steps(step, cx).into_any_element()
        };
        v_flex()
            .id(GUIDE_ID)
            .gap(px(GUIDE_GAP))
            .child(self.header())
            .child(content)
            .test_support()
    }
}

/// The existing-user banner, when it shows.
pub fn banner(state: &Entity<GetStartedState>, cx: &App) -> Option<AnyElement> {
    if !state.read(cx).banner_visible() {
        return None;
    }
    let tour = state.clone();
    let dismiss = state.clone();
    let buttons = h_flex()
        .gap(px(ROW_GAP))
        .child(
            Button::new(TAKE_TOUR_ID)
                .primary()
                .small()
                .label(copy::TAKE_TOUR_LABEL)
                .on_click(move |_, _, cx| tour.update(cx, GetStartedState::take_tour)),
        )
        .child(
            Button::new(BANNER_DISMISS_ID)
                .ghost()
                .small()
                .label(copy::DISMISS_LABEL)
                .on_click(move |_, _, cx| dismiss.update(cx, GetStartedState::dismiss_banner)),
        );
    Some(
        card(BANNER_ID, cx)
            .child(paragraph(format!("{BANNER_ID}-text"), copy::BANNER_TEXT))
            .child(buttons)
            .test_support()
            .into_any_element(),
    )
}

/// "Finish setting up", when the guide was skipped and isn't finished.
pub fn finish_card(state: &Entity<GetStartedState>, cx: &App) -> Option<AnyElement> {
    let read = state.read(cx);
    if !read.finish_card_visible() {
        return None;
    }
    let step = read.step();
    let resume = state.clone();
    let dismiss = state.clone();
    let line = if step == GetStartedStep::Welcome {
        copy::WELCOME_TITLE.to_owned()
    } else {
        format!("Step {} of 5: {}", step.index(), title(step))
    };
    Some(
        card(FINISH_CARD_ID, cx)
            .child(label(copy::FINISH_CARD_TITLE))
            .child(muted(line, cx))
            .children(
                read.error()
                    .map(|error| problem(ERROR_ID, copy::SAVE_FAILED, error)),
            )
            .child(
                h_flex()
                    .gap(px(ROW_GAP))
                    .child(
                        Button::new(CONTINUE_ID)
                            .primary()
                            .small()
                            .label(copy::CONTINUE_LABEL)
                            .on_click(move |_, _, cx| resume.update(cx, GetStartedState::resume)),
                    )
                    .child(
                        Button::new(CARD_DISMISS_ID)
                            .ghost()
                            .small()
                            .label(copy::DISMISS_LABEL)
                            .on_click(move |_, _, cx| {
                                dismiss.update(cx, GetStartedState::dismiss_finish_card);
                            }),
                    ),
            )
            .test_support()
            .into_any_element(),
    )
}

/// A step's title.
#[must_use]
pub fn title(step: GetStartedStep) -> &'static str {
    match step {
        GetStartedStep::Welcome => copy::WELCOME_TITLE,
        GetStartedStep::PickView => copy::PICK_TITLE,
        GetStartedStep::CopyLink => copy::COPY_TITLE,
        GetStartedStep::AddInNimby => copy::ADD_TITLE,
        GetStartedStep::KeepRunning => copy::KEEP_TITLE,
        GetStartedStep::Report => copy::REPORT_TITLE,
    }
}

/// The live check for the link copied in this run, or for any link when none
/// was copied.
fn link_check(rail: &RailState, waited: bool) -> LinkCheck {
    let url = rail.copied().map(|link| rail_model::link_url(&link.query));
    let rows = rail.rows();
    model::link_check(model::activity_for(&rows, url.as_deref()), waited)
}

/// Step 3 follows the actual copy, even when the options have changed.
fn shown_link(rail: &RailState) -> Option<(String, String)> {
    match rail.copied() {
        Some(link) => Some((link.name.clone(), rail_model::link_url(&link.query))),
        None => rail.next_link(),
    }
}

fn presets(rail: &Entity<RailState>, cx: &App) -> Div {
    let active = rail_model::active_preset(rail.read(cx).options()).map(|card| card.preset);
    let cards = PRESET_CARDS.iter().enumerate().map(|(index, card)| {
        let rail = rail.clone();
        let preset = card.preset;
        Toggle::new(indexed_id(PRESET_ID, index))
            .label(card.label)
            .small()
            .outline()
            .checked(active == Some(preset))
            .tooltip(card.hint)
            .on_click(move |_, _, cx| rail.update(cx, |rail, cx| rail.apply_preset(preset, cx)))
    });
    h_flex().flex_wrap().gap(px(ROW_GAP)).children(cards)
}

fn colours(rail: &Entity<RailState>, cx: &App) -> Div {
    let options = rail.read(cx).options();
    let selected = COLOURS_ROW
        .choices
        .iter()
        .position(|(_, values)| rail_model::choice_matches(options, values));
    let rail = rail.clone();
    let group = RadioGroup::horizontal(COLOURS_ID)
        .children(COLOURS_ROW.choices.iter().map(|(label, _)| *label))
        .selected_index(selected)
        .on_click(move |index, _, cx| {
            let Some((_, values)) = COLOURS_ROW.choices.get(*index) else {
                return;
            };
            rail.update(cx, |rail, cx| {
                rail.apply(rail_model::choice_options(values), cx);
            });
        });
    v_flex()
        .gap(px(ROW_GAP))
        .child(label(copy::COLOURS_LABEL))
        .child(muted(copy::COLOURS_HELP, cx))
        .child(group)
}

/// How many numbered lines step 3 has.
fn add_step_count() -> usize {
    copy::ADD_STEPS_BEFORE_NAME.len() + 1 + copy::ADD_STEPS_AFTER_NAME.len()
}

/// Step 3's numbered lines, with the link's name in the name line.
fn add_steps(name: &str, cx: &App) -> Div {
    let name_line = [
        (copy::ADD_NAME_LABEL, true),
        (copy::ADD_NAME_VERB, false),
        (name, false),
        (".", false),
    ];
    let lines: Vec<&[(&str, bool)]> = copy::ADD_STEPS_BEFORE_NAME
        .iter()
        .map(|line| -> &[(&str, bool)] { line })
        .chain(std::iter::once(&name_line[..]))
        .chain(
            copy::ADD_STEPS_AFTER_NAME
                .iter()
                .map(|line| -> &[(&str, bool)] { line }),
        )
        .collect();
    v_flex().gap(px(ROW_GAP)).children(
        lines
            .into_iter()
            .enumerate()
            .map(|(index, line)| numbered_line(index + FIRST_NUMBERED_LINE, line, cx)),
    )
}

/// One numbered line, with its bold runs. Its accessible label is the whole
/// line as plain text.
fn numbered_line(number: usize, line: &[(&str, bool)], cx: &App) -> impl IntoElement {
    let (text, bold) = line.iter().fold(
        (String::new(), Vec::new()),
        |(mut text, mut bold), (part, strong)| {
            let start = text.len();
            text.push_str(part);
            if *strong {
                bold.push((
                    start..text.len(),
                    HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        ..HighlightStyle::default()
                    },
                ));
            }
            (text, bold)
        },
    );
    h_flex()
        .id(indexed_id(ADD_LINE_ID, number))
        .test_support()
        .aria_label(text.clone())
        .items_start()
        .gap(px(ROW_GAP))
        .text_sm()
        .child(
            div()
                .w(px(NUMBER_WIDTH))
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(format!("{number}.")),
        )
        .child(
            div()
                .min_w_0()
                .child(StyledText::new(text).with_highlights(bold)),
        )
}

/// The live check under step 3.
fn live_check(check: LinkCheck, unavailable: Option<String>, cx: &App) -> Div {
    let theme = cx.theme();
    let tick = || {
        Icon::new(IconName::CircleCheck)
            .small()
            .text_color(theme.success)
    };
    let waiting = || Spinner::new().small();
    let (icon, main): (AnyElement, &str) = match check {
        LinkCheck::Waiting => (waiting().into_any_element(), copy::CHECK_WAITING),
        LinkCheck::Opened => (tick().into_any_element(), copy::CHECK_OPENED),
        LinkCheck::Loading => (tick().into_any_element(), copy::CHECK_LOADING),
        LinkCheck::NothingYet => (
            Icon::new(IconName::Info).small().into_any_element(),
            copy::CHECK_NOTHING,
        ),
        LinkCheck::Failing => (
            Icon::new(IconName::TriangleAlert)
                .small()
                .text_color(theme.warning)
                .into_any_element(),
            copy::CHECK_FAILING,
        ),
    };
    let status = h_flex()
        .id(CHECK_ID)
        .role(Role::Status)
        .test_support()
        .aria_label(main)
        .gap(px(ROW_GAP))
        .items_start()
        .text_sm()
        .child(icon)
        .child(div().min_w_0().child(main));
    let detail: Option<AnyElement> = match check {
        LinkCheck::Opened => Some(
            h_flex()
                .gap(px(ROW_GAP))
                .text_sm()
                .child(waiting())
                .child(copy::CHECK_OPENED_WAITING)
                .into_any_element(),
        ),
        LinkCheck::Loading => Some(muted(copy::CHECK_LOADING_HINT, cx).into_any_element()),
        LinkCheck::NothingYet => Some(
            v_flex()
                .gap(px(ROW_GAP))
                .children(
                    copy::CHECK_NOTHING_LIST
                        .iter()
                        .enumerate()
                        .map(|(index, item)| bullet(indexed_id(CHECK_ITEM_ID, index), item)),
                )
                .into_any_element(),
        ),
        LinkCheck::Failing => Some(
            v_flex()
                .gap(px(ROW_GAP))
                .children(unavailable.map(|reason| muted(reason, cx)))
                .child(
                    h_flex().child(
                        Button::new(CHECK_REPORT_ID)
                            .label(copy::REPORT_LABEL)
                            .small()
                            .outline()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ReportProblem), cx);
                            }),
                    ),
                )
                .into_any_element(),
        ),
        LinkCheck::Waiting => None,
    };
    style::card(cx)
        .gap(px(ROW_GAP))
        .child(status)
        .children(detail)
}

/// A paragraph findable by `id`, whose accessible label is its text.
fn paragraph(id: impl Into<ElementId>, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .text_sm()
        .child(text)
}

/// A list item with a bullet, whose accessible label is its text.
fn bullet(id: impl Into<ElementId>, text: &'static str) -> impl IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .aria_label(text)
        .items_start()
        .gap(px(ROW_GAP))
        .text_sm()
        .child(div().flex_shrink_0().child(BULLET))
        .child(div().min_w_0().child(text))
}

fn label(text: &'static str) -> Div {
    div().text_sm().font_weight(FontWeight::MEDIUM).child(text)
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    style::secondary(text, cx)
}

fn card(id: &'static str, cx: &App) -> Stateful<Div> {
    style::card(cx).id(id)
}

fn problem(id: &'static str, title: &str, body: &str) -> impl IntoElement + use<> {
    Alert::error(id, title.to_owned())
        .body(body.to_owned())
        .accessible_label(format!("{title}: {body}"))
}
