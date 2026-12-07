//! The Harbor feed: the HarmonyOS port's own release manifest.
//!
//! Upstream apps publish desktop packages for Windows, macOS, Linux and FreeBSD. A HarmonyOS
//! build of an app is a separate artifact this port builds from that app's release, so the
//! launcher cannot find it by asking each app for its latest release: it reads one manifest the
//! port publishes in its own release storage. The manifest names, for every app, the newest
//! HarmonyOS build with the URL and SHA-256 the launcher verifies, or says why that app has none.
//!
//! Everything here is untrusted input: a manifest can be truncated, malformed or hostile, and a
//! rejected entry must never turn into an install link.

use artcraft_launcher_core::catalog::CraftApp;
use artcraft_launcher_core::hosted_catalog;
use artcraft_launcher_core::platform::{PackageKind, Platform, parse_asset_name, pick_asset};
use artcraft_launcher_core::release::{Asset, Release, safe_web_link, valid_file_name};
use artcraft_launcher_core::time::parse_rfc3339;
use artcraft_launcher_core::version;
use serde::Deserialize;

/// The most a feed document may be; larger answers are refused unread.
pub(crate) const MAX_FEED_BYTES: usize = 1 << 20;
const MAX_APPS: usize = 64;
const MAX_NOTES: usize = 16 * 1024;
const MAX_REASON: usize = 300;
const MAX_URL: usize = 2048;

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    apps: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    id: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    bundle: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    hap: Option<Hap>,
}

#[derive(Deserialize)]
struct Hap {
    name: String,
    url: String,
    sha256: String,
    #[serde(default)]
    size: u64,
}

/// One app's entry in a verified feed.
pub(crate) struct Entry {
    pub(crate) id: &'static str,
    /// The release the catalog shows: with the HAP as an asset when the port built one, with
    /// none when it did not (so the app reads "Not available here" rather than "Coming soon").
    pub(crate) release: Release,
    /// The bundle the harmony build installs as.
    pub(crate) bundle: String,
    /// The HAP asset, when there is a build to install.
    pub(crate) hap: Option<Asset>,
}

