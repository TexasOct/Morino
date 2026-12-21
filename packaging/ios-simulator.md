# iOS Simulator packaging

`packaging/ios_sim_package.py` builds the client's iOS executable, assembles
`Morino.app`, signs it ad hoc and runs it on the simulator. It is the way to
inspect the mobile shell, the composer and the safe-area layout while the
mobile client has no daemon endpoint yet.

```sh
python3 packaging/ios_sim_package.py                 # build, sign, boot, install, launch
python3 packaging/ios_sim_package.py --no-launch     # only build and sign
python3 packaging/ios_sim_package.py --release       # optimized runner
python3 packaging/ios_sim_package.py --device <UDID|name>  # another simulator
python3 packaging/ios_sim_package.py --online --readonly-home  # verify read-only $HOME
python3 scripts/test_ios_sim.py                      # Stage 1 paths + Stage 2 app under 0555 $HOME
python3 scripts/test_ios_sim.py --paths-only         # only Stage 1 octarium-paths in simulator
```

- Artifact: `target/distribution/octarium-client-ios-sim/Morino.app`, with
  `CFBundleIdentifier = app.morino.client`, `CFBundleExecutable = Morino`,
  `UIDeviceFamily = [1, 2]` and `NSAppTransportSecurity.NSAllowsLocalNetworking`
  for the daemon connection that comes later.
- Runner: the client's `octarium` binary, built from the same
  `apps/octarium-client/src/main.rs` entry for `aarch64-apple-ios-sim` with
  `--no-default-features`. The `cfg(target_os = "ios")` arm under
  `nsh/framework/ios.rs` starts NSH's UIKit runner. It links the client crate
  and NSH's UIKit runtime; it never links `octarium-daemon-manager`, the daemon
  or the supervisor (`target_os = "ios"` excludes them).
- Default device: `iPhone 18 Pro`
  (`F354D35A-FCF1-458B-BBBA-AA63D32622FE`).
- Screenshots: `/tmp/octarium-ios-sim.png` (shell) and
  `/tmp/octarium-ios-sim-draft.png` (draft composer).

The app starts into the style preview: no endpoint is configured, so the shell,
sidebar, pages, settings and composer render from local state.

| Variable | Effect |
| --- | --- |
| `MORINO_IOS_OFFLINE_PREVIEW=0` | dial the attach-only profile instead of previewing |
| `MORINO_IOS_PREVIEW_DRAFT=1` | open a local draft on launch (composer screenshot) |

Simulator environment variables go through `simctl`'s `SIMCTL_CHILD_` prefix,
which the script sets for the composer run.

`SDKROOT` is set to the `iphonesimulator` SDK for the build: rustc links with
`SDKROOT` when it is set, and a shell that points it at the macOS SDK fails the
UIKit link.
