//! The rail overlay panel's seam on the facade.

use serde_json::{Map, Value};
use turnout_app::ui::rail::{OrmActivity, OrmLink, RailBackend};
use turnout_backend::activity::{Outcome, SourceActivity, SourceKey};

use super::Facade;

impl RailBackend for Facade {
    fn orm_options(&self) -> Map<String, Value> {
        turnout_backend::Backend::orm_options(self)
    }

    fn set_orm_options(&self, options: Map<String, Value>) -> Result<(), String> {
        turnout_backend::Backend::set_orm_options(self, options).map_err(|e| e.to_string())
    }

    fn orm_query(&self) -> Option<String> {
        turnout_backend::Backend::orm_query(self)
    }

    fn orm_unavailable(&self) -> Option<String> {
        self.orm_health().disabled_reason
    }

    fn copy_orm_link(&self, name: String) -> Result<OrmLink, String> {
        turnout_backend::Backend::copy_orm_link(self, name)
            .map(link)
            .map_err(|e| e.to_string())
    }

    fn orm_links(&self) -> Vec<OrmLink> {
        turnout_backend::Backend::orm_links(self)
            .into_iter()
            .map(link)
            .collect()
    }

    fn last_tile(&self) -> Option<std::time::SystemTime> {
        self.nimby_activity()
            .iter()
            .filter_map(|seen| seen.last_tile)
            .max()
    }

    fn orm_activity(&self) -> Vec<OrmActivity> {
        self.nimby_activity()
            .into_iter()
            .filter_map(orm_activity)
            .collect()
    }
}

fn link(link: turnout_settings::OrmLink) -> OrmLink {
    OrmLink {
        name: link.name,
        query: link.query,
        copied_at: link.copied_at,
    }
}

/// An ORM link's activity in the panel's terms, `None` for a group server.
fn orm_activity(activity: SourceActivity) -> Option<OrmActivity> {
    let SourceKey::Orm { query, view } = activity.source else {
        return None;
    };
    Some(OrmActivity {
        query,
        view,
        last_tilejson: activity.last_tilejson,
        last_tile: activity.last_tile,
        last_failed: matches!(
            activity.last_outcome,
            Some(Outcome::Failed | Outcome::TimedOut)
        ),
    })
}
