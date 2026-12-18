//! The seam between the notices and the tile servers.
//!
//! The backend facade implements [`NoticesBackend`] with these calls:
//! - `port_problems` is the `Server::Orm` and `Server::CartoMetro` entries of
//!   `Backend::server_problems`. Map sources show theirs in their own card.
//! - `orm_warnings` is `Backend::orm_health().slow` and `.upstream_failing`.
//! - `tray_notice_shown` is `Settings::tray_notice_shown`, and
//!   `set_tray_notice_shown` is `Backend::set_tray_notice_shown`.
//! - `first_source_name` is the name of the overlay group with id 1, if any.

/// A server with a fixed port of its own (map sources report theirs in
/// their card).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixedServer {
    RailOverlay,
    CartoMetro,
}

/// A fixed port Turnout couldn't listen on, so its links aren't served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortProblem {
    pub server: FixedServer,
    pub port: u16,
    /// Why, from the operating system.
    pub reason: String,
}

/// The rail overlay's warnings short of not drawing at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OrmWarnings {
    /// Tiles take seconds each on this graphics card.
    pub slow: bool,
    /// The railway data server keeps failing.
    pub upstream_failing: bool,
}

/// What the notices ask of the tile servers.
pub trait NoticesBackend {
    /// Fixed ports another program holds.
    fn port_problems(&self) -> Vec<PortProblem>;

    /// The rail overlay's warnings.
    fn orm_warnings(&self) -> OrmWarnings;

    fn keep_running(&self) -> bool;

    fn camera_error(&self) -> Option<String> {
        None
    }

    /// Whether the "still running in the tray" notice was shown.
    fn tray_notice_shown(&self) -> bool;

    /// Records that it was shown, for good.
    fn set_tray_notice_shown(&self) -> Result<(), String>;

    /// The name of the first map source (overlay group 1), if it exists.
    fn first_source_name(&self) -> Option<String>;
}

/// An in-memory backend for tests and the example.
#[cfg(any(test, feature = "test-support"))]
pub mod fake {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use super::{NoticesBackend, OrmWarnings, PortProblem};

    #[derive(Default)]
    pub struct FakeNotices {
        ports: RefCell<Vec<PortProblem>>,
        warnings: Cell<OrmWarnings>,
        pub quit_on_close: Cell<bool>,
        tray_notice_shown: Cell<bool>,
        first_source: RefCell<Option<String>>,
    }

    impl FakeNotices {
        #[must_use]
        pub fn new() -> Rc<Self> {
            Rc::new(Self::default())
        }

        pub fn set_ports(&self, ports: Vec<PortProblem>) {
            *self.ports.borrow_mut() = ports;
        }

        pub fn set_warnings(&self, warnings: OrmWarnings) {
            self.warnings.set(warnings);
        }

        pub fn set_first_source(&self, name: Option<&str>) {
            *self.first_source.borrow_mut() = name.map(str::to_owned);
        }
    }

    impl NoticesBackend for FakeNotices {
        fn port_problems(&self) -> Vec<PortProblem> {
            self.ports.borrow().clone()
        }

        fn orm_warnings(&self) -> OrmWarnings {
            self.warnings.get()
        }

        fn keep_running(&self) -> bool {
            !self.quit_on_close.get()
        }

        fn tray_notice_shown(&self) -> bool {
            self.tray_notice_shown.get()
        }

        fn set_tray_notice_shown(&self) -> Result<(), String> {
            self.tray_notice_shown.set(true);
            Ok(())
        }

        fn first_source_name(&self) -> Option<String> {
            self.first_source.borrow().clone()
        }
    }
}
