# Formal macOS release handoff

Internal and formal macOS packaging builds the macOS desktop bundle via `nsh package`. On native macOS arm64, `python3 packaging/distribute.py --formal-release` requires all of:

- `MORINO_SIGN_IDENTITY`: exact available `Developer ID Application: Publisher (TEAMID)` name.
- `MORINO_EXPECTED_TEAM_ID`: explicitly confirmed nonempty 10-character Apple Team ID.
- `MORINO_BUNDLE_ID`: explicitly confirmed reverse-DNS identifier; no formal default.
- `MORINO_NOTARY_PROFILE`: existing `notarytool` keychain credential profile.

The CI owner must provision/unlock the signing keychain and notary profile before
invoking this command. This script imports no certificate, writes no private key,
and deletes no credential material. CI must clean up only the temporary keychain
and credential files it owns. No secrets, publishing, or CI configuration are added
here. Credentials and signing identity availability are checked before output
staging or Cargo build, including an authenticated notary history request.

When signing credentials live in an external Apple Developer Account owner's
repository instead of this repository's Secrets, see
[remote-signer/README.md](remote-signer/README.md) for the `repository_dispatch`
handoff and `distribute.py --assemble-unsigned` flow.

macOS packaging ships only `Morino`, `morino-daemon`, and `morino-supervisor`
under `Contents/MacOS` with no bundled browser framework or helper subprocesses.
The browser plugin uses the host OS's native WebView (`WKWebView` on macOS).
Packaging also sets `NSAppTransportSecurity.NSAllowsLocalNetworking = true` in
`Contents/Info.plist` so embedded WebViews can reach local HTTP/WS dev servers.

Outputs remain fixed at `target/distribution/morino-only/darwin-arm64` and an
existing directory fails rather than being deleted or reused. Archive that exact
generated directory before a new build. macOS uses the executable reported by the
current Cargo invocation, including when Cargo target-directory settings differ;
it never substitutes an old `target/release` executable. Linux is unchanged.

For a client-only OTA candidate, add `--client-only-from /path/to/Morino.app`
to `--formal-release` (opt-in via `MORINO_CLIENT_ONLY_OTA=1` in CI; formal
Nightlies default to assembling the current commit's prebuilt daemon). Use the
app from the actual previously shipped DMG.

To split compilation from channel assembly and signing, build an unsigned,
channel-agnostic payload once with `python3 packaging/distribute.py --build-prebuilt DIR`
(manifest: `prebuilt-manifest.json`, ready to store in OCI/internal archives),
then pass `--prebuilt-dir DIR` to `packaging/distribute.py` or
`packaging/package_daemon.py` for zero-compilation assembly, signing, and
notarization. During assembly, `Contents/Info.plist` (`CFBundleIdentifier`,
`CFBundleShortVersionString`) and `Contents/Resources/nsh/assets/nsh-updater.json`
(`version`, `publicKey`, optional `extraPublicKeys`) are applied without
recompiling binaries.
The packager verifies the predecessor and both Developer ID service executables,
then copies the executables without re-signing them. It compares their hashes
and modes after app signing and after mounting the final DMG, and records them
in provenance. This option does not publish an OTA or establish compatibility: the
release owner still verifies that the retained services have no app-relative
dependencies that changed, their notices are included, and both clients work
with the retained daemon.

Formal order: sign contained Mach-O files then app with Hardened Runtime and secure
timestamps; strict recursive signature and expected Developer ID/Team/bundle checks;
assemble UDZO DMG; separately sign DMG with Developer ID Application and timestamp;
verify publisher; submit with JSON and a 30-minute wait limit; require `Accepted`
and a submission ID and save the notary log; staple DMG with at most three attempts
and five seconds between attempts; validate ticket; verify DMG signature again;
Gatekeeper open assessment; read-only mount of that final image and layout,
strict publisher/bundle and execute assessments of its contained app; detach in a
finally block. Only after successful gates are installer `SHA256SUMS` and final
`build-provenance.json` written. Formal provenance includes Team ID, bundle ID and
final installer hashes. App layout sums are made after app signing; that app is
never subsequently mutated. `notary-submit.json`, `notary-log.json`, or a log-fetch
error are preserved for diagnosis. Transport errors without a submission ID cannot
retrieve a service log and still fail closed. A timed-out submission is not resumed
automatically and never qualifies as an accepted release.

The DMG is the first-install package. For in-app updates via `nsh-updater`, CI notarizes `Morino.app`,
staples the accepted ticket to the app, packs `Morino-<version>-macos-aarch64.tar.gz` with
`COPYFILE_DISABLE=1 tar -pczf`, and creates the signed DMG. CI extracts the final `.tar.gz`
and verifies the app signature, stapled ticket, and Gatekeeper assessment. The DMG also carries
its own ticket. Release publication generates `latest.json` + `latest.json.sig` via `nsh update-manifest`
and updates the rolling `nightly` prerelease pointer when publishing nightly builds.
installation, drag-copy, and launch test,
confirmed publisher/artwork and supported-OS acceptance remain release-owner work.
A DMG filename by itself proves neither signing, notarization, nor Gatekeeper success.
No Node, Pi, SDK or plugins are bundled/pinned; Pi remains strictly >1.2.0.

## Official semantics checked on the implementation host

- [Apple: Customizing the notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow): containers and nested contents receive tickets; the DMG can be submitted and stapled directly; log retrieval even after success; `--wait` workflow. Official DocC JSON was fetched and read during implementation.
- [Apple TN2206: Signing Disk Images](https://developer.apple.com/library/archive/technotes/tn2206/_index.html): use Developer ID Application for DMGs; `spctl -a -t open --context context:primary-signature -v`; assess the distribution as shipped; quarantine/drag-install/launch remains necessary for real Gatekeeper acceptance.
- Host `man codesign`: nested code must already be signed, `--deep` is for recursive verification here; `--strict`, `-R` requirements, `--timestamp`, Hardened Runtime semantics.
- Host `man spctl`, `xcrun notarytool submit --help`, `history --help`, `log --help`, `xcrun stapler --help`: execute/open assessment, JSON output, existing keychain profiles, timeout, log retrieval, staple and validate supported UDIF images.

Unit mocks test orchestration and failure gates, never actual Apple signing.
Credentialed acceptance requires a real Developer ID Application identity and
notary profile; the implementation host only had Apple Development credentials.

## Integration correction and native CLI regression

Independent review found that `codesign -R` interprets an argument without a leading
`=` as a requirement file path. `verify_publisher()` now sends `=anchor apple
generic ...`, preserving the Developer ID OID, Team ID and optional bundle checks.
The regression suite checks the exact literal argument for app and DMG cases.
A native macOS regression verifies `/usr/bin/true` against `=anchor apple generic`
and calls `verify_publisher()` on that Apple binary with a mismatched publisher:
These checks pass without
release credentials and do not establish a successful Developer ID release. The
historical distribution plan was removed with the old documentation set; see Git
history for the previous integration review.
