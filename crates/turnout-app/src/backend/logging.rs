//! Logging: leveled lines on stderr, the log tail kept for problem reports, and
//! Sentry's layers. `error!` becomes a Sentry issue, info and above become
//! structured logs and breadcrumbs (the trail before a crash). Noisy
//! dependencies reach Sentry logs only at error and never become issues. The
//! Sentry layers do nothing until a client is bound, and stay inert when crash
//! reporting is off. `RUST_LOG` overrides the default level (info).

use sentry::integrations::tracing::{BreadcrumbLayer, ErrorLayer, LogLayer};
use tracing::Level;
use tracing_subscriber::prelude::*;
use turnout_backend::log_tail;
use turnout_backend::tile_server::LAYER_HEALTH_TARGET;

/// The level logged when `RUST_LOG` isn't set.
const DEFAULT_FILTER: &str = "info";

/// Dependency log targets whose events are transient or benign noise (ORM tile
/// fetch failures, the absent optional Vulkan validation layer) rather than
/// bugs. They become breadcrumbs, context on a real crash, instead of an issue
/// per line, which would bury real panics and use up the quota.
const NOISY_LOG_TARGETS: &[&str] = &["maplibre_native"];

// GPUI's log_err derives a module name only for paths containing `crates/`.
// A registry build can therefore send this record with an empty target.
fn closed_window_message(message: &str) -> bool {
    message
        .strip_prefix("handling active status change for window WindowId(")
        .and_then(|tail| tail.strip_suffix("): window not found"))
        .and_then(|key| key.split_once('v'))
        .is_some_and(|(index, generation)| {
            index.parse::<u32>().is_ok() && generation.parse::<u32>().is_ok()
        })
}

struct MessageMatches(fn(&str) -> bool, bool);

impl tracing::field::Visit for MessageMatches {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == "message" {
            self.1 = (self.0)(value);
        }
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.1 = (self.0)(&format!("{value:?}"));
        }
    }
}

/// The name of the field `tracing-log` keeps a `log` record's real target in.
const LOG_TARGET_FIELD: &str = "log.target";

/// Installs the global subscriber. Call once, first thing in `main`.
pub fn init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(DEFAULT_FILTER));
    tracing_subscriber::registry()
        .with(filter)
        .with(TileCameraFilter)
        .with(tracing_subscriber::fmt::layer())
        .with(log_tail::LogTailLayer)
        .with(
            ErrorWithLogTail(ErrorLayer::new()).with_filter(SentryFilter {
                level: Level::ERROR,
                noisy_level: None,
            }),
        )
        .with(LogLayer::new().with_filter(SentryFilter {
            level: Level::INFO,
            noisy_level: Some(Level::ERROR),
        }))
        .with(BreadcrumbLayer::new().with_filter(SentryFilter {
            level: Level::INFO,
            noisy_level: Some(Level::INFO),
        }))
        .init();
}

/// `MapLibre` reports each intentionally cropped tile at high zoom. Drop only
/// that warning, before stderr, diagnostic attachments and breadcrumbs.
struct TileCameraFilter;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for TileCameraFilter {
    fn event_enabled(
        &self,
        event: &tracing::Event<'_>,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        const BRIDGE: &str = "maplibre_native::bridge";
        let meta = event.metadata();
        if *meta.level() != Level::WARN || !matches!(meta.target(), "log" | BRIDGE) {
            return true;
        }
        let mut fields = LogTargetVisitor(None);
        event.record(&mut fields);
        if fields.0.as_deref().unwrap_or(meta.target()) != BRIDGE {
            return true;
        }
        let mut camera = MessageMatches(tile_camera_message, false);
        event.record(&mut camera);
        !camera.1
    }
}

fn tile_camera_message(message: &str) -> bool {
    message.contains("Provided camera options returned ")
        && message.ends_with(" is taken in Tile mode.")
}

fn is_noisy_target(target: &str) -> bool {
    NOISY_LOG_TARGETS
        .iter()
        .any(|prefix| target.starts_with(prefix))
}

/// Pulls the real target out of a `log`-crate record. These reach `tracing`
/// through `tracing-log`, which gives the event the generic target `log` and
/// keeps the real one (such as `maplibre_native::bridge`) in a `log.target`
/// field, so a check on the metadata target alone never matches them.
struct LogTargetVisitor(Option<String>);

impl tracing::field::Visit for LogTargetVisitor {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        if field.name() == LOG_TARGET_FIELD {
            self.0 = Some(value.to_owned());
        }
    }

    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}

/// Where a `tracing` event goes in Sentry, by level, with
/// [`NOISY_LOG_TARGETS`] held to a stricter level. Per-layer filters only see
/// `Metadata` in `enabled`, whose target is `log` for bridged records, so the
/// target check runs in `event_enabled`, which sees the fields.
struct SentryFilter {
    /// The least severe level sent.
    level: Level,
    /// The least severe level sent for a noisy target, or `None` for none.
    noisy_level: Option<Level>,
}

impl<S> tracing_subscriber::layer::Filter<S> for SentryFilter {
    fn enabled(
        &self,
        meta: &tracing::Metadata<'_>,
        _: &tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        // Only the first warning for a layer problem goes to Sentry. Keep
        // summaries and recoveries on stderr and in the diagnostic tail.
        meta.is_event()
            && *meta.level() <= self.level
            && !(meta.target() == LAYER_HEALTH_TARGET && *meta.level() == Level::INFO)
    }

