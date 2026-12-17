// Portions copied from tauri-plugin-updater 2.14.1 (src/updater.rs):
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::collections::BTreeMap;

use reqwest::Url;
use semver::Version;
use serde::Deserialize;

use crate::error::{Error, Result};
use crate::target::Target;

/// One release as announced by `latest.json` (the tauri-plugin-updater static format).
#[derive(Clone, Debug)]
pub struct Manifest {
    pub version: Version,
    pub notes: Option<String>,
    /// RFC 3339 date, checked for its shape and kept as text.
    pub pub_date: Option<String>,
    pub platforms: BTreeMap<String, PlatformEntry>,
}

/// The artifact for one platform key.
#[derive(Clone, Debug, Deserialize)]
pub struct PlatformEntry {
    #[serde(deserialize_with = "deserialize_url")]
    pub url: Url,
    /// Base64 of the whole minisign `.sig` file.
    pub signature: String,
}

#[derive(Deserialize)]
struct RawManifest {
    #[serde(alias = "name")]
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
    platforms: BTreeMap<String, PlatformEntry>,
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let raw: RawManifest = serde_json::from_slice(bytes)?;
        if let Some(date) = &raw.pub_date
            && !is_rfc3339(date)
        {
            return Err(Error::PubDate(date.clone()));
        }
        Ok(Self {
            version: parse_version(&raw.version)?,
            notes: raw.notes,
            pub_date: raw.pub_date,
            platforms: raw.platforms,
        })
    }

    /// The entry for `target`, trying [`Target::keys`] in order.
    pub fn select(&self, target: &Target) -> Result<(&str, &PlatformEntry)> {
        let tried = target.keys();
        tried
            .iter()
            .find_map(|key| self.platforms.get_key_value(key.as_str()))
            .map(|(key, entry)| (key.as_str(), entry))
            .ok_or(Error::TargetNotFound { tried })
    }
}

fn deserialize_url<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Url, D::Error> {
    let text = String::deserialize(deserializer)?;
    Url::parse(&text).map_err(serde::de::Error::custom)
}

/// Parses a version as tauri-plugin-updater does, with any leading `v` removed.
pub(crate) fn parse_version(text: &str) -> Result<Version> {
    Ok(Version::parse(text.trim_start_matches('v'))?)
}

/// Whether `text` is an RFC 3339 date-time: `YYYY-MM-DDTHH:MM:SS`, optional fraction,
/// then `Z` or a `+HH:MM`/`-HH:MM` offset.
fn is_rfc3339(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 20 || !text.is_ascii() {
        return false;
    }
    let (date_time, zone) = bytes.split_at(19);
    let shape_ok = date_time.iter().enumerate().all(|(i, &b)| match i {
        4 | 7 => b == b'-',
        10 => b == b'T' || b == b't' || b == b' ',
        13 | 16 => b == b':',
        _ => b.is_ascii_digit(),
    });
    if !shape_ok || !fields_in_range(&text[..19]) {
        return false;
    }
    let zone = match zone.strip_prefix(b".") {
        Some(rest) => {
            let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 {
                return false;
            }
            &rest[digits..]
        }
        None => zone,
    };
    match zone {
        b"Z" | b"z" => true,
        [b'+' | b'-', h1, h2, b':', m1, m2] => {
            [h1, h2, m1, m2].iter().all(|b| b.is_ascii_digit())
                && two_digits(*h1, *h2) < 24
                && two_digits(*m1, *m2) < 60
        }
        _ => false,
    }
}

fn fields_in_range(date_time: &str) -> bool {
    let field = |range: std::ops::Range<usize>| date_time[range].parse::<u32>().unwrap_or(u32::MAX);
    (1..=12).contains(&field(5..7))
        && (1..=31).contains(&field(8..10))
        && field(11..13) < 24
        && field(14..16) < 60
        && field(17..19) <= 60
}

