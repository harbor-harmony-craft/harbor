# Harbor

Harbor is a community HarmonyOS PC project: it brings the Craft apps to HarmonyOS by pairing each
app's unmodified upstream source with a small HarmonyOS port of its own. The first port is **ArtCraft
Launcher**, the installer and updater for the suite; the same shape is meant for every app that can
be built for HarmonyOS PC.

## Layout

```text
upstream/craft-launcher/   unmodified checkout of Craft Launcher (git submodule)
upstream/<app>/            unmodified upstream Craft app checkouts (16 git submodules)
ports/craft-launcher/      Craft Launcher HarmonyOS port (`ai.storyteller.craftlauncher`) on `ports/shell/`
ports/shell/               shared HarmonyOS shell (`eframe-ohos-host`, ArkTS `ShellHost`, `build-port.{ps1,sh}`, patches)
ports/<app>/               16 unified app ports on `ports/shell/` (`hap/`, `rust/`, `scripts/build.ps1`)
.github/workflows/         cloud CI pipeline building per-app unsigned arm64 HAPs and publishing harbor-feed.json
docs/                      architecture, shared shell, launcher, and installer docs
```

The 16 ported Craft apps currently verified on HarmonyOS PC (`MOR-M1`):
`anicraft`, `cadcraft`, `deckcraft`, `designcraft`, `effectcraft`, `figcraft`, `filmcraft`,
`gridcraft`, `lightcraft`, `mailcraft`, `materialcraft`, `pdfcraft`, `photocraft`,
`texturecraft`, `vectorcraft`, `wordcraft`.

`upstream/` holds dependencies only: each is a pinned submodule, so it stays a plain fast-forward
behind the app's own repository and two codebases never mix. Nothing in `upstream/` is edited;
the few changes a port needs are patches in `ports/<app>/patches/`, applied to the checkout for a
build and reversed afterwards. A new upstream release is therefore `git submodule update --remote`
and a rebuild, not a merge.

Every app we port follows the same rule: a new `upstream/<app>` submodule and a new `ports/<app>`
project that adds its own HAP shell, host bridge and scripts.

## Build the launcher port

Requirements: DevEco Studio with the HarmonyOS SDK (API 26), Rust with the
`x86_64-unknown-linux-ohos` and `aarch64-unknown-linux-ohos` targets, and the submodule checked out.

```powershell
git submodule update --init --recursive
./ports/craft-launcher/scripts/build.ps1
```

The build cross-compiles the Rust library against the upstream crates, applies the port's
patches to the upstream checkout for the duration of the build, and assembles the HAP under
`ports/craft-launcher/hap/entry/build/default/outputs/default/`. Release builds are unsigned:
each user signs for their own debug device with DevEco Studio or HDAssistant.

`ports/craft-launcher/scripts/test.ps1` runs the Rust tests, and `ports/craft-launcher/scripts/feed.ps1` builds
the release manifest the launcher reads from `https://github.com/harbor-harmony-craft/harbor/releases/download/harbor-feed/harbor-feed.json`.
On GitHub Actions, [build-haps.yml](.github/workflows/build-haps.yml) uses `ports/shell/scripts/prepare-deps.sh`
and `ports/shell/scripts/build-port.sh` to build changed or selected apps per matrix job and update
the `harbor-feed` GitHub Release automatically.

The next milestone is the shared shell (`docs/shared-shell.md`) and the in-app installer
(`docs/installer.md`); the launcher is the first consumer of the bridge pieces both use.

## Signing and secrets

No signing material is committed. A device refuses an unsigned HAP, so DevEco Studio's automatic
signing writes a `signingConfigs` block into your local `ports/craft-launcher/build-profile.json5`; the
`.gitignore` keeps certificates, profiles and stores out of git. The simulator accepts the unsigned
build.

## License

The project's own files are MIT OR Apache-2.0, like the apps it ports. Each upstream checkout keeps
its own license. See `LICENSE-MIT`, `LICENSE-APACHE` and each port's `ATTRIBUTION.md`.
