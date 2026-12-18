//! The seam between Get started and the rest of Turnout.
//!
//! The guide reads and saves its own progress through [`GetStartedBackend`],
//! so it builds and is tested without `turnout-backend`. Everything about the
//! rail overlay (presets, copying a link, what NIMBY Rails fetched) comes from
//! the rail overlay's state, `ui::rail::state`, which the rail section shares.
//!
//! The backend facade implements it with these calls:
//! - `progress` is `Settings::onboarding` (`onboarding_v3`), and
//!   `save_progress` is `Backend::set_onboarding`.
//! - `existing_user` is true when the store shows Turnout was used before the
//!   GPUI app: `tutorial_completed_v2` is true, `overlay_groups` is not empty,
//!   or `orm_options` is saved.
//! - `banner_dismissed` is `Settings::existing_user_banner_dismissed`, and
//!   `dismiss_banner` is `Backend::set_existing_user_banner_dismissed`.
//! - `crash_reporting` is `Settings::network.crash_reporting`, and
//!   `set_crash_reporting` saves it through `Backend::set_settings`.
//! - `launch_setup` is `Backend::launch_setup`, as for the settings page.
//! - `tray_shown` is whether the tray icon started (`tray::start`).
//!
//! [`fake::FakeGetStarted`] stands in for it in tests and the example.

use crate::ui::settings::{
    BoxFuture,
    model::{LaunchOs, LaunchSetup},
};

/// The guide's saved progress (`onboarding_v3`): finished, and the step it
/// was on, counted from 0 (the welcome).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: bool,
    pub step: u8,
}

/// What Get started asks of the rest of Turnout.
pub trait GetStartedBackend {
    /// The saved progress.
    fn progress(&self) -> Progress;

    /// Saves the progress. The error says why the store couldn't be written.
    fn save_progress(&self, progress: Progress) -> BoxFuture<Result<(), String>>;

    /// Whether this install was used before Turnout's new look, so the guide
    /// isn't forced on it.
    fn existing_user(&self) -> bool;

    /// Whether the existing-user banner was dismissed.
    fn banner_dismissed(&self) -> bool;

    /// Records that the existing-user banner was dismissed, for good.
    fn dismiss_banner(&self) -> BoxFuture<Result<(), String>>;

    /// Whether crash reports are sent.
    fn crash_reporting(&self) -> bool;

    /// Turns crash reports on or off.
    fn set_crash_reporting(&self, on: bool) -> BoxFuture<Result<(), String>>;

    /// The Steam launch options for this install.
    fn launch_setup(&self) -> BoxFuture<LaunchSetup>;

    fn os(&self) -> LaunchOs;

    /// Whether Turnout's tray icon is showing.
    fn tray_shown(&self) -> bool;
}

/// An in-memory backend for tests and the example.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::{BoxFuture, GetStartedBackend, Progress};
    use crate::ui::settings::model::{LaunchOs, LaunchSetup};

    /// Windows launch options as `nimby_launch` makes them for a default install.
    const WINDOWS_OPTIONS: &str =
        r#"cmd /c start "" "C:\Program Files\Turnout\turnout-tauri.exe" & start "" %COMMAND%"#;

    /// Keeps progress and flags in memory and records every save.
    pub struct FakeGetStarted {
        progress: Cell<Progress>,
        saves: RefCell<Vec<Progress>>,
        pub fail_save: Cell<bool>,
        pub probes: Cell<usize>,
        existing_user: bool,
        banner_dismissed: Cell<bool>,
        crash_reporting: Cell<bool>,
        launch: RefCell<LaunchSetup>,
        tray_shown: Cell<bool>,
    }

    impl FakeGetStarted {
        /// A first run: nothing saved, not used before.
        #[must_use]
        pub fn first_run() -> Rc<Self> {
            Rc::new(Self::new(false))
        }

        /// An install the Tauri app used before.
        #[must_use]
        pub fn existing_user() -> Rc<Self> {
            Rc::new(Self::new(true))
        }

        fn new(existing_user: bool) -> Self {
            Self {
                progress: Cell::default(),
                saves: RefCell::default(),
                fail_save: Cell::default(),
                probes: Cell::default(),
                existing_user,
                banner_dismissed: Cell::new(false),
                crash_reporting: Cell::new(true),
                launch: RefCell::new(LaunchSetup {
                    os: LaunchOs::Windows,
                    launch_options: Some(WINDOWS_OPTIONS.to_owned()),
                    nimby_detected: true,
                }),
                tray_shown: Cell::new(true),
            }
        }

        /// Every saved progress, oldest first.
        #[must_use]
        pub fn saves(&self) -> Vec<Progress> {
            self.saves.borrow().clone()
        }

        pub fn set_progress(&self, progress: Progress) {
            self.progress.set(progress);
        }

        pub fn set_launch(&self, launch: LaunchSetup) {
            *self.launch.borrow_mut() = launch;
        }

        pub fn set_tray_shown(&self, shown: bool) {
            self.tray_shown.set(shown);
        }
    }

    impl GetStartedBackend for FakeGetStarted {
        fn progress(&self) -> Progress {
            self.progress.get()
        }

        fn save_progress(&self, progress: Progress) -> BoxFuture<Result<(), String>> {
            if self.fail_save.get() {
                return Box::pin(std::future::ready(Err("disk full".to_owned())));
            }
            self.progress.set(progress);
            self.saves.borrow_mut().push(progress);
            Box::pin(std::future::ready(Ok(())))
        }

        fn existing_user(&self) -> bool {
            self.existing_user
        }

        fn banner_dismissed(&self) -> bool {
            self.banner_dismissed.get()
        }

        fn dismiss_banner(&self) -> BoxFuture<Result<(), String>> {
            self.banner_dismissed.set(true);
            Box::pin(std::future::ready(Ok(())))
        }

        fn crash_reporting(&self) -> bool {
            self.crash_reporting.get()
        }

        fn set_crash_reporting(&self, on: bool) -> BoxFuture<Result<(), String>> {
            self.crash_reporting.set(on);
            Box::pin(std::future::ready(Ok(())))
        }

        fn os(&self) -> LaunchOs {
            self.launch.borrow().os
        }

        fn launch_setup(&self) -> super::BoxFuture<LaunchSetup> {
            self.probes.set(self.probes.get() + 1);
            Box::pin(std::future::ready(self.launch.borrow().clone()))
        }

        fn tray_shown(&self) -> bool {
            self.tray_shown.get()
        }
    }
}
