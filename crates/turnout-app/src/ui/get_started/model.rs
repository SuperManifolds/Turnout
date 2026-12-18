//! Get started as plain values: the steps in order, where the guide opens on
//! startup, and what the live check under step 3 says. No GPUI.

use std::time::{Duration, SystemTime};

use super::copy;
use super::seam::Progress;
use crate::ui::rail::OrmActivity;
use crate::ui::rail::model::{LinkRow, RECENT};

/// How long the live check waits for NIMBY Rails before it lists what to
/// check.
pub const CHECK_PATIENCE: Duration = Duration::from_mins(2);

/// One step of the guide, in order. The welcome is step 0 and has no number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum GetStartedStep {
    #[default]
    Welcome,
    PickView,
    CopyLink,
    AddInNimby,
    KeepRunning,
    Report,
}

impl GetStartedStep {
    /// Every step, in order.
    pub const ALL: [Self; 6] = [
        Self::Welcome,
        Self::PickView,
        Self::CopyLink,
        Self::AddInNimby,
        Self::KeepRunning,
        Self::Report,
    ];

    /// The step's place, as saved in `onboarding_v3`.
    #[must_use]
    pub fn index(self) -> u8 {
        match self {
            Self::Welcome => 0,
            Self::PickView => 1,
            Self::CopyLink => 2,
            Self::AddInNimby => 3,
            Self::KeepRunning => 4,
            Self::Report => 5,
        }
    }

    /// The step saved as `index`. Anything past the last step is the last.
    #[must_use]
    pub fn from_index(index: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|step| step.index() == index)
            .unwrap_or(Self::Report)
    }

    /// The step after this one, or `None` after the last.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        Self::ALL.into_iter().find(|step| *step > self)
    }

    /// The numbered steps after the welcome.
    pub fn numbered() -> impl Iterator<Item = Self> {
        Self::ALL.into_iter().skip(1)
    }
}

/// A folded step's marker and summary come from the same evidence. Advancing
/// past the copy or live check alone doesn't complete it.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum StepOutcome {
    Done(String),
    Skipped(&'static str),
}

impl StepOutcome {
    pub(super) fn copied(name: Option<&str>) -> Self {
        match name {
            Some(name) => Self::Done(format!("“{name}”")),
            None => Self::Skipped(copy::SKIPPED),
        }
    }

    pub(super) fn checked(check: LinkCheck) -> Self {
        if check.tiles_requested() {
            Self::Done(copy::ADD_DONE.into())
        } else {
            Self::Skipped(copy::ADD_NOT_SEEN)
        }
    }
}

/// What the sidebar shows for Get started when Turnout starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opening {
    /// The guide, in place of the sidebar, at its saved step.
    Guide(GetStartedStep),
    /// The banner that tells an existing user about the new look.
    Banner,
    /// Nothing: the guide was finished or dismissed.
    Nothing,
}

/// Where Get started opens. A first run gets the guide, resumed at its saved
/// step. An install used before gets the banner once instead.
#[must_use]
pub fn opening(progress: Progress, existing_user: bool, banner_dismissed: bool) -> Opening {
    if progress.done {
        return Opening::Nothing;
    }
    if progress.step > 0 || !existing_user {
        return Opening::Guide(GetStartedStep::from_index(progress.step));
    }
    if banner_dismissed {
        Opening::Nothing
    } else {
        Opening::Banner
    }
}

/// What the live check under step 3 has seen of NIMBY Rails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkCheck {
    /// Nothing yet, within [`CHECK_PATIENCE`].
    Waiting,
    /// The link's `TileJSON` was read, no tiles yet.
    Opened,
    /// NIMBY Rails asked for tiles.
    Loading,
    /// Nothing after [`CHECK_PATIENCE`].
    NothingYet,
    /// NIMBY Rails asked for tiles and the latest failed.
    Failing,
}

impl LinkCheck {
    /// Whether NIMBY Rails asked for tiles, so the guide can move on.
    #[must_use]
    pub fn tiles_requested(self) -> bool {
        matches!(self, Self::Loading | Self::Failing)
    }
}

/// The check for what NIMBY Rails fetched through the link, `activity`.
/// `waited` is whether [`CHECK_PATIENCE`] has passed since the step opened.
#[must_use]
pub fn link_check(activity: Option<&OrmActivity>, waited: bool) -> LinkCheck {
    let Some(activity) = activity else {
        return if waited {
            LinkCheck::NothingYet
        } else {
            LinkCheck::Waiting
        };
    };
    if activity.last_tile.is_some() {
        return if activity.last_failed {
            LinkCheck::Failing
        } else {
            LinkCheck::Loading
        };
    }
    if activity.last_tilejson.is_some() {
        LinkCheck::Opened
    } else if waited {
        LinkCheck::NothingYet
    } else {
        LinkCheck::Waiting
    }
}

