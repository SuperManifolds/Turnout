//! Get started's state: which step is showing, whether the guide or one of
//! its cards is in the sidebar, and the live check under step 3. Progress is
//! saved through the [`GetStartedBackend`] seam as it changes.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{Context, Task};

use super::copy;
use super::model::{self, CHECK_PATIENCE, GetStartedStep, Opening};
use super::seam::{GetStartedBackend, Progress};

/// How often the live check re-reads what NIMBY Rails fetched.
const CHECK_EVERY: Duration = Duration::from_secs(2);

/// What Get started puts in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// The guide, in place of the sidebar's sections.
    Guide,
    /// The existing-user banner, above the sections.
    Banner,
    /// "Finish setting up", above the sections: the guide was skipped in this
    /// run and isn't finished.
    FinishCard,
    Nothing,
}

/// The app-wide Get started state every window's guide renders.
pub struct GetStartedState {
    backend: Rc<dyn GetStartedBackend>,
    progress: Progress,
    step: GetStartedStep,
    shown: Shown,
    acknowledged: bool,
    crash_reporting: bool,
    waited: bool,
    error: Option<String>,
    check: Option<Task<()>>,
}

impl GetStartedState {
    pub fn new(backend: Rc<dyn GetStartedBackend>, cx: &mut Context<Self>) -> Self {
        let progress = backend.progress();
        let opening = model::opening(
            progress,
            backend.existing_user(),
            backend.banner_dismissed(),
        );
        let saved_step = GetStartedStep::from_index(progress.step);
        let (shown, step) = match opening {
            Opening::Guide(step) => (Shown::Guide, step),
            Opening::Banner => (Shown::Banner, saved_step),
            Opening::Nothing => (Shown::Nothing, saved_step),
        };
        let mut state = Self {
            crash_reporting: backend.crash_reporting(),
            backend,
            progress,
            step,
            shown,
            acknowledged: false,
            waited: false,
            error: None,
            check: None,
        };
        state.follow_step(cx);
        state
    }

