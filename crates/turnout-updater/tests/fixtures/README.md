# turnout-updater test fixtures

Test-only data for `cargo test -p turnout-updater`. Nothing here is signed with
the production key, and the secret key that signed these files was thrown away.

| File | What it is |
|---|---|
| `test.pub.b64` | Public key of the throwaway test key, as base64 of the minisign `.pub` file (the `tauri.conf.json` format). |
| `other.pub.b64` | A second throwaway public key, for wrong-key tests. |
| `payload.bin` | 64 KiB of deterministic bytes. |
| `payload.bin.sig.b64` | Prehashed signature, trusted comment `timestamp:1796494622<TAB>file:payload.bin<TAB>version:1.2.3`. |
| `payload.bin.noversion.sig.b64` | Prehashed signature without `version:`. |
| `payload.bin.legacy.sig.b64` | Legacy (not prehashed) signature, which streaming verification rejects. |
| `Turnout.app.tar.gz`, `Turnout.AppImage`, `Turnout-setup.exe`, `Turnout.msi`, `Turnout.deb`, `Turnout.rpm` | Tiny stand-ins for each bundle's payload. Each starts with the magic bytes of the real format. The Mach-O and AppImage fixtures have x86_64 headers, with `Turnout_arm64.*` counterparts for aarch64. Each `*.sig.b64` signs it for version `1.2.3`. |
| `latest-v0.8.0.json` | The production `latest.json` of Turnout v0.8.0, fetched from `https://github.com/SuperManifolds/Turnout/releases/download/v0.8.0/latest.json` on 2026-12-17. Its signatures are real, made with the production key. |

Every `*.sig.b64` is base64 of the whole minisign `.sig` file, which is what
`latest.json` carries in `signature`.

## Regenerating

```sh
brew install minisign   # or your distribution's package, minisign 2.x
crates/turnout-updater/tests/fixtures/make_fixtures.sh
```

The script makes a fresh Ed25519 key pair in a temp dir, rewrites every file
above except `latest-v0.8.0.json`, and deletes the secret key. Commit the
results together: the signatures only verify against the public key from the
same run.
