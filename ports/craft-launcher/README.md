# Harbor: a HarmonyOS PC launcher

Harbor is a community HarmonyOS PC launcher based on the open-source ArtCraft Launcher. Its releases are
unsigned HAPs; each user signs for their own debug device and installs locally. The modified HAP
uses a neutral name and icon under the upstream brand terms.

The HAP runs the unchanged `artcraft-launcher-ui-egui` UI: ArkTS hosts one XComponent, a C++ N-API
layer owns EGL/GLES and draws egui's meshes, and the Rust static library owns catalog state,
layout and every decision the launcher makes. Window controls, pointer, touch, keyboard, wheel and
link hand-off cross that bridge. So do the port's own jobs: release discovery, download and
SHA-256 verification, handing a build to HDAssistant, installing it, and reporting what is
installed.

`simulator-current.jpeg` is the current HAP in the DevEco MateBook Pro simulator (HarmonyOS 7.0.0.107,
API 26, x86_64); `device-current.jpeg` is the same build on a real HarmonyOS PC (MOR-M1, API 26,
aarch64), on a details page whose picture was downloaded at runtime.

## Build the HAP

Requirements: DevEco Studio with the HarmonyOS SDK (API 26) and Rust with the
`x86_64-unknown-linux-ohos` and `aarch64-unknown-linux-ohos` targets.

```powershell
./ports/craft-launcher/scripts/build.ps1
```

The script cross-compiles the Rust library for both ABIs, then assembles the HAP. `DEVECO_HOME`
overrides the DevEco Studio location. The build is unsigned on purpose: artifacts land in
`ports/craft-launcher/entry/build/default/outputs/default/` as `entry-default-unsigned.hap`, and each user signs
for their own device. The simulator accepts the unsigned HAP as it is. A local build can read a
test feed instead of the published one with `-FeedUrl http://127.0.0.1:8765/harbor-feed.json`.

Do not commit a `build-profile.json5` that holds your signing config: it would put a private key,
certificate, Profile and their passwords in the repository. The file in this repository carries no
signing config; DevEco Studio's automatic signing writes one into your working copy.

## The Harbor feed

Upstream apps publish desktop packages. A HarmonyOS build is a separate artifact this port
produces from the same release, so the launcher reads one manifest — the Harbor feed — instead of
asking each app for its latest GitHub release. For every app it names the newest HarmonyOS build
with the URL, size and SHA-256 the launcher downloads and verifies, or says the app has no build
yet. A feed is URLs, sizes and hashes; it carries no key and no account.

The manifest is JSON, served over HTTPS from the port's own release storage. The default address
is the `harbor-feed` tag of the launcher's releases:

```text
https://github.com/storytold/craft-launcher/releases/download/harbor-feed/harbor-feed.json
```

Each app entry is either a published build or a statement that there is none:

```json
{
  "schema": 1,
  "apps": [
    {
      "id": "photocraft",
      "status": "ok",
      "version": "0.5.0",
      "tag": "v0.5.0",
      "name": "PhotoCraft 0.5.0",
      "html_url": "https://github.com/storytold/photocraft/releases/tag/v0.5.0",
      "bundle": "ai.storyteller.photocraft",
      "hap": {
        "name": "photocraft-0.5.0-harmonyos-universal.hap",
        "url": "https://github.com/storytold/craft-launcher/releases/download/harbor-feed/photocraft-0.5.0-harmonyos-universal.hap",
        "sha256": "<64 lowercase hex characters>",
        "size": 48234496
      }
    },
    { "id": "lightcraft", "status": "unsupported", "reason": "no HarmonyOS build is published yet" }
  ]
}
```