    fn event_enabled(
        &self,
        event: &tracing::Event<'_>,
        _: &tracing_subscriber::layer::Context<'_, S>,
    ) -> bool {
        let mut visitor = LogTargetVisitor(None);
        event.record(&mut visitor);
        let target = visitor
            .0
            .as_deref()
            .unwrap_or_else(|| event.metadata().target());
        if self.noisy_level.is_none() && matches!(target, "" | "gpui::window") {
            let mut closed = MessageMatches(closed_window_message, false);
            event.record(&mut closed);
            return !closed.1;
        }
        if !is_noisy_target(target) {
            return true;
        }
        self.noisy_level
            .is_some_and(|level| *event.metadata().level() <= level)
    }
}

/// Sentry's error layer with the log tail attached to each event it captures.
struct ErrorWithLogTail(ErrorLayer);

impl<S> tracing_subscriber::Layer<S> for ErrorWithLogTail
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(&self, event: &tracing::Event<'_>, ctx: tracing_subscriber::layer::Context<'_, S>) {
        sentry::with_scope(
            |scope| scope.add_attachment(log_tail::attachment()),
            || self.0.on_event(event, ctx),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_window_is_a_breadcrumb_but_other_gpui_errors_are_issues() {
        let events = sentry::test::with_captured_events(|| {
            let subscriber = tracing_subscriber::registry()
                .with(ErrorLayer::new().with_filter(SentryFilter {
                    level: Level::ERROR,
                    noisy_level: None,
                }))
                .with(BreadcrumbLayer::new());
            tracing::subscriber::with_default(subscriber, || {
                let id = gpui::WindowId::from(1_u64);
                tracing::error!(target: "log", { log.target = "" }, "handling active status change for window {id:?}: window not found");
                tracing::error!(target: "gpui::window", "handling active status change for window {id:?}: window not found");
                tracing::error!(target: "gpui::window", "handling active status change for window {id:?}: renderer failed");
                tracing::error!(target: "gpui::window", "painting window {id:?}: window not found");
            });
        });
        assert_eq!(events.len(), 2);
        let crumbs = &events[0].breadcrumbs.values;
        assert_eq!(crumbs.len(), 2);
        assert!(
            crumbs
                .iter()
                .all(|crumb| crumb.message.as_deref().is_some_and(closed_window_message))
        );
    }

    #[test]
    fn only_the_initial_layer_warning_reaches_sentry() {
        use sentry::protocol::{EnvelopeItem, ItemContainer};

        let envelopes = sentry::test::with_captured_envelopes(|| {
            let subscriber = tracing_subscriber::registry()
                .with(LogLayer::new().with_filter(SentryFilter {
                    level: Level::INFO,
                    noisy_level: Some(Level::ERROR),
                }))
                .with(BreadcrumbLayer::new().with_filter(SentryFilter {
                    level: Level::INFO,
                    noisy_level: Some(Level::INFO),
                }));
            tracing::subscriber::with_default(subscriber, || {
                tracing::warn!(target: LAYER_HEALTH_TARGET, "Apple: Forbidden");
                tracing::info!(target: LAYER_HEALTH_TARGET, "Apple: 24 failures so far: Forbidden");
                tracing::info!(target: LAYER_HEALTH_TARGET, "Apple recovered after 24 failures");
                // Inspect the breadcrumbs attached to a subsequent report.
                sentry::capture_message("Map report", sentry::Level::Info);
            });
        });
        let mut logs = Vec::new();
        let mut crumbs = Vec::new();
        for item in envelopes.iter().flat_map(|envelope| envelope.items()) {
            match item {
                EnvelopeItem::ItemContainer(ItemContainer::Logs(items)) => {
                    logs.extend(items.iter().map(|log| log.body.as_str()));
                }
                EnvelopeItem::Event(event) => {
                    crumbs.extend(
                        event
                            .breadcrumbs
                            .iter()
                            .map(|crumb| crumb.message.as_deref()),
                    );
                }
                _ => (),
            }
        }
        assert_eq!(logs, ["Apple: Forbidden"]);
        assert_eq!(crumbs, [Some("Apple: Forbidden")]);
    }

    #[test]
    fn noisy_targets_match_by_prefix() {
        assert!(is_noisy_target("maplibre_native::bridge"));
        assert!(is_noisy_target("maplibre_native"));
    }

    #[test]
    fn our_own_and_unknown_targets_are_not_noise() {
        assert!(!is_noisy_target("turnout_backend::orm_tiles"));
        assert!(!is_noisy_target("turnout_tauri::updater"));
        assert!(!is_noisy_target("turnout_core"));
        assert!(!is_noisy_target("log"));
        assert!(!is_noisy_target("reqwest"));
    }

    #[test]
    fn tile_camera_noise_is_filtered_before_log_layers() {
        let events = sentry::test::with_captured_events(|| {
            let subscriber = tracing_subscriber::registry()
                .with(TileCameraFilter)
                .with(BreadcrumbLayer::new());
            tracing::subscriber::with_default(subscriber, || {
                const MESSAGE: &str = "General (code=-1) Provided camera options returned 4 tiles, only 19/277804/152512=>19 is taken in Tile mode.";
                tracing::warn!(target: "log", { log.target = "maplibre_native::bridge" }, "{MESSAGE}");
                tracing::warn!(target: "maplibre_native::bridge", "{MESSAGE}");
                tracing::warn!(target: "maplibre_native::bridge", "tile failed");
                tracing::warn!(target: "turnout", "{MESSAGE}");
                sentry::capture_message("Report", sentry::Level::Info);
            });
        });
        assert_eq!(events[0].breadcrumbs.values.len(), 2);
        assert_eq!(
            events[0].breadcrumbs.values[0].message.as_deref(),
            Some("tile failed")
        );
    }
}
