// Portions copied from tauri-plugin-updater 2.14.1 (src/updater.rs):
// Copyright 2019-2023 Tauri Programme within The Commons Conservancy
// SPDX-License-Identifier: Apache-2.0 OR MIT

use base64::Engine;
use minisign_verify::{PublicKey, Signature};

use crate::error::{Error, Result};
use crate::manifest::parse_version;

/// The public key updates must be signed with.
#[derive(Clone, Debug)]
pub struct TrustedKey(PublicKey);

impl TrustedKey {
    /// Reads a key in the `tauri.conf.json` format: base64 of the whole minisign `.pub` file.
    pub fn from_tauri_base64(text: &str) -> Result<Self> {
        let decoded =
            decode_base64_text(text).ok_or(Error::Key(minisign_verify::Error::InvalidEncoding))?;
        PublicKey::decode(&decoded).map(Self).map_err(Error::Key)
    }

    pub(crate) fn public_key(&self) -> &PublicKey {
        &self.0
    }
}

/// Reads a `latest.json` signature: base64 of the whole minisign `.sig` file.
pub(crate) fn decode_signature(text: &str) -> Result<Signature> {
    let decoded = decode_base64_text(text).ok_or(Error::SignatureEncoding)?;
    Signature::decode(&decoded).map_err(Error::Signature)
}