/// What NIMBY Rails fetched through the link at `url`, from the rail
/// overlay's rows. With no link, any link NIMBY Rails used counts.
#[must_use]
pub fn activity_for<'a>(rows: &'a [LinkRow], url: Option<&str>) -> Option<&'a OrmActivity> {
    match url {
        Some(url) => rows
            .iter()
            .find(|row| row.url.as_deref() == Some(url))
            .and_then(|row| row.activity.as_ref()),
        None => rows
            .iter()
            .filter_map(|row| row.activity.as_ref())
            .max_by_key(|activity| activity.last_tile.or(activity.last_tilejson)),
    }
}

/// Whether NIMBY Rails loaded tiles within [`RECENT`] of `now`,
/// so quitting Turnout would take its maps away mid-game.
#[must_use]
pub fn nimby_recently_active(last_tile: Option<SystemTime>, now: SystemTime) -> bool {
    last_tile.is_some_and(|at| now.duration_since(at).unwrap_or_default() <= RECENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::rail::model::LinkKind;

    fn seen(tilejson: bool, tile: bool, failed: bool) -> OrmActivity {
        let now = SystemTime::now();
        OrmActivity {
            query: Some("tracks=speed".to_owned()),
            view: "orm".to_owned(),
            last_tilejson: tilejson.then_some(now),
            last_tile: tile.then_some(now),
            last_failed: failed,
        }
    }

    fn row(url: &str, activity: Option<OrmActivity>) -> LinkRow {
        LinkRow {
            name: "ORM Speed".to_owned(),
            detail: "Speed".to_owned(),
            url: Some(url.to_owned()),
            kind: LinkKind::Copied,
            activity,
        }
    }

    #[test]
    fn steps_round_trip_through_their_saved_index() {
        for step in GetStartedStep::ALL {
            assert_eq!(GetStartedStep::from_index(step.index()), step);
        }
        assert_eq!(GetStartedStep::from_index(200), GetStartedStep::Report);
        assert_eq!(
            GetStartedStep::Welcome.next(),
            Some(GetStartedStep::PickView)
        );
        assert_eq!(GetStartedStep::Report.next(), None);
        assert_eq!(GetStartedStep::numbered().count(), 5);
    }

    #[test]
    fn a_first_run_opens_the_guide_and_an_old_install_gets_the_banner_once() {
        let fresh = Progress::default();
        assert_eq!(
            opening(fresh, false, false),
            Opening::Guide(GetStartedStep::Welcome)
        );
        let midway = Progress {
            done: false,
            step: 3,
        };
        assert_eq!(
            opening(midway, false, false),
            Opening::Guide(GetStartedStep::AddInNimby)
        );
        assert_eq!(opening(fresh, true, false), Opening::Banner);
        assert_eq!(opening(fresh, true, true), Opening::Nothing);
        let done = Progress {
            done: true,
            step: 5,
        };
        assert_eq!(opening(done, false, false), Opening::Nothing);
        assert_eq!(opening(done, true, false), Opening::Nothing);
    }

    #[test]
    fn the_live_check_reports_only_what_it_saw() {
        assert_eq!(link_check(None, false), LinkCheck::Waiting);
        assert_eq!(link_check(None, true), LinkCheck::NothingYet);
        let opened = seen(true, false, false);
        assert_eq!(link_check(Some(&opened), true), LinkCheck::Opened);
        let loading = seen(true, true, false);
        assert_eq!(link_check(Some(&loading), false), LinkCheck::Loading);
        let failing = seen(false, true, true);
        assert_eq!(link_check(Some(&failing), false), LinkCheck::Failing);
        assert!(LinkCheck::Failing.tiles_requested());
        assert!(!LinkCheck::Opened.tiles_requested());
    }

    #[test]
    fn opening_a_link_without_requesting_tiles_does_not_complete_the_check() {
        assert_eq!(
            StepOutcome::checked(LinkCheck::Opened),
            StepOutcome::Skipped(copy::ADD_NOT_SEEN)
        );
        assert_eq!(
            StepOutcome::checked(LinkCheck::Loading),
            StepOutcome::Done(copy::ADD_DONE.into())
        );
    }

    #[test]
    fn the_check_follows_the_copied_link() {
        let rows = [
            row("http://a", Some(seen(true, false, false))),
            row("http://b", None),
        ];
        assert!(activity_for(&rows, Some("http://b")).is_none());
        assert!(activity_for(&rows, Some("http://a")).is_some());
        assert!(activity_for(&rows, None).is_some());
    }

    #[test]
    fn quitting_is_questioned_only_after_recent_tiles() {
        let now = SystemTime::now();
        assert!(nimby_recently_active(
            Some(now - Duration::from_mins(3)),
            now
        ));
        assert!(!nimby_recently_active(
            Some(now - Duration::from_mins(30)),
            now
        ));
        assert!(!nimby_recently_active(None, now));
    }
}
