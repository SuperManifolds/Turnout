//! Turnout's backend: the tile servers NIMBY Rails reads from (overlay groups,
//! the `OpenRailwayMap` renderer, `CartoMetro`), their sources, Apple Maps token
//! refresh, crash reporting and telemetry. Nothing here depends on a UI toolkit.
//!
//! The app shell uses the [`Backend`] facade: [`Backend::start`] owns the tokio
//! runtime, opens the settings store and starts every server, and returns the
//! one [`BackendEvents`] channel the UI listens on. See the [`backend`] module
//! for the order servers start in and how `async` methods run.

pub mod activity;
pub mod apple_token;
pub mod arcgis;
pub mod backend;
mod basemap_tiles;
pub mod cartometro;
pub mod crash_reporting;
pub mod error;
pub mod gpu;
pub mod log_tail;
pub mod nimby_launch;
pub mod orm_glyphs;
pub mod orm_net;
pub mod orm_tiles;
pub mod orm_watchdog;
pub mod overlay;
pub mod process_memory;
pub mod reproject;
pub mod server_core;
pub mod store;
pub mod telemetry;
pub mod tile_server;
pub mod vulkan;
pub mod wms;
pub mod wmts;

pub use backend::{
    Backend, BackendConfig, BackendEvent, BackendEvents, Direction, LinkKind, OrmHealth, Server,
    ServerProblem, TemplateKind,
};