The launcher accepts a HAP only when its name is `<app>-<version>-harmonyos-universal.hap`, the
version matches the entry, the address is HTTPS (or loopback for a developer's test feed), and the
SHA-256 is well formed. A feed that is larger than 1 MiB, names no catalog app, or carries a broken
entry is not trusted; if it cannot be read at all, the launcher falls back to each app's own GitHub
release, in case a build is published there.

Build a feed from a directory of unsigned HAPs:

```powershell
./ports/craft-launcher/scripts/feed.ps1 -Haps dist -Out harbor-feed.json
# or, for a port that installs under a different bundle id:
./ports/craft-launcher/scripts/feed.ps1 -Haps dist -BaseUrl https://github.com/me/craft-launcher/releases/download/harbor-feed -Bundle 'photocraft=org.example.photocraft'
```

Publish `harbor-feed.json` and the HAPs it names under the `harbor-feed` release tag. `build.ps1
-FeedUrl ...` points a developer build at a test feed; the simulator's `hdc rport tcp:8765 tcp:8765`
maps a host server onto the guest's loopback.

## Installing a build

The launcher downloads a HAP into its own cache, checks its size and SHA-256 against the feed, and
copies it into `Download/harbor/` — the one folder the person grants in a dialog, because both the
package manager and HDAssistant run outside the app sandbox. Then:

- The **package manager** installs the file first (`bm install -r -p`). It reports its exit code,
  so the launcher knows the install finished, and it needs no other app where the package is signed
  for this device; the simulator accepts the unsigned HAP, which is how the whole path is tested
  there.
- When the package manager refuses the file — a device will not install a package that is not
  signed for it — **HDAssistant** (bundle `com.hdassistant.app`) is asked to take it through its
  `InstallerAbility`. HDAssistant owns the Huawei account, requests a debug certificate and a
  Profile that names this device, signs the HAP locally and installs it. Harbor never holds a key
  or a shared signature.

A build the launcher installs is remembered (`<files>/installed.json`) and reported as installed
on the next start; `bm uninstall -n` removes it. The installed version is read from the bundle
manager where the signing Profile lets a normal app ask; otherwise the launcher reports what it
installed itself.

## How the port stays mergeable

The port is its own project: `upstream/craft-launcher` is a pinned submodule holding the unmodified
upstream source, and every file this port adds lives under `ports/craft-launcher`. It edits no upstream
file, so updating the dependency is `git submodule update --remote upstream/craft-launcher` and a rebuild:
a new upstream release lands as a fast-forward, with no merge and no conflict for a person to
resolve, and the two codebases never mix.

The upstream changes the port needs live in `ports/craft-launcher/patches/`, applied to the dependency
checkout for the build only: `build.ps1` runs `git apply` before the build and `git apply --reverse`
after it, so the submodule is clean again. The patches are:

- `0001-harmonyos-system-fonts.patch` — the faces HarmonyOS keeps under `/system/fonts` for the CJK
  and Georgian interface languages.
- `0002-harmonyos-hap-assets.patch` — `Os::HarmonyOS` and the `.hap` package kind, so a release can
  offer a HarmonyOS build and the asset picker never confuses it with a desktop package.

When upstream changes that code a patch no longer applies and the build stops with a message naming
the patch, so it is updated deliberately instead of being skipped. CI runs the same script.

## Run it in the simulator

The emulator has its own command line; it works without a GUI window, which is what this workspace
uses for verification.

```powershell
$emulator = 'C:\Program Files\Huawei\DevEco Studio\tools\emulator\Emulator.exe'
$hdc = 'C:\Program Files\Huawei\DevEco Studio\sdk\default\openharmony\toolchains\hdc.exe'

& $emulator -start 'MateBook Pro' -noWindow -hdcPort 16011 -bootMode coldboot   # long-running
& $hdc tconn 127.0.0.1:16011
& $hdc -t 127.0.0.1:16011 install 'ports/craft-launcher\entry\build\default\outputs\default\entry-default-unsigned.hap'
& $hdc -t 127.0.0.1:16011 shell aa start -b org.craftsuite.harmonyos -a EntryAbility
```

Screenshots and input come from the emulator's scenario interface and `uitest`, so the whole check
runs without a mouse:

```powershell
& $emulator -instance 'MateBook Pro' -click '663 776'          # device pixels
& $emulator -instance 'MateBook Pro' -screenshot -screenshotPath 'harmonyos'
& $hdc -t 127.0.0.1:16011 shell "uitest uiInput inputText 2100 484 photo"
& $hdc -t 127.0.0.1:16011 shell "uitest uiInput keyEvent 2055"  # backspace
& $hdc -t 127.0.0.1:16011 shell "snapshot_display -f /data/local/tmp/shot.jpeg"
```

`-hdcPort` must be free; if the emulator reports the port in use, pick another one and `hdc tconn`
to it. The emulator writes its disks under `%LOCALAPPDATA%\Huawei\Emulator`, outside this repository.

A real device (USB serial or `192.168.200.184:41949` style network address) needs its own signing
first — see below — then one command installs and starts it:

```powershell
& 'ports/craft-launcher\scripts\device.ps1' -Target <serial-or-address> -Hap <signed.hap> -Log
```

## Testing the install path without a published build

`ports/craft-launcher/tools/testapp/` is a tiny HarmonyOS package (bundle `org.craftsuite.harbortest`, version
`1.2.3`) that is not an ArtCraft app and ships in no release. Building it, naming it
`photocraft-1.2.3-harmonyos-universal.hap`, serving a feed that points `photocraft` at that bundle,
and installing with `-FeedUrl http://127.0.0.1:8765/harbor-feed.json` exercises the whole path —
discovery, download, checksum, staging, install, the installed version, opening and removing — on
the simulator without a Huawei account. `ports/craft-launcher/tools/testapp/README.md` has the exact steps.

`ports/craft-launcher/scripts/test.ps1` runs the Rust tests (it applies the port's patches for the run and
reverses them afterwards).

## What works

- The full launcher UI: catalog, search, sort, grid/table, details drawer, Settings.
- Release discovery from the Harbor feed, with the desktop fallback to each app's GitHub release.
- Download with a visible progress bar, pause/resume, cancel, the published SHA-256 and size
  checked before anything is installed, and the HAP staged in `Download/harbor/`.
- Signing and installation through HDAssistant's installer, with the package manager as the
  fallback where HDAssistant is absent; install, reinstall, update, open, uninstall.
- The installed version where the system lets the launcher read it, and the launcher's own record
  of what it installed otherwise; the record survives a restart.
- Details pages' pictures: ArkTS downloads them from the pinned pictures repository and the bridge
  hands the bytes to the UI, which shows them with the usual page controls.
- Mouse and touch: taps and drags click, and touch drives drag-to-scroll the way the desktop does.
- Wheel/trackpad panning through the ArkUI axis event.
- Window controls: minimize, maximize, recover (`recover`, not `restore`, leaves maximized mode),
  drag to move, and close (which terminates the ability). Maximizing keeps the window a window: the
  dock stays visible (`MaximizePresentation.EXIT_IMMERSIVE`), rather than going immersive full-screen.
- Keyboard: named keys, arrows, Home/End/Page Up/Page Down, and typed characters (US layout).
- CJK languages: the launcher finds HarmonyOS's own faces under `/system/fonts`
  (`HarmonyOS_Sans_SC`/`TC`, the Noto CJK collection) instead of reporting that no font was found.
- System language and colour mode: the ability reports its `language` and `colorMode`, so the
  interface's "Auto" language picks the system one and "Match system" goes light or dark with the
  system. Toggling the system dark mode updates the app immediately; a language change applies on
  the next start.
- Links (site, GitHub, releases, Discord) open through the system browser via `UIAbilityContext.openLink`.
- Window resize reflows the UI; the surface follows the window size.
- Drawing is on demand: a frame on the simulator costs hundreds of milliseconds in GL, so the
  shell redraws after input, host answers (including download progress) and egui's delayed repaint
  requests only, instead of every 16 ms. Idle CPU is a couple of percent, and a refused release
  feed (403/429) is not retried for fifteen minutes, so a rate-limited network no longer turns into
  a request storm.

## Known gaps

- The launcher cannot see apps it did not install itself on a build whose signing Profile does not
  grant `ohos.permission.GET_BUNDLE_INFO_PRIVILEGED`; it then reports its own installs. Declaring
  that permission in `module.json5` and signing through DevEco's automatic signing (which requests
  the ACL) closes the gap, but a Profile that lacks the ACL makes the install fail, so it is
  commented out by default.
- HDAssistant's installer does not report back whether its window finished an install; Harbor
  records an install it performed itself, and otherwise waits for the bundle manager to show the
  version (which needs the permission above).
- A downloaded HAP is unsigned and is signed per device by HDAssistant; the launcher does not sign
  HAPs itself, and never handles a Huawei account or a private key.
- Text input covers US-layout characters only; a CJK IME needs its own composition path.
- The wheel/trackpad path is wired to the ArkUI axis event but the emulator exposes no wheel device,
  so it has not been exercised; touch drag and every other input path above were.
- At a window width that fits three columns the upstream grid's cards get narrow enough that a card's
  title row clips its "BY ARTCRAFT" chip. Widening the window or using the two-column width avoids it.
