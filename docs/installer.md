# The in-app installer

Harbor installs apps itself. It does not hand a downloaded HAP to HDAssistant and does not need
HDAssistant installed; HDAssistant is a reference for the flow, not a dependency.

## Why our own installer

- A downloaded HAP is unsigned. A device refuses it, and signing is per bundle **and per device**,
  so a signed HAP cannot be published. Something on the device must request a debug certificate
  and a Profile for this device, sign the HAP locally, and install it.
- HDAssistant does that with a Huawei account. Depending on it means every user installs a second
  app, and the launcher cannot tell when an install finished (HDAssistant's installer does not
  report back). Our own installer can know.
- `bm install -r -p` already works from the app (ALLOW_USE_BM plus CUSTOM_SANDBOX in the signing
  Profile's ACL). The missing piece is the signature, not the install.

## What it is made of

1. **`InstallerAbility`** (ArkTS UIAbility in the shared HAP, one per app port). It receives a HAP
   path from the launcher, shows what is about to be installed (bundle, version, permissions), runs
   the signing step, then `bm install -r -p` and reports the result. The launcher's install job
   waits on that result, so "installed" is a fact rather than a guess.
2. **AGC account flow** (Rust, in the shared shell). A browser login with a loopback callback, the
   token exchange, then the certificate and Profile requests HDAssistant uses:
   `cn.devecostudio.huawei.com` for the account token, `connect-api.cloud.huawei.com` for the debug
   certificate, the registered device, and the Profile. The Profile is requested with the ACLs the
   HAP's module declares — including `ohos.permission.GET_BUNDLE_INFO_PRIVILEGED`, which DevEco's
   automatic signing does not offer. The debug key is generated on the device and never leaves it.
   HDAssistant's Apache-2.0 sources document the endpoints, parameters and error codes; the
   implementation is ours.
3. **HAP signer** (Rust, in the shared shell). The device expects the signature block the design
   page describes: the ZIP central directory and EOCD, the chunked SHA-256, the property blob, the
   Profile's PKCS#7 SignedData and the HAP signature's PKCS#7 SignedData, then the block rewritten
   with the EOCD offsets fixed. It can be developed and tested offline against the SDK's
   `hap-sign-tool verify-app` and against a HAP signed by DevEco.
4. **The launcher's install job** (already in place): download, size and SHA-256 check, stage into
   `Download/harbor/`, then ask the installer, poll the result, record the version.

## Signing the launcher itself

The launcher's own `GET_BUNDLE_INFO_PRIVILEGED` needs a Profile with that ACL at install time, so
the same AGC + signer code is also a small command-line tool (`harbor-sign`) that signs the
launcher HAP with a Profile that lists the ACLs its module declares. That removes the current
DevEco limitation (automatic signing does not request this permission, and adding it by hand needs
the bundle to exist in AppGallery Connect). The tool is a build-time helper for the user, not a
service: no key is committed and the account login stays on the device.

## Milestones

1. HAP signer that reproduces the block DevEco writes, verified with `hap-sign-tool verify-app`.
2. `harbor-sign` command line: sign a HAP with an existing certificate and Profile (no account).
   This alone unblocks signing a HAP whose Profile already carries the ACLs.
3. AGC client: login, debug certificate, device registration, Profile with requested ACLs.
4. `InstallerAbility` in the launcher HAP: receive, sign, `bm install`, report.
5. Launcher install job uses it and drops the HDAssistant fallback; installed-version detection
   then reads the bundle manager with the ACL.
6. The shared shell ships the same installer to every app port.

## Until then

The launcher tries `bm install -r -p` first and knows the version when it succeeds (the simulator
accepts the unsigned build). On a device, an unsigned package makes bm refuse; the current fallback
is HDAssistant, which is what this installer replaces. The `GET_BUNDLE_INFO_PRIVILEGED` declaration
stays in the manifest for the ACL-signed builds; a DevEco-signed build without that ACL refuses to
install, which is the reason the installer (and `harbor-sign`) come first.