fn two_digits(tens: u8, ones: u8) -> u8 {
    (tens - b'0') * 10 + (ones - b'0')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::BundleKind;
    use crate::test_support::fixture;

    fn target(os: &'static str, arch: &'static str, bundle: BundleKind) -> Target {
        Target { os, arch, bundle }
    }

    #[test]
    fn parses_the_v0_8_0_manifest() {
        let manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        assert_eq!(manifest.version, Version::new(0, 8, 0));
        assert_eq!(manifest.notes.as_deref(), Some(""));
        assert_eq!(
            manifest.pub_date.as_deref(),
            Some("2026-12-05T18:33:14.909Z")
        );
        assert_eq!(manifest.platforms.len(), 15);
    }

    #[test]
    fn every_bundle_of_v0_8_0_selects_its_own_key() {
        let manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        let cases = [
            (
                target("darwin", "aarch64", BundleKind::App),
                "darwin-aarch64-app",
                "Turnout_aarch64.app.tar.gz",
            ),
            (
                target("darwin", "x86_64", BundleKind::App),
                "darwin-x86_64-app",
                "Turnout_x64.app.tar.gz",
            ),
            (
                target("windows", "x86_64", BundleKind::Nsis),
                "windows-x86_64-nsis",
                "Turnout_x64_setup.exe",
            ),
            (
                target("windows", "x86_64", BundleKind::Msi),
                "windows-x86_64-msi",
                "Turnout_x64.msi",
            ),
            (
                target("linux", "x86_64", BundleKind::AppImage),
                "linux-x86_64-appimage",
                "Turnout_amd64.AppImage",
            ),
            (
                target("linux", "aarch64", BundleKind::Deb),
                "linux-aarch64-deb",
                "Turnout_arm64.deb",
            ),
            (
                target("linux", "x86_64", BundleKind::Rpm),
                "linux-x86_64-rpm",
                "Turnout_x86_64.rpm",
            ),
        ];
        for (target, key, file) in cases {
            let (selected, entry) = manifest.select(&target).expect("selects");
            assert_eq!(selected, key);
            assert!(entry.url.as_str().ends_with(file), "{key}: {}", entry.url);
        }
    }

    #[test]
    fn falls_back_to_the_bare_key() {
        let mut manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        manifest.platforms.remove("windows-x86_64-nsis");
        let (key, _) = manifest
            .select(&target("windows", "x86_64", BundleKind::Nsis))
            .expect("selects");
        assert_eq!(key, "windows-x86_64");
    }

    #[test]
    fn reports_every_key_it_tried() {
        let manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        let err = manifest
            .select(&target("linux", "riscv64", BundleKind::Deb))
            .expect_err("no riscv64 build");
        assert!(
            matches!(&err, Error::TargetNotFound { tried } if tried == &["linux-riscv64-deb", "linux-riscv64"]),
            "{err}"
        );
    }

    #[test]
    fn accepts_the_name_alias_and_a_v_prefix() {
        let manifest = Manifest::parse(br#"{"name":"v1.2.3","platforms":{}}"#).expect("parses");
        assert_eq!(manifest.version, Version::new(1, 2, 3));
        assert_eq!(manifest.pub_date, None);
    }

    #[test]
    fn accepts_rfc3339_dates() {
        for date in [
            "2026-12-05T18:33:14Z",
            "2026-12-05T18:33:14.909Z",
            "2026-12-05t18:33:14.123456789z",
            "2026-12-05T18:33:14+01:00",
            "2026-12-05T18:33:14.5-09:30",
        ] {
            let json = format!(r#"{{"version":"1.0.0","pub_date":"{date}","platforms":{{}}}}"#);
            assert!(Manifest::parse(json.as_bytes()).is_ok(), "{date}");
        }
    }

    #[test]
    fn rejects_an_invalid_pub_date() {
        for date in [
            "",
            "2026-12-05",
            "2026-12-05T18:33:14",
            "2026-13-05T18:33:14Z",
            "2026-12-05T25:33:14Z",
            "2026-12-05T18:33:14.Z",
            "2026-12-05T18:33:14+0100",
            "05/12/2026 18:33",
        ] {
            let json = format!(r#"{{"version":"1.0.0","pub_date":"{date}","platforms":{{}}}}"#);
            assert!(
                matches!(Manifest::parse(json.as_bytes()), Err(Error::PubDate(_))),
                "{date}"
            );
        }
    }

    #[test]
    fn rejects_a_manifest_without_platforms_or_version() {
        assert!(matches!(
            Manifest::parse(
                br#"{"version":"1.0.0","url":"https://example.com/a","signature":"x"}"#
            ),
            Err(Error::Manifest(_))
        ));
        assert!(matches!(
            Manifest::parse(br#"{"platforms":{}}"#),
            Err(Error::Manifest(_))
        ));
        assert!(matches!(
            Manifest::parse(br#"{"version":"one","platforms":{}}"#),
            Err(Error::Version(_))
        ));
        assert!(matches!(
            Manifest::parse(b"not json"),
            Err(Error::Manifest(_))
        ));
    }
}
