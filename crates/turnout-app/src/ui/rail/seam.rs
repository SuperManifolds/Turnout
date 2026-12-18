//! The seam between the rail overlay panel and the tile servers.
//!
//! The panel reads and changes the ORM overlay only through [`RailBackend`],
//! so it builds and is tested without `turnout-backend`. The backend facade
//! implements it with these calls:
//! - `orm_options` is `Backend::orm_options`.
//! - `set_orm_options` is `Backend::set_orm_options`.
//! - `orm_query` is `Backend::orm_query`.
//! - `orm_unavailable` is `Backend::orm_health().disabled_reason`.
//! - `copy_orm_link` is `Backend::copy_orm_link`, which freezes
//!   the current options and records the link in `orm_links`.
//! - `orm_links` is `Backend::orm_links`.
//! - `orm_activity` is the `SourceKey::Orm` entries of
//!   `Backend::nimby_activity`.
//!
//! [`fake::FakeRailBackend`] stands in for it in tests and the example.

use std::time::SystemTime;

use serde_json::{Map, Value};

/// A link copied for NIMBY Rails (`orm_links`): its name and the canonical
/// query of the options it was copied with. An empty query is a link that
/// follows Turnout's current options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrmLink {
    pub name: String,
    pub query: String,
    /// When it was copied, RFC 3339 in UTC.
    pub copied_at: String,
}

/// What NIMBY Rails fetched through one ORM URL, preview requests excluded.
#[derive(Clone, Debug, PartialEq)]
pub struct OrmActivity {
    /// The canonical query, `None` for a URL without options, which follows
    /// Turnout's current options.
    pub query: Option<String>,
    /// `orm`, or a legacy per-mode view such as `speed`.
    pub view: String,
    pub last_tilejson: Option<SystemTime>,
    pub last_tile: Option<SystemTime>,
    /// Whether the latest tile request failed or timed out.
    pub last_failed: bool,
}

/// What the rail overlay panel asks of the ORM server.
pub trait RailBackend {
    /// The current option values (the style's `global-state`).
    fn orm_options(&self) -> Map<String, Value>;

    /// Applies and saves `options`, the values that changed.
    fn set_orm_options(&self, options: Map<String, Value>) -> Result<(), String>;

    /// The canonical query of the current options, which a link copied now
    /// freezes. `None` while the server isn't running.
    fn orm_query(&self) -> Option<String>;

    /// Why the rail overlay can't draw, if it can't.
    fn orm_unavailable(&self) -> Option<String>;

    /// Freezes the current options into a link named `name` and records it
    /// in `orm_links`, replacing a link with the same query.
    fn copy_orm_link(&self, name: String) -> Result<OrmLink, String>;

    /// The copied links, oldest first.
    fn orm_links(&self) -> Vec<OrmLink>;

    /// What NIMBY Rails fetched through each ORM URL.
    fn orm_activity(&self) -> Vec<OrmActivity>;

    /// The latest game tile request across ORM and all map sources.
    fn last_tile(&self) -> Option<SystemTime>;
}

/// An in-memory backend for tests and the example.
pub mod fake {
    use std::cell::RefCell;
    use std::rc::Rc;

    use serde_json::{Map, Value};
    use turnout_core::orm_url;

    use super::{OrmActivity, OrmLink, RailBackend};

    /// The ORM style's option defaults and presets as the backend's golden
    /// test records them.
    const GOLDEN: &str = include_str!("../../../../turnout-backend/tests/fixtures/orm-golden.json");
    const GOLDEN_DEFAULTS: &str = "orm_defaults";
    const COPIED_AT: &str = "2026-12-17T16:00:00Z";

    /// Keeps options and links in memory and computes queries as the backend
    /// does.
    pub struct FakeRailBackend {
        defaults: Map<String, Value>,
        options: RefCell<Map<String, Value>>,
        links: RefCell<Vec<OrmLink>>,
        activity: RefCell<Vec<OrmActivity>>,
        pub group_tile: std::cell::Cell<Option<std::time::SystemTime>>,
        unavailable: RefCell<Option<String>>,
    }

    impl FakeRailBackend {
        /// A backend at the style's default options with no copied links.
        #[must_use]
        pub fn new() -> Rc<Self> {
            let defaults = golden_defaults();
            Rc::new(Self {
                options: RefCell::new(defaults.clone()),
                defaults,
                links: RefCell::default(),
                activity: RefCell::default(),
                group_tile: std::cell::Cell::default(),
                unavailable: RefCell::default(),
            })
        }

        /// The style's option defaults.
        #[must_use]
        pub fn defaults(&self) -> &Map<String, Value> {
            &self.defaults
        }

        pub fn set_links(&self, links: Vec<OrmLink>) {
            *self.links.borrow_mut() = links;
        }

        pub fn set_activity(&self, activity: Vec<OrmActivity>) {
            *self.activity.borrow_mut() = activity;
        }

        pub fn set_unavailable(&self, reason: Option<String>) {
            *self.unavailable.borrow_mut() = reason;
        }
    }

    impl RailBackend for FakeRailBackend {
        fn orm_options(&self) -> Map<String, Value> {
            self.options.borrow().clone()
        }

        fn set_orm_options(&self, options: Map<String, Value>) -> Result<(), String> {
            self.options.borrow_mut().extend(options);
            Ok(())
        }

        fn orm_query(&self) -> Option<String> {
            Some(orm_url::encode(&self.options.borrow(), &self.defaults))
        }

        fn orm_unavailable(&self) -> Option<String> {
            self.unavailable.borrow().clone()
        }

        fn copy_orm_link(&self, name: String) -> Result<OrmLink, String> {
            let query = self.orm_query().unwrap_or_default();
            let link = OrmLink {
                name,
                query,
                copied_at: COPIED_AT.to_owned(),
            };
            let mut links = self.links.borrow_mut();
            links.retain(|existing| existing.query != link.query);
            links.push(link.clone());
            Ok(link)
        }

        fn orm_links(&self) -> Vec<OrmLink> {
            self.links.borrow().clone()
        }

        fn last_tile(&self) -> Option<std::time::SystemTime> {
            self.orm_activity()
                .iter()
                .filter_map(|seen| seen.last_tile)
                .chain(self.group_tile.get())
                .max()
        }

        fn orm_activity(&self) -> Vec<OrmActivity> {
            self.activity.borrow().clone()
        }
    }

    fn golden_defaults() -> Map<String, Value> {
        serde_json::from_str::<Value>(GOLDEN)
            .ok()
            .and_then(|golden| golden.get(GOLDEN_DEFAULTS)?.as_object().cloned())
            .unwrap_or_default()
    }
}
