//! What NIMBY Rails fetched from each server, for the UI's "is NIMBY Rails
//! using this link" status. The servers don't record it yet, so the backend's
//! `nimby_activity` returns no entries; the recording lands with the tile and
//! ORM behaviour changes.

use std::time::SystemTime;

/// The source a request was for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SourceKey {
    /// The ORM overlay: its canonical query (`None` for a link that follows
    /// the app's options) and its view (`orm`, or a legacy view like `speed`).
    Orm { query: Option<String>, view: String },
    /// An overlay group's server.
    Group { id: u32 },
}

/// What a request asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestKind {
    TileJson,
    Tile,
}

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Failed,
    TimedOut,
    /// The ORM queue dropped it (HTTP 204), so the client asks again.
    Evicted,
}

/// One source's recent requests from NIMBY Rails (preview requests excluded).
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct SourceActivity {
    pub source: SourceKey,
    pub last_tilejson: Option<SystemTime>,
    pub last_tile: Option<SystemTime>,
    pub last_outcome: Option<Outcome>,
    pub failed_tiles: u32,
}
