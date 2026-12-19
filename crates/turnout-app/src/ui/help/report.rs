//! The "Report a problem" form: a message, an optional email address, and the
//! map picture and recent log sent with it as Sentry user feedback.

use std::rc::Rc;

use crate::map::MapPicture;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme, Disableable, IconName, h_flex, v_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Context, Entity, FontWeight, Global, InteractiveElement,
    IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled, Subscription, Task,
    TestSupportExt, Window, div, px, size,
};

use super::feedback::{self, FeedbackError};
use crate::theme;
use crate::ui::settings::layout;

const WIDTH: f32 = 520.0;
const HEIGHT: f32 = 560.0;
const MIN_WIDTH: f32 = 400.0;
const MIN_HEIGHT: f32 = 360.0;
const PADDING: f32 = 20.0;
const GAP: f32 = 12.0;
const MESSAGE_HEIGHT: f32 = 160.0;

const TITLE: &str = "Report a problem";
const INTRO: &str = "Tell the Turnout developer what went wrong.";
const MESSAGE_LABEL: &str = "What went wrong?";
const MESSAGE_PLACEHOLDER: &str = "What were you doing, and what did you expect?";
const EMAIL_LABEL: &str = "Email (optional, if you'd like a reply)";
const ATTACHED: &str = "A picture of the map and Turnout's recent log are sent with your report. Map positions are removed from the log.";
const SEND: &str = "Send report";
const SENDING: &str = "Sending your report…";
const SENT: &str = "Thanks, your report was sent.";
const CLOSE: &str = "Close";
const REPORTING_OFF: &str = "Crash reports are off, so Turnout can't send reports itself. Report the problem on GitHub instead, or turn on crash reports in Settings > Privacy and open this form again.";
const REPORTING_UNAVAILABLE: &str =
    "This build of Turnout can't send reports directly. Report the problem on GitHub instead.";
const OPEN_GITHUB: &str = "Report on GitHub";
/// Where a problem goes when crash reporting is off.
pub const NEW_ISSUE_URL: &str = "https://github.com/SuperManifolds/Turnout/issues/new";

/// Where the report's attachments come from. The app shell implements it:
/// the log tail from `turnout_backend::log_tail::contents` and the map from
/// the main window's `TileMap::snapshot`.
pub trait ReportSources {
    /// Turnout's recent log lines, already scrubbed of map positions.
    fn log_tail(&self) -> String;

    /// A snapshot to compose on the worker, or `None` when no map is open.
    fn map_picture(&self, cx: &App) -> Option<MapPicture>;
}

/// Where the report stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReportState {
    #[default]
    Writing,
    Sending,
    Sent,
}

