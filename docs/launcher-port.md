# Harbor: HarmonyOS PC port of ArtCraft Launcher

## Goal

Build a HarmonyOS PC edition of ArtCraft Launcher, named Harbor, for people who have enabled developer
mode. Upstream app releases remain the source of truth. HarmonyOS builds are produced as unsigned HAP
artifacts, then signed for the user's own device and installed locally through the same workflow as
HDAssistant. This is a community sideloading workflow, not AppGallery distribution.

## What the upstream launcher already provides

The shared catalog, release discovery, version display, update checks, and most of the UI live in
`upstream/craft-launcher/crates/core` and `upstream/craft-launcher/crates/ui-egui`. The desktop shell in `upstream/craft-launcher/apps/artcraft-launcher` uses eframe and
implements window lifecycle, persistence, notifications, and tray behavior. The desktop backend in
`upstream/craft-launcher/crates/native` downloads upstream platform installers, verifies checksums, detects installations,
and invokes OS-specific installers.

The HarmonyOS edition can reuse the catalog and UI, but needs a separate host shell and install
backend. It must select HarmonyOS HAP assets from the port's release feed rather than the upstream
Windows, macOS, or Linux assets. The UI must identify each generated HAP as unsigned and explain
that it is signed for one developer device before installation.

## Proposed application shape

Use a HarmonyOS UIAbility HAP as the application container. Keep the original egui UI in a Rust
static library and expose frame data through a small C ABI. The HarmonyOS C++ host owns an EGL/GLES
renderer attached to an ArkUI XComponent surface; ArkTS owns app lifecycle and input delivery, while
Rust owns catalog state and layout. This avoids making the desktop-only eframe/winit event loop a
requirement for the HAP and keeps platform-specific code under `ports/craft-launcher/`.

The launcher-specific host/backend should initially support:

1. List the ArtCraft catalog and show the newest available HarmonyOS build per app.
2. Download an unsigned HAP from this project's release storage and verify its published SHA-256.
3. Hand off the file or an explicit `hda install <hap>` action to the local HDAssistant workflow.
4. Show the signed/installed version after the local install succeeds, or let the user refresh the
   installed app list.

Do not copy a user's private key, certificate, or Profile into CI. Do not publish a shared debug
signature. A user's local signing credentials and registered device remain on that user's machine.

## Porting sequence

### 1. UI and window proof

- Create a HarmonyOS UIAbility project with one resizable XComponent view.
- Cross-compile a Rust static library for the PC ABI and draw the unchanged launcher UI through the
  HarmonyOS XComponent renderer.
- Wire keyboard, pointer, resize, focus, suspend, and resume events across the ArkTS/N-API boundary.
- Verify on a HarmonyOS PC before carrying over launcher behavior.

### 2. Reuse launcher UI

- Add a HarmonyOS host that implements the existing `artcraft_launcher_ui_egui::Host` contract.
- Reuse `LauncherUi` from `upstream/craft-launcher/crates/ui-egui`; keep the existing desktop shell unchanged.
- Start with network/catalog and download-only capabilities. Gate desktop-only tray, login-item,
  package-installer, process-launch, and self-update actions off.
- Supply HarmonyOS system font discovery and file selection through host callbacks.

### 3. HAP-specific installation flow

- Add a HarmonyOS asset kind to release selection for this downstream distribution.
- Keep unsigned HAP provenance, source release, version, and SHA-256 in the manifest.
- Use HDAssistant's supported local signing/install entry point. Keep the signing operation on the
  HarmonyOS PC and bind debug signatures to the local registered device.
- Confirm the installed bundle name and upgrade behavior using a signed debug HAP on a real PC.

### 4. Continuous builds

- Watch upstream app releases and source changes.
- Build only apps with a HarmonyOS port adapter and passing port-specific checks.
- Emit unsigned HAPs plus checksums and a machine-readable manifest. Preserve the exact upstream
  commit and port adapter revision used for each artifact.
- Make failed or unsupported ports visible in the catalog instead of shipping stale artifacts as
  current.
- Keep all signing credentials out of CI; signing happens per user on the HarmonyOS PC.

## Installing a HAP from the launcher

The install half of the pipeline is in place and verified on the device. `bridge.cpp` runs
`/system/bin/bm install -r -p <hap>` from the app itself (`bmInstallStart` forks it, `bmInstallPoll`
collects the output without blocking the UI), and `bmProbe` answers whether the bundle manager may be
called. A signed HAP is staged in the user's download folder first, because the bundle manager runs
outside the app sandbox; that folder is the one permission the person grants in a dialog.

