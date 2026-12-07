# Attribution for the HarmonyOS launcher

The port's own files are licensed like the rest of the repository (MIT OR Apache-2.0). They are
listed here rather than in the repository root's [`ATTRIBUTION.md`](../ATTRIBUTION.md) so that the
fork never edits an upstream file: upstream releases merge in without conflicts, and the build
publishes this folder as it is.

| Path | Title | Author | Source | License |
|---|---|---|---|---|
| `AppScope/resources/base/media/app_icon.svg` | Original neutral icon for the community HarmonyOS launcher | ArtCraft community port contributors | Created for this HarmonyOS port; does not use ArtCraft brand artwork | MIT OR Apache-2.0 |
| `tools/testapp/entry/src/main/resources/base/media/app_icon.png` (and its copy in `tools/testapp/AppScope/`) | Neutral placeholder icon for the install-path test package | ArtCraft community port contributors | A flat grey square generated for the test fixture; not an ArtCraft app and not its artwork | MIT OR Apache-2.0 |

The launcher's upstream assets (the app icons under `assets/app-icons/`, the ArtCraft mark and
trademark rules, the bundled fonts) are attributed in the repository root's `ATTRIBUTION.md` and
`docs/brand/`, which this port does not change.