fn decode_base64_text(text: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Checks the version an artifact was signed for against the version the manifest
/// announced. Only call this on the trusted comment of a signature that has verified:
/// before that, the comment is attacker-controlled.
///
/// The manifest itself is not signed, so this is what stops a tampered manifest from
/// pairing a new version number with an older signed release.
pub(crate) fn verify_signed_version(
    trusted_comment: &str,
    announced: &semver::Version,
    require_signed_version: bool,
) -> Result<()> {
    let Some(signed) = signed_version(trusted_comment) else {
        return if require_signed_version {
            Err(Error::MissingSignedVersion)
        } else {
            Ok(())
        };
    };
    // Compare as semver so `1.2.3` and `v1.2.3` match, and literally for a version that
    // is not semver.
    let matches = match parse_version(signed) {
        Ok(signed) => &signed == announced,
        Err(_) => signed == announced.to_string(),
    };
    if matches {
        Ok(())
    } else {
        Err(Error::SignedVersionMismatch {
            signed: signed.to_owned(),
            announced: announced.to_string(),
        })
    }
}

/// The `version` field of a trusted comment, which the Tauri CLI writes as tab separated
/// `key:value` pairs, e.g. `timestamp:1700000000\tfile:app.tar.gz\tversion:1.2.3`.
pub(crate) fn signed_version(trusted_comment: &str) -> Option<&str> {
    trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use minisign_verify::Error as MinisignError;
    use semver::Version;

    use super::*;
    use crate::config::TURNOUT_PUBKEY;
    use crate::manifest::Manifest;
    use crate::test_support::{fixture, fixture_text, test_key};

    const CURRENT: &str = "timestamp:1700000000\tfile:app_1.2.3_x64.msi.zip\tversion:1.2.3";
    const LEGACY: &str = "timestamp:1600000000\tfile:app_1.0.0_x64.msi.zip";

    // A throwaway key pair from `tauri signer generate`, and the signature of the payload
    // `test` made with `tauri signer sign --app-version 2.0.0`, from tauri-plugin-updater's
    // own tests. Proves the crate accepts what the Tauri CLI produces.
    const TAURI_PUBLIC_KEY: &str = "untrusted comment: minisign public key: A49EF4746FA6E6D7\nRWTX5qZvdPSepDGWg2bz8n6ArQnBMwgQK1geVosorcbLzcunD+KJ+cYe";
    const TAURI_SIGNATURE: &str = "untrusted comment: signature from tauri secret key\nRUTX5qZvdPSepPF2zsjvP/L/TQtBLRnWRvaq+4omK1UEugtQp/USrGiI1v762sDy3id3aor7bRC9ETyeot6lMHHrWoZ5hjUM1Qc=\ntrusted comment: timestamp:1791649051\tfile:payload\tversion:2.0.0\nDDq2CLOEl5cQmC2eJRHlnZPVViOZsu1CjpPKQoei4A/XBfkDqGO0B+QMrcrHgEQ5qV3mne75tdFWhJpqUXh9AA==";

    fn encode(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    fn verify(
        key: &TrustedKey,
        data: &[u8],
        signature: &str,
    ) -> std::result::Result<(), MinisignError> {
        let signature = decode_signature(signature).expect("decodes");
        let mut verifier = key.public_key().verify_stream(&signature)?;
        verifier.update(data);
        verifier.finalize()
    }

    #[test]
    fn reads_the_signed_version() {
        assert_eq!(signed_version(CURRENT), Some("1.2.3"));
        assert_eq!(signed_version(LEGACY), None);
        assert_eq!(signed_version("timestamp:1\tfile:app-version:2.zip"), None);
    }

    #[test]
    fn accepts_a_matching_version() {
        let version = Version::new(1, 2, 3);
        assert!(verify_signed_version(CURRENT, &version, true).is_ok());
        assert!(verify_signed_version(CURRENT, &version, false).is_ok());
        let v_prefixed = "timestamp:1\tfile:a\tversion:v1.2.3";
        assert!(verify_signed_version(v_prefixed, &version, true).is_ok());
    }

    #[test]
    fn rejects_a_version_the_artifact_was_not_signed_for() {
        for announced in [Version::new(9, 9, 9), Version::new(1, 2, 4)] {
            for required in [true, false] {
                let err =
                    verify_signed_version(CURRENT, &announced, required).expect_err("mismatch");
                assert!(
                    matches!(&err, Error::SignedVersionMismatch { signed, announced: a }
                        if signed == "1.2.3" && *a == announced.to_string()),
                    "{err}"
                );
            }
        }
    }

    #[test]
    fn only_requires_a_signed_version_when_configured() {
        let version = Version::new(9, 9, 9);
        assert!(verify_signed_version(LEGACY, &version, false).is_ok());
        assert!(matches!(
            verify_signed_version(LEGACY, &version, true),
            Err(Error::MissingSignedVersion)
        ));
    }

    #[test]
    fn compares_non_semver_versions_literally() {
        let comment = "timestamp:1\tfile:app.zip\tversion:2024-01-01";
        assert!(matches!(
            verify_signed_version(comment, &Version::new(1, 0, 0), true),
            Err(Error::SignedVersionMismatch { .. })
        ));
    }

    #[test]
    fn verifies_the_test_fixture_and_rejects_a_flipped_byte() {
        let key = test_key();
        let signature = fixture_text("payload.bin.sig.b64");
        let mut payload = fixture("payload.bin");
        verify(&key, &payload, &signature).expect("valid signature");
        for index in [0, payload.len() / 2, payload.len() - 1] {
            payload[index] ^= 0x01;
            assert!(matches!(
                verify(&key, &payload, &signature),
                Err(MinisignError::InvalidSignature)
            ));
            payload[index] ^= 0x01;
        }
    }

    #[test]
    fn rejects_a_tampered_trusted_comment() {
        let decoded = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(fixture_text("payload.bin.sig.b64"))
                .expect("base64"),
        )
        .expect("utf-8");
        let tampered = encode(&decoded.replace("version:1.2.3", "version:9.9.9"));
        assert!(matches!(
            verify(&test_key(), &fixture("payload.bin"), &tampered),
            Err(MinisignError::InvalidSignature)
        ));
    }

    #[test]
    fn rejects_a_signature_from_another_key() {
        let other = TrustedKey::from_tauri_base64(&fixture_text("other.pub.b64")).expect("key");
        assert!(matches!(
            verify(
                &other,
                &fixture("payload.bin"),
                &fixture_text("payload.bin.sig.b64")
            ),
            Err(MinisignError::UnexpectedKeyId)
        ));
    }

    #[test]
    fn streaming_rejects_a_legacy_signature() {
        assert!(matches!(
            verify(
                &test_key(),
                &fixture("payload.bin"),
                &fixture_text("payload.bin.legacy.sig.b64")
            ),
            Err(MinisignError::UnsupportedLegacyMode)
        ));
    }

    #[test]
    fn accepts_what_the_tauri_cli_signs() {
        let key = TrustedKey::from_tauri_base64(&encode(TAURI_PUBLIC_KEY)).expect("key");
        let signature = encode(TAURI_SIGNATURE);
        verify(&key, b"test", &signature).expect("valid");
        let decoded = decode_signature(&signature).expect("decodes");
        assert!(
            verify_signed_version(decoded.trusted_comment(), &Version::new(2, 0, 0), true).is_ok()
        );
        assert!(matches!(
            verify(&key, b"tampered", &signature),
            Err(MinisignError::InvalidSignature)
        ));
    }

    /// Every v0.8.0 artifact was signed with `TURNOUT_PUBKEY`: the key ids match, so
    /// verifying other bytes fails on the signature itself, not on the key id.
    #[test]
    fn turnout_pubkey_is_the_production_key() {
        let key = TrustedKey::from_tauri_base64(TURNOUT_PUBKEY).expect("key");
        let manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        for (name, entry) in &manifest.platforms {
            let result = verify(&key, b"not the artifact", &entry.signature);
            assert!(
                matches!(result, Err(MinisignError::InvalidSignature)),
                "{name}: {result:?}"
            );
        }
    }

    /// The v0.8.0 `AppImage` signatures carry no `version:`, every other one does.
    #[test]
    fn v0_8_0_signatures_carry_the_version_except_appimages() {
        let manifest = Manifest::parse(&fixture("latest-v0.8.0.json")).expect("parses");
        for (name, entry) in &manifest.platforms {
            let signature = decode_signature(&entry.signature).expect("decodes");
            let version = signed_version(signature.trusted_comment());
            let is_appimage = entry.url.as_str().ends_with(".AppImage");
            assert_eq!(version.is_none(), is_appimage, "{name}");
        }
    }

    #[test]
    fn rejects_keys_and_signatures_that_are_not_base64_minisign() {
        assert!(matches!(
            TrustedKey::from_tauri_base64("not base64!"),
            Err(Error::Key(_))
        ));
        assert!(matches!(
            TrustedKey::from_tauri_base64(&encode("one line")),
            Err(Error::Key(_))
        ));
        assert!(matches!(
            decode_signature("not base64!"),
            Err(Error::SignatureEncoding)
        ));
        assert!(matches!(
            decode_signature(&encode("short\nsig")),
            Err(Error::Signature(_))
        ));
    }
}
