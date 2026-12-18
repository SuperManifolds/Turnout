//! Hooks for the release pipeline's forward-bridge test, in `test-support` builds only.
//! An installed build N, started with these variables, takes build N+1 from a loopback
//! `latest.json` signed with the run's key and installs it without the consent prompt.
//! [`turnout_updater::UpdaterConfig::with_env_overrides`] reads the endpoint and key.

/// Set to `1` to install every offered update without the prompt.
pub(super) const ACCEPT_ENV: &str = "TURNOUT_TEST_UPDATER_ACCEPT";
const ACCEPT_VALUE: &str = "1";

/// Whether [`ACCEPT_ENV`] asks for offered updates to install without the prompt.
pub(super) fn accepts_offers() -> bool {
    std::env::var_os(ACCEPT_ENV).is_some_and(|value| value == ACCEPT_VALUE)
}
