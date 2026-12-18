//! The rail overlay's state for the panel: the current options, the copied
//! links and what NIMBY Rails fetched, read through the [`RailBackend`] seam.

use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gpui_kit::{ClipboardItem, Context, Task};
use serde_json::{Map, Value};

use super::model::{self, LinkRow, LinkStatus};
use super::seam::{OrmActivity, OrmLink, RailBackend};

/// How often the links' NIMBY Rails status is re-read, so "3 min ago" stays
/// true while nothing else changes.
const REFRESH_EVERY: Duration = Duration::from_secs(30);

/// The app-wide rail overlay state every rail panel renders.
pub struct RailState {
    backend: Rc<dyn RailBackend>,
    options: Map<String, Value>,
    links: Vec<OrmLink>,
    activity: Vec<OrmActivity>,
    unavailable: Option<String>,
    preview_visible: bool,
    copied: Option<OrmLink>,
    error: Option<String>,
    /// Each row's NIMBY Rails status as of the last refresh, whose "3 min ago"
    /// changes with time alone.
    statuses: Vec<LinkStatus>,
    pub(super) summary: LinkStatus,
    _refresh: Task<()>,
}

impl RailState {
    pub fn new(backend: Rc<dyn RailBackend>, cx: &mut Context<Self>) -> Self {
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH_EVERY).await;
                if this.update(cx, RailState::refresh).is_err() {
                    break;
                }
            }
        });
        let mut state = Self {
            summary: model::nimby_summary(&[], None, SystemTime::now()),
            options: backend.orm_options(),
            links: backend.orm_links(),
            activity: backend.orm_activity(),
            unavailable: backend.orm_unavailable(),
            preview_visible: true,
            backend,
            copied: None,
            error: None,
            statuses: Vec::new(),
            _refresh: refresh,
        };
        (state.statuses, state.summary) = state.statuses(SystemTime::now());
        state
    }

    /// Visibility is local to the preview. It never enters a NIMBY link.
    #[must_use]
    pub fn preview_visible(&self) -> bool {
        self.preview_visible
    }

    pub(super) fn set_preview_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.preview_visible = visible;
        cx.notify();
    }

    /// The current option values.
    #[must_use]
    pub fn options(&self) -> &Map<String, Value> {
        &self.options
    }

    /// Why the rail overlay can't draw, if it can't.
    #[must_use]
    pub fn unavailable(&self) -> Option<&str> {
        self.unavailable.as_deref()
    }

    /// The link copied last in this run.
    #[must_use]
    pub fn copied(&self) -> Option<&OrmLink> {
        self.copied.as_ref()
    }

    /// The last failure to apply options or copy a link.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The name and URL a link copied now would get, or `None` while the
    /// server isn't running.
    #[must_use]
    pub fn next_link(&self) -> Option<(String, String)> {
        let query = self.backend.orm_query()?;
        let name = model::link_name(&self.options, Some(&query), &self.links);
        Some((name, model::link_url(&query)))
    }

    /// The rows of "Links you've copied".
    #[must_use]
    pub fn rows(&self) -> Vec<LinkRow> {
        model::link_rows(&self.links, &self.activity)
    }

    /// Applies the values in `changes` that differ from the current ones.
    pub fn apply(&mut self, changes: Map<String, Value>, cx: &mut Context<Self>) {
        let changed: Map<String, Value> = changes
            .into_iter()
            .filter(|(key, value)| self.options.get(key) != Some(value))
            .collect();
        if changed.is_empty() {
            return;
        }
        self.options.extend(changed.clone());
        self.error = self.backend.set_orm_options(changed).err();
        cx.notify();
    }

    /// Sets one option.
    pub fn set(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        self.apply(Map::from_iter([(key.to_owned(), value)]), cx);
    }

    /// Applies a preset's values.
    pub fn apply_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        self.apply(model::preset_options(preset), cx);
    }

    /// Freezes the current options into a link, records it in the copied
    /// links and puts its URL on the clipboard. Returns the URL.
    pub fn copy_link(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.unavailable.is_some() {
            return None;
        }
        let name = model::link_name(
            &self.options,
            self.backend.orm_query().as_deref(),
            &self.links,
        );
        let link = match self.backend.copy_orm_link(name) {
            Ok(link) => link,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return None;
            }
        };
        let url = model::link_url(&link.query);
        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
        self.copied = Some(link);
        self.error = None;
        self.links = self.backend.orm_links();
        cx.notify();
        Some(url)
    }

    /// Puts an already copied link's URL on the clipboard again.
    pub fn copy_again(&self, url: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
    }

    /// Re-reads the copied links, what NIMBY Rails fetched and whether the
    /// overlay can draw. It redraws only when they or a row's status text
    /// ("3 min ago") changed: an idle redraw keeps the GPU driver's memory pool
    /// (about 175 MB on macOS) for a second.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let links = self.backend.orm_links();
        let activity = self.backend.orm_activity();
        let unavailable = self.backend.orm_unavailable();
        let changed =
            links != self.links || activity != self.activity || unavailable != self.unavailable;
        self.links = links;
        self.activity = activity;
        self.unavailable = unavailable;
        let (statuses, summary) = self.statuses(SystemTime::now());
        if changed || statuses != self.statuses || summary != self.summary {
            self.summary = summary;
            self.statuses = statuses;
            cx.notify();
        }
    }

    /// Each row's NIMBY Rails status as of `now`.
    fn statuses(&self, now: SystemTime) -> (Vec<LinkStatus>, LinkStatus) {
        let rows = self.rows();
        let summary = model::nimby_summary(&rows, self.last_tile(), now);
        let statuses = rows
            .iter()
            .map(|row| model::link_status(row.activity.as_ref(), now))
            .collect();
        (statuses, summary)
    }

    pub(crate) fn last_tile(&self) -> Option<SystemTime> {
        self.backend.last_tile()
    }
}