The launcher's own Profile carries the ACLs (`ALLOW_USE_BM`, `CUSTOM_SANDBOX`, `READ_WRITE_USER_FILE`)
because DevEco Studio's automatic signing requests them from AGC for the declarations in
`module.json5`. With that build, staging a signed HAP and calling `bm install -r -p` replaced the
bundle on the real device (AppGallery logged `onInstall … isUpdate:true`). No hand-rolled bootstrap
was needed for the launcher itself.

What remains is the link before it: a downloaded HAP is unsigned, so it must be signed for its own
bundle name and this device's UDID. HDAssistant automates that with a Huawei account login — a
one-off debug certificate and a Profile listing the device are requested from AGC, the HAP is signed
locally, and the certificate is removed. The remaining work is therefore that signing engine: the
DevEco/AGC account flow (local callback server, `cn.devecostudio.huawei.com` token exchange,
`connect-api.cloud.huawei.com` certificate, Profile and device endpoints) plus a HAP signer that
writes the signature block the device verifies. Both are readable from HDAssistant's Apache-2.0
sources; the signer can be validated offline with the SDK's `hap-sign-tool verify-app`.

### The permissions this needs, and how they are granted

None of these is a runtime dialog except the Download folder: the first four are declared in
`module.json5` and granted by the ACL of the signing Profile, which DevEco's automatic signing
requests from AGC together with the certificate.

| Permission | Grant | Where it comes from |
|---|---|---|
| `ohos.permission.ALLOW_USE_BM` | system_grant, restricted | the Profile's ACL; declaring it without the ACL makes the install fail |
| `ohos.permission.CUSTOM_SANDBOX` | system_grant, restricted | the Profile's ACL |
| `ohos.permission.READ_WRITE_USER_FILE` | system_grant, restricted | the Profile's ACL |
| `ohos.permission.READ_WRITE_DOWNLOAD_DIRECTORY` | **user_grant** | asked once, in a dialog, before staging a package |

What DevEco cannot do is sign a downloaded HAP at runtime: that needs the AGC certificate and Profile
request inside the app, per bundle and per device. The launcher therefore hands a downloaded HAP to
HDAssistant, which already has that flow; it installs HAPs itself only where they are already signed
for the device (the package-manager fallback). The in-app signer below would remove that hand-off.

### The HAP signature block, as the device expects it

`ports/craft-launcher/tools/hapinspect` prints a signed HAP's signature block, and running it on a HAP signed by
DevEco confirmed the layout a signer has to reproduce:

```text
[file data][sub-block heads][sub-block data][sign block head][central directory][EOCD]

sign block head (32 bytes, little endian): blockCount i32, size i64, magicLo i64, magicHi i64, version i32
sub-block head (12 bytes):                type u32, length u32, offset u32   (offset from the block start)
```

The block sits immediately before the central directory, `size` includes the head, and the EOCD's
central-directory offset points past it. Version 3 uses the newer magic pair
(`0x676973207061683c` / `0x3e6b636f6c62206e`); versions below 3 use the older pair. A real HAP carries
three sub-blocks: `PROPERTY_BLOB` (0x20000003), `PROFILE_BLOB` (0x20000002, a PKCS#7 SignedData whose
content is the profile JSON), and `HAP_SIGN_BLOB` (0x20000000, a PKCS#7 SignedData over the chunked
digest of the file data plus the optional blocks).

So the signer has four jobs: read the ZIP's central directory and EOCD, compute the chunked digest
(`ZIP_FIRST_LEVEL_CHUNK_PREFIX` 0x5a, second level 0xa5, 1 MiB chunks), sign the profile JSON and the
digest with the account's debug certificate as CMS SignedData, and write the block back with the EOCD
offsets fixed. `craft-libs`'s `pkcs7` crate already does detached CMS signing with P-256 ECDSA, so the
cryptography is available; the remaining work is the ZIP/digest side, which can be checked offline
against `hap-sign-tool verify-app` and against the HAP DevEco signed.

## Current milestone and remaining work

The universal x86_64 and arm64 HAP runs the unchanged `artcraft-launcher-ui-egui` frame logic from
the HarmonyOS Rust library. ArkTS hosts an XComponent, and its C++ N-API layer establishes EGL/GLES,
uploads egui textures, and draws the exported meshes. Device scale, mouse, touch, wheel, keyboard and
window commands cross the bridge; HarmonyOS draws no system title bar, and the launcher's own header
minimizes, maximizes, recovers, moves and closes the window.