/// The report form.
pub struct ReportProblem {
    sources: Rc<dyn ReportSources>,
    message: Entity<TextareaState>,
    email: Entity<InputState>,
    state: ReportState,
    can_send: bool,
    sending: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ReportProblem {
    pub fn new(
        sources: Rc<dyn ReportSources>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| TextareaState::new(window, cx).placeholder(MESSAGE_PLACEHOLDER));
        let email = cx.new(|cx| InputState::new(window, cx));
        let subscription =
            cx.subscribe_in(&message, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        Self {
            sources,
            message,
            email,
            state: ReportState::Writing,
            can_send: feedback::can_send(),
            sending: None,
            _subscriptions: vec![subscription],
        }
    }

    #[must_use]
    pub fn state(&self) -> ReportState {
        self.state
    }

    /// The message field, for tests that fill the form.
    #[must_use]
    pub fn message(&self) -> &Entity<TextareaState> {
        &self.message
    }

    fn message_text(&self, cx: &App) -> String {
        self.message.read(cx).value().trim().to_owned()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let message = self.message_text(cx);
        if message.is_empty() || self.state != ReportState::Writing {
            return;
        }
        let email = crate::ui::settings::model::optional_text(&self.email.read(cx).value());
        let outgoing = match feedback::prepare(&message, email.as_deref()) {
            Ok(outgoing) => outgoing,
            Err(FeedbackError::CrashReportingOff) => {
                self.can_send = false;
                cx.notify();
                return;
            }
        };
        let log_tail = self.sources.log_tail();
        let map = self.sources.map_picture(cx);
        self.state = ReportState::Sending;
        let delivery = cx
            .background_executor()
            .spawn(async move { outgoing.send(log_tail, map.map(|compose| compose()).as_ref()) });
        self.sending = Some(cx.spawn(async move |this, cx| {
            delivery.await;
            let _ = this.update(cx, |this, cx| {
                this.state = ReportState::Sent;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let writing = self.state == ReportState::Writing;
        let can_submit = writing && !self.message_text(cx).is_empty();
        v_flex()
            .gap(px(GAP))
            .child(label(MESSAGE_LABEL))
            .child(
                Textarea::new(&self.message)
                    .accessibility_id("report-message")
                    .aria_label(MESSAGE_LABEL)
                    .h(px(MESSAGE_HEIGHT))
                    .disabled(!writing),
            )
            .child(label(EMAIL_LABEL))
            .child(
                Input::new(&self.email)
                    .id("report-email")
                    .aria_label(EMAIL_LABEL)
                    .disabled(!writing),
            )
            .child(
                layout::muted(ATTACHED, cx)
                    .id("report-attachments")
                    .test_support(),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .children(
                        (self.state == ReportState::Sending)
                            .then(|| layout::status("report-sending", SENDING, cx)),
                    )
                    .child(
                        Button::new("report-send")
                            .label(SEND)
                            .primary()
                            .loading(self.state == ReportState::Sending)
                            .disabled(!can_submit)
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    ),
            )
    }

    fn render_sent(cx: &App) -> impl IntoElement {
        v_flex()
            .gap(px(GAP))
            .child(layout::confirmation("report-sent", SENT, cx))
            .child(
                h_flex().justify_end().child(
                    Button::new("report-close")
                        .label(CLOSE)
                        .outline()
                        .on_click(|_, window, _| window.remove_window()),
                ),
            )
    }

    fn render_reporting_off(cx: &App) -> impl IntoElement {
        let reason = if option_env!("TURNOUT_SENTRY_DSN").is_none_or(|dsn| dsn.trim().is_empty()) {
            REPORTING_UNAVAILABLE
        } else {
            REPORTING_OFF
        };
        v_flex()
            .gap(px(GAP))
            .child(
                layout::muted(reason, cx)
                    .id("report-reporting-off")
                    .test_support()
                    .aria_label(reason),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("report-open-github")
                        .icon(IconName::Github)
                        .label(OPEN_GITHUB)
                        .primary()
                        .on_click(|_, _, cx| cx.open_url(NEW_ISSUE_URL)),
                ),
            )
    }
}

impl Render for ReportProblem {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (background, foreground) = (cx.theme().background, cx.theme().foreground);
        let body = if !self.can_send {
            Self::render_reporting_off(cx).into_any_element()
        } else if self.state == ReportState::Sent {
            Self::render_sent(cx).into_any_element()
        } else {
            self.render_form(cx).into_any_element()
        };
        v_flex()
            .id("report-problem")
            .size_full()
            .bg(background)
            .text_color(foreground)
            .children(
                theme::title_bar(window)
                    .map(|bar| bar.child(div().font_weight(FontWeight::SEMIBOLD).child(TITLE))),
            )
            .child(
                div()
                    .id("report-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .test_support()
                    .child(
                        v_flex()
                            .p(px(PADDING))
                            .gap(px(GAP))
                            .child(layout::muted(INTRO, cx))
                            .child(body),
                    ),
            )
    }
}

fn label(text: &'static str) -> impl IntoElement {
    div().text_sm().font_weight(FontWeight::MEDIUM).child(text)
}

/// The open report window, so a second request focuses it.
#[derive(Default)]
struct OpenReport(Option<AnyWindowHandle>);

impl Global for OpenReport {}

/// Opens the report form in its own window, or brings the open one forward.
pub fn open_window(sources: Rc<dyn ReportSources>, cx: &mut App) {
    if let Some(handle) = cx.try_global::<OpenReport>().and_then(|open| open.0)
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let task = theme::open_window(
        TITLE,
        size(px(WIDTH), px(HEIGHT)),
        size(px(MIN_WIDTH), px(MIN_HEIGHT)),
        cx,
        move |window, cx| cx.new(|cx| ReportProblem::new(sources, window, cx)),
    );
    cx.spawn(async move |cx| match task.await {
        Ok((handle, _)) => cx.update(|cx| cx.set_global(OpenReport(Some(handle)))),
        Err(error) => tracing::error!("the report window failed to open: {error:#}"),
    })
    .detach();
}

/// Report sources with a fixed log and a small map, for tests and the example.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use gpui_kit::App;
    use image::{Rgba, RgbaImage};

    use super::{MapPicture, ReportSources};

    pub const LOG_TAIL: &str = "[    3.512s  INFO turnout_backend::orm_tiles] ORM renderer ready\n[   41.208s  WARN turnout_backend::orm_net] slow fetch z=14 took 6.1s\n";
    const MAP_SIDE: u32 = 256;
    const LAND: Rgba<u8> = Rgba([236, 232, 223, 255]);
    const RAIL: Rgba<u8> = Rgba([200, 40, 40, 255]);
    const RAIL_EVERY: u32 = 32;

    pub struct FakeSources;

    impl ReportSources for FakeSources {
        fn log_tail(&self) -> String {
            LOG_TAIL.to_owned()
        }

        fn map_picture(&self, _: &App) -> Option<MapPicture> {
            Some(Box::new(|| {
                RgbaImage::from_fn(MAP_SIDE, MAP_SIDE, |x, y| {
                    if (x + y) % RAIL_EVERY == 0 {
                        RAIL
                    } else {
                        LAND
                    }
                })
            }))
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui_kit::base::Root;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{AppContext, Entity, TestAppContext, WindowHandle, px, size};

    use super::fake::{FakeSources, LOG_TAIL};
    use super::{EMAIL_LABEL, MESSAGE_LABEL, ReportProblem, ReportState};
    use crate::ui::help::feedback::{LOG_TAIL_NAME, MAP_PICTURE_NAME, parse};

    const MESSAGE: &str = "Speed labels are missing on the Bergen line since this morning.";

    /// Binds a Sentry client that keeps envelopes, for this test's thread only.
    struct CapturedSentry(Arc<sentry::test::TestTransport>);

    impl CapturedSentry {
        fn bind() -> Self {
            let transport = sentry::test::TestTransport::new();
            let mut options = sentry::ClientOptions::default();
            options.dsn = "https://public@sentry.invalid/1".parse().ok();
            options.transport = Some(Arc::new(Arc::clone(&transport)));
            sentry::Hub::current().bind_client(Some(Arc::new(options.into())));
            Self(transport)
        }
    }

    impl Drop for CapturedSentry {
        fn drop(&mut self) {
            sentry::Hub::current().bind_client(None);
        }
    }

    fn open(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<ReportProblem>) {
        cx.update(gpui_kit::init);
        let mut report = None;
        let window = cx.open_window(size(px(520.), px(520.)), |window, cx| {
            let view = cx.new(|cx| ReportProblem::new(Rc::new(FakeSources), window, cx));
            report = Some(view.clone());
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        #[cfg(target_os = "linux")]
        cx.simulate_window_decorations_change(
            window.into(),
            gpui::Decorations::Client {
                tiling: gpui::Tiling::default(),
            },
        );
        (window, report.expect("the window built the form"))
    }

    fn has(window: WindowHandle<Root>, id: &'static str, cx: &mut TestAppContext) -> bool {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find(id).is_some()
        })
        .expect("the window is open")
    }

    #[gpui_kit::test]
    fn a_sent_report_carries_the_message_log_and_map(cx: &mut TestAppContext) {
        let sentry = CapturedSentry::bind();
        let (window, report) = open(cx);
        assert_eq!(
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("report-email").label(), Some(EMAIL_LABEL));
                assert!(window.find_all("input-state").iter().any(|field| {
                    field.role() == Some(gpui_kit::Role::MultilineTextInput)
                        && field.label() == Some(MESSAGE_LABEL)
                }));
                window.find("report-send").disabled()
            })
            .expect("the window is open"),
            Some(true),
            "an empty report can't be sent"
        );

        cx.update_window(window.into(), |_, window, cx| {
            report.update(cx, |report, cx| {
                report
                    .message()
                    .update(cx, |message, cx| message.set_value(MESSAGE, window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            window.click("report-email", cx);
            window.input("jameson@example.org", cx);
            window.click("report-send", cx);
        })
        .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            report.read_with(cx, |report, _| report.state()),
            ReportState::Sent
        );
        assert!(has(window, "report-sent", cx));
        let envelopes = sentry.0.fetch_and_clear_envelopes();
        assert_eq!(envelopes.len(), 1);
        let (_, items) = parse::envelope(&parse::captured(&envelopes[0]));
        let feedback: serde_json::Value =
            serde_json::from_slice(&items[0].payload).expect("feedback is JSON");
        assert_eq!(feedback["contexts"]["feedback"]["message"], MESSAGE);
        assert_eq!(
            feedback["contexts"]["feedback"]["contact_email"],
            "jameson@example.org"
        );
        let names: Vec<_> = items[1..]
            .iter()
            .map(|item| {
                item.header["filename"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        assert_eq!(names, [LOG_TAIL_NAME, MAP_PICTURE_NAME]);
        assert_eq!(items[1].payload, LOG_TAIL.as_bytes());
    }

    #[gpui_kit::test]
    fn small_report_scrolls_to_send(cx: &mut TestAppContext) {
        let _sentry = CapturedSentry::bind();
        let (window, _) = open(cx);
        cx.simulate_window_resize(window.into(), size(px(400.), px(366.)));
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.scroll(
                "report-scroll",
                gpui::ScrollDelta::Lines(gpui::point(0., -20.)),
                cx,
            );
            window.render_frame(cx);
            let viewport = window.find("report-scroll").bounds();
            for id in ["report-attachments", "report-send"] {
                let control = window.find(id);
                assert!(control.visible());
                assert!(control.bounds().bottom() <= viewport.bottom());
                assert!(control.bounds().top() >= viewport.top());
            }
            assert!(window.find("title-bar").visible());
        })
        .expect("report window");
    }

    #[gpui_kit::test]
    fn with_crash_reports_off_the_form_points_to_github(cx: &mut TestAppContext) {
        sentry::Hub::current().bind_client(None);
        let (window, _) = open(cx);
        assert!(has(window, "report-reporting-off", cx));
        assert!(!has(window, "report-send", cx));
        cx.update_window(window.into(), |_, window, cx| {
            assert!(window.find("title-bar").visible());
            if option_env!("TURNOUT_SENTRY_DSN").is_none() {
                let status = window.find("report-reporting-off");
                assert!(
                    !status
                        .label()
                        .expect("reason")
                        .contains("Crash reports are off")
                );
            }
            window.click("report-open-github", cx);
        })
        .expect("the window is open");
        assert_eq!(cx.opened_url().as_deref(), Some(super::NEW_ISSUE_URL));
    }
}