    /// Whether the guide is open: on its page in the main window.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.shown == Shown::Guide
    }

    /// Whether the guide was finished, or its "Finish setting up" card
    /// dismissed for good.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.progress.done
    }

    /// The step showing.
    #[must_use]
    pub fn step(&self) -> GetStartedStep {
        self.step
    }

    /// Whether the existing-user banner shows.
    #[must_use]
    pub fn banner_visible(&self) -> bool {
        self.shown == Shown::Banner
    }

    /// Whether the "Finish setting up" card shows: the guide was skipped in
    /// this run and isn't finished.
    #[must_use]
    pub fn finish_card_visible(&self) -> bool {
        self.shown == Shown::FinishCard
    }

    /// Whether the user ticked "I understand", which Finish needs.
    #[must_use]
    pub fn acknowledged(&self) -> bool {
        self.acknowledged
    }

    #[must_use]
    pub fn crash_reporting(&self) -> bool {
        self.crash_reporting
    }

    /// Whether [`CHECK_PATIENCE`] passed on step 3 without NIMBY Rails.
    #[must_use]
    pub fn waited(&self) -> bool {
        self.waited
    }

    /// The last failure to save.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[must_use]
    pub fn backend(&self) -> &Rc<dyn GetStartedBackend> {
        &self.backend
    }

    /// Leaves the welcome for step 1.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.go_to(GetStartedStep::PickView, cx);
    }

    /// Moves on to the next step, or finishes after the last.
    pub fn next(&mut self, cx: &mut Context<Self>) {
        match self.step.next() {
            Some(step) => self.go_to(step, cx),
            None => self.finish(cx),
        }
    }

    /// Goes back to a step already passed.
    pub fn revisit(&mut self, step: GetStartedStep, cx: &mut Context<Self>) {
        if step < self.step {
            self.go_to(step, cx);
        }
    }

    /// Opens the guide at `step`, as Help and the menus ask.
    pub fn show(&mut self, step: GetStartedStep, cx: &mut Context<Self>) {
        self.set_shown(Shown::Guide, cx);
        self.go_to(step, cx);
    }

    /// Opens the guide where it was left, or at the welcome once finished.
    pub fn resume(&mut self, cx: &mut Context<Self>) {
        let step = if self.progress.done {
            GetStartedStep::Welcome
        } else {
            self.step
        };
        self.show(step, cx);
    }

    /// Hides the guide for this run and leaves the "Finish setting up" card.
    pub fn skip(&mut self, cx: &mut Context<Self>) {
        let card = if self.progress.done {
            Shown::Nothing
        } else {
            Shown::FinishCard
        };
        self.set_shown(card, cx);
        self.follow_step(cx);
    }

    /// Dismisses the "Finish setting up" card, for good.
    pub fn dismiss_finish_card(&mut self, cx: &mut Context<Self>) {
        self.shown = Shown::Nothing;
        self.save(
            Progress {
                done: true,
                step: self.step.index(),
            },
            cx,
        );
    }

    /// Ticks or unticks "I understand".
    pub fn set_acknowledged(&mut self, acknowledged: bool, cx: &mut Context<Self>) {
        self.acknowledged = acknowledged;
        cx.notify();
    }

    /// Turns crash reports on or off.
    pub fn set_crash_reporting(&mut self, on: bool, cx: &mut Context<Self>) {
        match self.backend.set_crash_reporting(on) {
            Ok(()) => self.crash_reporting = on,
            Err(error) => self.error = Some(failure(&error)),
        }
        cx.notify();
    }

    /// Finishes the guide once "I understand" is ticked.
    pub fn finish(&mut self, cx: &mut Context<Self>) {
        if !self.acknowledged {
            return;
        }
        self.save(
            Progress {
                done: true,
                step: GetStartedStep::Report.index(),
            },
            cx,
        );
        self.set_shown(Shown::Nothing, cx);
        self.follow_step(cx);
    }

    /// The banner's "Take the tour": the banner goes for good and the guide
    /// opens at the welcome.
    pub fn take_tour(&mut self, cx: &mut Context<Self>) {
        self.dismiss_banner(cx);
        self.show(GetStartedStep::Welcome, cx);
    }

    /// The banner's "Dismiss": it never shows again.
    pub fn dismiss_banner(&mut self, cx: &mut Context<Self>) {
        if self.shown == Shown::Banner {
            self.shown = Shown::Nothing;
        }
        if let Err(error) = self.backend.dismiss_banner() {
            self.error = Some(failure(&error));
        }
        cx.notify();
    }

    fn go_to(&mut self, step: GetStartedStep, cx: &mut Context<Self>) {
        self.step = step;
        self.save(
            Progress {
                done: self.progress.done,
                step: step.index(),
            },
            cx,
        );
        self.follow_step(cx);
    }

    fn save(&mut self, progress: Progress, cx: &mut Context<Self>) {
        self.progress = progress;
        self.error = self
            .backend
            .save_progress(progress)
            .err()
            .map(|e| failure(&e));
        cx.notify();
    }

    /// Changes what the sidebar shows. The main window decides between the
    /// guide and the sidebar's sections when it renders, so every window
    /// redraws when the guide opens or closes.
    fn set_shown(&mut self, shown: Shown, cx: &mut Context<Self>) {
        let guide_changed = (self.shown == Shown::Guide) != (shown == Shown::Guide);
        self.shown = shown;
        if guide_changed {
            cx.refresh_windows();
        }
        cx.notify();
    }

    /// Runs the live check while step 3 shows, and only then.
    fn follow_step(&mut self, cx: &mut Context<Self>) {
        if !(self.is_open() && self.step == GetStartedStep::AddInNimby) {
            self.check = None;
            return;
        }
        if self.check.is_some() {
            return;
        }
        self.waited = false;
        self.check = Some(cx.spawn(async move |this, cx| {
            let mut elapsed = Duration::ZERO;
            loop {
                cx.background_executor().timer(CHECK_EVERY).await;
                elapsed += CHECK_EVERY;
                let updated = this.update(cx, |state, cx| {
                    crate::ui::rail::refresh(cx);
                    if elapsed >= CHECK_PATIENCE && !state.waited {
                        state.waited = true;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }
}

fn failure(error: &str) -> String {
    format!("{}: {error}", copy::SAVE_FAILED)
}
