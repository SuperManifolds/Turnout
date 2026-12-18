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

/// The level logged when `RUST_LOG` isn't set.
const DEFAULT_FILTER: &str = "info";

/// Dependency log targets whose events are transient or benign noise (ORM tile
/// fetch failures, the absent optional Vulkan validation layer) rather than
/// bugs. They become breadcrumbs, context on a real crash, instead of an issue
/// per line, which would bury real panics and use up the quota.
const NOISY_LOG_TARGETS: &[&str] = &["maplibre_native"];

/// The name of the field `tracing-log` keeps a `log` record's real target in.
const LOG_TARGET_FIELD: &str = "log.target";

/// Installs the global subscriber. Call once, first thing in `main`.
pub fn init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(DEFAULT_FILTER));
    tracing_subscriber::registry()
        .with(filter)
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
        meta.is_event() && *meta.level() <= self.level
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
    use super::is_noisy_target;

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
}