/// Reads a feed document for `platform`; rejects it whole rather than trusting a damaged list.
pub(crate) fn parse(bytes: &[u8], platform: Platform) -> Result<Vec<Entry>, String> {
    if bytes.len() > MAX_FEED_BYTES {
        return Err("the Harbor feed is larger than its limit".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "the Harbor feed is not UTF-8")?;
    let document: Document = serde_json::from_str(text).map_err(|_| "the Harbor feed is not valid JSON")?;
    if document.schema != 1 {
        return Err("the Harbor feed has an unsupported schema".into());
    }
    if document.apps.is_empty() || document.apps.len() > MAX_APPS {
        return Err("the Harbor feed's app count is outside the limit".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for record in document.apps {
        let Some(app) = hosted_catalog::apps().iter().find(|app| app.id == record.id) else { continue };
        if !seen.insert(app.id) {
            continue;
        }
        match entry(app, record, platform) {
            Some(entry) => entries.push(entry),
            None => continue,
        }
    }
    if entries.is_empty() {
        return Err("the Harbor feed names no app the catalog knows".into());
    }
    Ok(entries)
}

fn entry(app: &'static CraftApp, record: Record, platform: Platform) -> Option<Entry> {
    let bundle = record.bundle.unwrap_or_else(|| app.bundle_id());
    if !valid_bundle(&bundle) {
        return None;
    }
    let version_text = record.version.as_deref().filter(|text| version::parse(text).is_some()).map(str::to_string);
    let version = version_text.as_deref().and_then(version::parse);
    let tag =
        record.tag.filter(|tag| artcraft_launcher_core::release::valid_tag(tag)).or_else(|| version.as_ref().map(|version| format!("v{version}")));
    let notes = record.notes.map(|text| keep_text(&text, MAX_NOTES)).unwrap_or_default();
    let html_url = record.html_url.filter(|url| safe_web_link(url)).unwrap_or_else(|| format!("https://github.com/{}/releases", app.repo));
    let published_at = record.published_at.as_deref().and_then(parse_rfc3339);
    let name = record.name.filter(|name| !name.is_empty() && name.len() <= 120).unwrap_or_else(|| match &version_text {
        Some(version) => format!("{} {version}", app.name),
        None => app.name.to_string(),
    });
    let failed = match record.status.as_str() {
        "ok" => false,
        "failed" | "unsupported" => true,
        _ => return None,
    };
    let reason = record.reason.map(|text| keep_text(&text, MAX_REASON)).filter(|text| !text.is_empty());
    if failed {
        let Some(version) = version else {
            // Nothing release-like to show: the backend tells the UI this app has no answer yet.
            return Some(Entry { id: app.id, release: Release::default(), bundle, hap: None });
        };
        let mut notes = notes;
        if let Some(reason) = &reason {
            notes = if notes.is_empty() { format!("HarmonyOS build: {reason}") } else { format!("HarmonyOS build: {reason}\n\n{notes}") };
        }
        let release = Release {
            tag: tag.clone().unwrap_or_else(|| format!("v{version}")),
            version: Some(version),
            name,
            published_at,
            html_url,
            notes,
            prerelease: false,
            assets: Vec::new(),
        };
        return Some(Entry { id: app.id, release, bundle, hap: None });
    }
    let version = version?;
    let version_text = version_text.unwrap_or_else(|| version.to_string());
    let hap = record.hap?;
    let asset = hap_asset(app, &version_text, hap, platform)?;
    let release = Release {
        tag: tag.unwrap_or_else(|| format!("v{version}")),
        version: Some(version),
        name,
        published_at,
        html_url,
        notes,
        prerelease: false,
        assets: vec![asset.clone()],
    };
    // The UI picks the HAP from the release the same way the backend does; a manifest entry that
    // would not resolve to it here would leave a card that says "available" and installs nothing.
    let stems: Vec<&str> = app.stems().collect();
    pick_asset(&release, &stems, platform, &[PackageKind::Hap])?;
    Some(Entry { id: app.id, release, bundle, hap: Some(asset) })
}

fn hap_asset(app: &CraftApp, version: &str, hap: Hap, _platform: Platform) -> Option<Asset> {
    if !valid_file_name(&hap.name) || !hap.name.ends_with(".hap") {
        return None;
    }
    if !allowed_download(&hap.url) {
        return None;
    }
    let digest = hap.sha256.to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    if hap.size == 0 || hap.size > crate::host::MAX_HAP_BYTES {
        return None;
    }
    // The asset's own name carries the app, its version and `harmonyos-universal`: that is what
    // makes the shared asset picker choose it, on this platform and no other.
    let stems: Vec<&str> = app.stems().collect();
    let parsed = parse_asset_name(&hap.name, &stems)?;
    if parsed.kind != PackageKind::Hap || parsed.token != "harmonyos-universal" || parsed.version != version {
        return None;
    }
    Some(Asset { name: hap.name, size: hap.size, url: hap.url, sha256: Some(digest) })
}

/// A download the launcher will follow: GitHub's release storage over HTTPS, or — for a
/// developer's own loopback mirror on an emulator — plain HTTP to this machine.
fn allowed_download(url: &str) -> bool {
    if url.len() > MAX_URL || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        matches!(host, "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com")
    } else if let Some(rest) = url.strip_prefix("http://") {
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host = host.split(':').next().unwrap_or(host);
        matches!(host, "127.0.0.1" | "localhost" | "10.0.2.2")
    } else {
        false
    }
}

fn valid_bundle(bundle: &str) -> bool {
    !bundle.is_empty()
        && bundle.len() <= 128
        && !bundle.starts_with('.')
        && bundle.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

fn keep_text(text: &str, max: usize) -> String {
    text.chars().filter(|c| *c != '\u{0}').take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "8a5edab282632443219e051e4ade2d1d5bbc671c781051bf1437897cbdfea0f1";
    const HAP: &str = "photocraft-0.5.0-harmonyos-universal.hap";

    fn platform() -> Platform {
        Platform { os: artcraft_launcher_core::Os::HarmonyOs, arch: artcraft_launcher_core::Arch::Arm64 }
    }

    fn feed(entries: &str) -> String {
        format!(r#"{{"schema":1,"apps":[{entries}]}}"#)
    }

    fn hap(url: &str) -> String {
        format!(r#"{{"name":"{HAP}","url":"{url}","sha256":"{HASH}","size":1048576}}"#)
    }

    #[test]
    fn a_published_build_becomes_an_installable_release() {
        let url = "https://github.com/storytold/craft-launcher/releases/download/harbor-feed/photocraft-0.5.0-harmonyos-universal.hap";
        let text = feed(&format!(
            r#"{{"id":"photocraft","status":"ok","version":"0.5.0","tag":"v0.5.0","name":"PhotoCraft v0.5.0","published_at":"2026-10-08T14:52:50Z","html_url":"https://github.com/storytold/photocraft/releases/tag/v0.5.0","notes":"Notes","hap":{}}}"#,
            hap(url)
        ));
        let entries = parse(text.as_bytes(), platform()).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.id, "photocraft");
        assert_eq!(entry.bundle, "ai.storyteller.photocraft");
        assert_eq!(entry.release.version, Some(artcraft_launcher_core::version::Version::new(0, 5, 0)));
        assert_eq!(entry.release.published_at, Some(1_791_471_170));
        let asset = entry.hap.as_ref().unwrap();
        assert_eq!(asset.sha256.as_deref(), Some(HASH));
        assert_eq!(asset.size, 1_048_576);
        let stems: Vec<&str> = CraftApp::by_id("photocraft").unwrap().stems().collect();
        assert_eq!(pick_asset(&entry.release, &stems, platform(), &[PackageKind::Hap]).unwrap().0.name, HAP);
    }

    #[test]
    fn a_failed_port_is_listed_as_unavailable_not_current() {
        let text = feed(r#"{"id":"lightcraft","status":"failed","version":"0.6.0","tag":"v0.6.0","reason":"the OHOS build did not link"}"#);
        let entries = parse(text.as_bytes(), platform()).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert!(entry.hap.is_none());
        assert!(entry.release.assets.is_empty());
        assert_eq!(entry.release.version, Some(artcraft_launcher_core::version::Version::new(0, 6, 0)));
        assert!(entry.release.notes.contains("the OHOS build did not link"));
    }

    #[test]
    fn an_unsupported_port_without_a_version_is_kept_as_an_empty_answer() {
        let text = feed(r#"{"id":"filmcraft","status":"unsupported","reason":"no adapter yet"}"#);
        let entries = parse(text.as_bytes(), platform()).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].release.version.is_none());
        assert!(entries[0].hap.is_none());
    }

    #[test]
    fn a_damaged_or_hostile_entry_is_dropped_without_losing_the_rest() {
        let good = format!(
            r#"{{"id":"photocraft","status":"ok","version":"0.5.0","hap":{}}}"#,
            hap("https://github.com/storytold/craft-launcher/releases/download/harbor-feed/photocraft-0.5.0-harmonyos-universal.hap")
        );
        let bad = [
            // Wrong scheme or host.
            hap("http://evil.example/photocraft-0.5.0-harmonyos-universal.hap").to_string(),
            // A name that doesn't carry this app and platform.
            r#"{"name":"photocraft-0.5.0-windows-x64.msi","url":"https://github.com/a/b/c","sha256":"8a5edab282632443219e051e4ade2d1d5bbc671c781051bf1437897cbdfea0f1","size":1}"#.to_string(),
            // A checksum that isn't one.
            r#"{"name":"photocraft-0.5.0-harmonyos-universal.hap","url":"https://github.com/a/b/c","sha256":"zz","size":1}"#.to_string(),
            // A size outside the limit.
            format!(
                r#"{{"name":"{HAP}","url":"https://github.com/a/b/c","sha256":"{HASH}","size":{}}}"#,
                crate::host::MAX_HAP_BYTES + 1
            ),
            // A version that doesn't match the file's name.
            r#"{"name":"photocraft-0.4.0-harmonyos-universal.hap","url":"https://github.com/a/b/c","sha256":"8a5edab282632443219e051e4ade2d1d5bbc671c781051bf1437897cbdfea0f1","size":1}"#.to_string(),
        ];
        for bad_hap in bad {
            let text = feed(&format!(
                r#"{{"id":"photocraft","status":"ok","version":"0.5.0","hap":{bad_hap}}},{{"id":"photocraft","status":"ok","version":"0.5.0","hap":{}}}"#,
                hap("https://github.com/storytold/craft-launcher/releases/download/harbor-feed/photocraft-0.5.0-harmonyos-universal.hap")
            ));
            let entries = parse(text.as_bytes(), platform()).unwrap_or_default();
            assert!(entries.iter().all(|entry| entry.hap.as_ref().is_some_and(|a| a.url.contains("craft-launcher"))), "{bad_hap}");
            assert!(entries.len() <= 1);
        }
        let text = feed(&format!(r#"{good},{{"id":"notapp","status":"ok","version":"0.5.0","hap":{}}}"#, hap("https://github.com/a/b/c")));
        let entries = parse(text.as_bytes(), platform()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "photocraft");
    }

    #[test]
    fn a_feed_that_is_not_ours_is_refused_whole() {
        assert!(parse(b"", platform()).is_err());
        assert!(parse(b"not json", platform()).is_err());
        assert!(parse(br#"{"schema":2,"apps":[{"id":"photocraft","status":"unsupported"}]}"#.as_slice(), platform()).is_err());
        assert!(parse(br#"{"schema":1,"apps":[]}"#.as_slice(), platform()).is_err());
        assert!(parse(br#"{"schema":1,"apps":[{"id":"nobody","status":"ok"}]}"#.as_slice(), platform()).is_err());
        assert!(parse(&vec![b' '; MAX_FEED_BYTES + 1], platform()).is_err());
    }

    #[test]
    fn a_bundle_is_a_package_name_not_a_path() {
        assert!(valid_bundle("ai.storyteller.photocraft"));
        assert!(valid_bundle("org.craftsuite.harbortest"));
        for bad in ["", ".x", "a b", "a/b", "a\nb", &"a".repeat(129)] {
            assert!(!valid_bundle(bad), "{bad:?}");
        }
    }
}