The HAP has been installed and driven end to end in the MateBook Pro x86_64 simulator (HarmonyOS
7.0.0.107, API 26): the catalog renders at the intended scale, cards and the details drawer click,
touch drag scrolls, search typing and Backspace filter the list, Settings opens and Escape closes it,
and minimize, maximize, recover, drag-to-move and close all reach the system and come back with their
state intact. Links open the system browser. Verification needs no GUI: the emulator runs headless
(`-noWindow`), screenshots come from its scenario interface or `snapshot_display`, and input from
`uitest uiInput`.

It has also been installed and driven on a real HarmonyOS PC (MOR-M1, HarmonyOS 7.0.0.115, API 26,
aarch64), signed with the account's debug Profile because the device refuses an unsigned HAP. The
catalog, search, details drawer, its pictures, the window controls and the browser hand-off all
behave as in the simulator. `ports/craft-launcher/scripts/device.ps1` installs and starts a HAP on a device or
the simulator in one command.

Getting there fixed five bridge defects found by running it:

- `AttachSurface` reset the device scale, so the UI laid out at 1x while input was still divided by
  the scale; every click landed near the top-left corner. The scale now survives a surface attach.
- Touch was forwarded as a synthetic pointer only, which left egui's `has_touch_screen()` false and
  drag-to-scroll inert. Touch now arrives as egui touch events (and still drives the pointer, so taps
  click), and the wheel/trackpad axis event is forwarded as `MouseWheel`.
- Option-1 keyboard mapping read `keyText` names that HarmonyOS reports as `KEYCODE_*`, so nothing
  matched and `unicode` was empty for injected text. Named keys now map by key code and printable
  keys fall back to a US-layout character table.
- The header's restore button called `restore()`, which only un-minimizes; leaving maximized mode
  needs `recover()`. Closing now terminates the ability instead of only destroying its window.
- The UI's `open_url` requests had nowhere to go. The bridge hands them to ArkTS, which opens them
  with `UIAbilityContext.openLink`.
- The header's maximize button asked for an ordinary maximize, which HarmonyOS answered with
  immersive full-screen (the dock disappeared). It now passes
  `MaximizePresentation.EXIT_IMMERSIVE`, so a maximized window fills the work area and keeps the dock.

The grid keeps its original responsive column count: the port changes no layout, so a wide window
shows whatever the untouched UI computes for its own window size.

The interface also follows the system: the ability reads its `Configuration` (language, colour mode)
and reports both to the bridge, which feeds them to the UI through the seams it already has —
`set_system_locales` for "Auto" and `RawInput::system_theme` for "Match system". A Chinese HarmonyOS
PC now starts the launcher in Chinese and in light mode, and toggling the system dark mode changes
the window immediately; a language change takes effect on the next start.

The upstream checkout stays untouched — the launcher is an upstream application too, kept as the
`upstream/craft-launcher` dependency — and the port carries the two changes it needs as patches under
`ports/craft-launcher/patches/`: the HarmonyOS system-font paths (`0001`) and a HarmonyOS platform with a
`.hap` package kind (`0002`), so a release can offer a HarmonyOS build and the asset picker never
confuses it with a desktop package. `build.ps1` applies them to the dependency, builds, and
reverses them, failing loudly when upstream changes that code. Every file the port adds is new —
`ports/craft-launcher/` (with its own `ATTRIBUTION.md`), this page, and the patches — so
`git submodule update --remote` keeps the dependency current and the CI/CD pipeline can build and
publish with no manual step. The font patch disappears once upstream accepts a font-provider seam;
the asset patch disappears once the kind is upstream.

Details pages' pictures follow the opposite route: the UI asks for them, ArkTS downloads each JPEG
from the pinned pictures repository, and the bridge copies it into a buffer Rust allocated for that
request (size-capped, JPEG-checked), so no raw pointer is read on the Rust side.

## Release discovery and installation, as built

The four host capabilities above are in `ports/craft-launcher/` and run today:

- **Discovery.** The launcher reads one Harbor feed — a JSON manifest the port publishes in its own
  release storage, pinned to the `harbor-feed` release tag — instead of asking every app for its
  latest GitHub release. An entry names the newest HarmonyOS build with its URL, size and SHA-256,
  or says the app has no build yet, so a port that failed shows "Not available here" and never
  ships an old artifact as current. `ports/craft-launcher/tools/feed` builds the manifest from a directory of
  unsigned HAPs; `ports/craft-launcher/scripts/feed.ps1` runs it. If the feed cannot be read at all, the
  launcher falls back to each app's own GitHub release, where a port may publish its HAP beside the
  desktop packages. `HARBOR_FEED_URL` (or `build.ps1 -FeedUrl`) points a developer build at a test
  feed.
- **Download and verification.** A HAP is downloaded into the app's cache with a visible progress
  bar (pause, resume, cancel), checked against the published size and SHA-256, and only then copied
  into `Download/harbor/`, the folder outside the app sandbox that both the package manager and
  HDAssistant can read.
- **Signing and installation.** The package manager installs the staged file first
  (`bm install -r -p`): it reports an exit code, so the launcher knows the install finished, and it
  needs no other app where the build is signed for this device. When the package manager refuses
  the file — a device will not take a package that is not signed for it — HDAssistant's
  `InstallerAbility` is started with it (action `ohos.want.action.viewData`, type
  `openharmony.hap`); HDAssistant owns the Huawei account and the device-bound debug Profile and
  signs the file locally, so the launcher never keeps a key or a shared signature.
- **What is installed.** A build the launcher installed is recorded in the app's own files and
  reported after a restart; the bundle manager's version is used where the signing Profile lets a
  normal app ask for another bundle's information. `bm uninstall -n` removes it. Open starts the
  app through its launch want.

The Rust backend implements the shared `Backend` contract, so the UI's normal install, update,
open, uninstall, progress and pause flows drive all of it. The shell only moves bytes, paths and
exit codes: every decision about what to fetch, what a checksum must be and when an install counts
as finished stays in `ports/craft-launcher/native/rust`, where it has unit tests.

Still outstanding: reading apps installed by other means needs
`ohos.permission.GET_BUNDLE_INFO_PRIVILEGED` in the signing Profile's ACL, which DevEco's automatic
signing requests for a declared restricted permission; the default manifest leaves it out so a
Profile without the ACL can still install the launcher. HDAssistant does not report whether its
window finished an install, so a handed-off install is confirmed through the bundle manager where
that is allowed. The in-app signing engine below (AGC login, certificate and Profile requests, a HAP
signer) would remove the HDAssistant dependency; it is the next substantial piece of work. Text
input covers US-layout characters only; a CJK IME needs a composition path.

## Remaining environment requirements

- The standalone command-line SDK is API 23, while the installed DevEco Studio SDK and MateBook Pro
  simulator image are API 26.
- `hdc` is bundled in the SDK but is not on PATH. A real HarmonyOS PC can be attached over USB or
  the network for the signing and device-install checks; the simulator needs none of that, because
  it accepts an unsigned HAP.
- Rust OHOS targets are installed and both the x86_64 and AArch64 static libraries and HAP
  cross-compile.
- The emulator exposes no wheel or trackpad device, so the `onAxisEvent` → `MouseWheel` path is
  implemented and compiled but has not been exercised with a real wheel; touch drag and every other
  input path above were checked in the simulator.
- At a window width that fits three columns, the upstream grid's cards get narrow enough that a
  card's title row clips its "BY ARTCRAFT" chip. This is the shared UI's behaviour at that width,
  not a bridge defect; the two-column width and the wider maximized window are both correct.
- Suspending and resuming the ability (screen off and on) has not been exercised.

These gaps do not change the intended workflow; they define what must be supplied or installed to
verify the device-specific signing and installation stage.

## Reference implementation and platform references

- [HDAssistant](https://gitcode.com/autoend/hdassistant) documents local HAP signing and
  installation, including `hda install` and `--keep-signed`.
- [GridCraft HarmonyOS port](https://github.com/shaliuxin/gridcraft-hmos) documents an egui/wgpu
  XComponent HAP integration and a device-tested build/install sequence.
- [Huawei NDK overview](https://developer.huawei.com/consumer/en/doc/harmonyos-guides-V13/ndk-development-overview-V13/)
  describes native library integration through HarmonyOS NDK and N-API.
- [Huawei debug Profile FAQ](https://developer.huawei.com/consumer/cn/doc/App/agc-help-releasefaq-0000001110342644/)
  states that a debug Profile only authorizes devices registered in that Profile.
