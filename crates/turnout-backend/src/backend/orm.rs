//! The ORM overlay: its options, its health and the links copied for NIMBY Rails.

use serde_json::{Map, Value};
use turnout_settings::OrmLink;

use crate::error::{CommandError, CommandResult};
use crate::orm_tiles::OrmHandle;

use super::{Backend, OrmHealth};

impl Backend {
    /// The ORM server, or why it isn't running.
    fn orm(&self) -> CommandResult<&OrmHandle> {
        self.inner.orm.as_ref().ok_or_else(|| {
            let reason = self.orm_health().disabled_reason;
            CommandError::Server(reason.unwrap_or_else(|| "ORM tile server not started".into()))
        })
    }

    /// The ORM overlay's state: why it can't render, if it can't.
    #[must_use]
    pub fn orm_health(&self) -> OrmHealth {
        self.inner.orm_health()
    }

    /// The ORM server's port, `None` when it isn't running.
    #[must_use]
    pub fn orm_port(&self) -> Option<u16> {
        self.inner.orm.as_ref().map(OrmHandle::port)
    }

    /// Tells the ORM server whether the preview's window has focus, so it
    /// keeps a renderer ready for the preview's tiles while it has.
    pub fn set_preview_focused(&self, focused: bool) {
        if let Some(orm) = &self.inner.orm {
            orm.set_preview_focused(focused);
        }
    }

    /// The current ORM option values. The stored ones while the server isn't
    /// running.
    #[must_use]
    pub fn orm_options(&self) -> Map<String, Value> {
        match &self.inner.orm {
            Some(orm) => orm.orm_options(),
            None => turnout_settings::orm_options(&self.inner.store),
        }
    }

    /// Sets ORM display options and saves them. The renderers rebuild once
    /// against the new values.
    pub fn set_orm_options(&self, options: Map<String, Value>) -> CommandResult<()> {
        let orm = self.orm()?;
        orm.set_orm_options(options);
        Ok(turnout_settings::set_orm_options(
            &self.inner.store,
            &orm.orm_options(),
        )?)
    }

    /// The canonical query for the current options, which is what a link
    /// copied now freezes and what the preview map requests.
    #[must_use]
    pub fn orm_query(&self) -> Option<String> {
        self.inner.orm.as_ref().map(OrmHandle::query)
    }

    /// The `TileJSON` URL for the current options.
    #[must_use]
    pub fn orm_tilejson_url(&self) -> Option<String> {
        self.inner.orm.as_ref().map(OrmHandle::tilejson_url)
    }

    /// Freezes the current options into a named link for NIMBY Rails and keeps
    /// it in the copied links (replacing one with the same options).
    pub fn copy_orm_link(&self, name: String) -> CommandResult<OrmLink> {
        let link = OrmLink {
            name,
            query: self.orm()?.query(),
            copied_at: turnout_settings::utc_now_rfc3339(),
        };
        turnout_settings::add_orm_link(&self.inner.store, &link)?;
        Ok(link)
    }

    /// The copied links, oldest first.
    #[must_use]
    pub fn orm_links(&self) -> Vec<OrmLink> {
        turnout_settings::orm_links(&self.inner.store)
    }

    /// The `TileJSON` URL a copied link points NIMBY Rails at.
    #[must_use]
    pub fn orm_link_url(&self, link: &OrmLink) -> Option<String> {
        self.inner.orm.as_ref().map(|orm| orm.link_url(&link.query))
    }

    /// Renames the copied link with `query`. `false` when there is none.
    pub fn rename_orm_link(&self, query: &str, name: &str) -> CommandResult<bool> {
        Ok(turnout_settings::rename_orm_link(
            &self.inner.store,
            query,
            name,
        )?)
    }

    /// Forgets the copied link with `query`. `false` when there is none.
    pub fn forget_orm_link(&self, query: &str) -> CommandResult<bool> {
        Ok(turnout_settings::forget_orm_link(&self.inner.store, query)?)
    }
}
