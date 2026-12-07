//! In-app Harbor update feed helpers backed by ArkTS `@kit.NetworkKit` HTTP fetches.

use std::cmp::Ordering;
use std::time::Duration;

use serde::Deserialize;

pub const DEFAULT_FEED_URL: &str =
    "https://github.com/harbor-harmony-craft/harbor/releases/download/harbor-feed/harbor-feed.json";
pub const DEFAULT_RELEASE_PAGE: &str =
    "https://github.com/harbor-harmony-craft/harbor/releases/tag/harbor-feed";

const FETCH_TIMEOUT: Duration = Duration::from_secs(25);

/// Release feed URL used by Harbor Craft apps on HarmonyOS.
pub fn feed_url() -> &'static str {
    option_env!("HARBOR_FEED_URL").unwrap_or(DEFAULT_FEED_URL)
}

/// Effective HAP version (`AppScope/app.json5` `versionName` passed as `HARBOR_APP_VERSION` at
/// build time, falling back to the Cargo crate version when unset).
pub fn effective_version(fallback: &str) -> &str {
    match option_env!("HARBOR_APP_VERSION") {
        Some(v) if !v.is_empty() => v,
        _ => fallback,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarborRelease {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub html_url: String,
    pub notes: String,
}

#[derive(Deserialize)]
struct FeedDocument {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    apps: Vec<FeedAppRecord>,
}

#[derive(Deserialize)]
struct FeedAppRecord {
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
    html_url: Option<String>,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedSemver<'a> {
    core: (u64, u64, u64),
    pre: Vec<&'a str>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemver<'_>> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = stripped.split('+').next()?;
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (without_build, None),
    };
    let mut parts = core_str.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        Some(p) if !p.is_empty() => p.split('.').collect(),
        Some(_) => return None,
        None => Vec::new(),
    };
    Some(ParsedSemver {
        core: (major, minor, patch),
        pre,
    })
}

fn cmp_pre_ident(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        (Ok(_), Err(_)) => Ordering::Less,
        (Err(_), Ok(_)) => Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

fn cmp_semver(a: &ParsedSemver<'_>, b: &ParsedSemver<'_>) -> Ordering {
    match a.core.cmp(&b.core) {
        Ordering::Equal => match (a.pre.is_empty(), b.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (ia, ib) in a.pre.iter().zip(b.pre.iter()) {
                    let ord = cmp_pre_ident(ia, ib);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.pre.len().cmp(&b.pre.len())
            }
        },
        other => other,
    }
}

/// Returns `true` when `candidate` is strictly newer than `current` under SemVer rules.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    let (Some(cand), Some(cur)) = (parse_semver(candidate), parse_semver(current)) else {
        return false;
    };
    cmp_semver(&cand, &cur) == Ordering::Greater
}

/// Parses `harbor-feed.json` and extracts the newest available entry for `app_id`, if present
/// with `status == "ok"` and a valid version string.
pub fn parse_app_release(json: &str, app_id: &str) -> Result<Option<HarborRelease>, String> {
    let doc: FeedDocument =
        serde_json::from_str(json).map_err(|e| format!("invalid Harbor feed JSON: {e}"))?;
    if doc.schema != 1 {
        return Err(format!("unsupported Harbor feed schema {}", doc.schema));
    }
    for rec in doc.apps {
        if !rec.id.eq_ignore_ascii_case(app_id) {
            continue;
        }
        if rec.status != "ok" {
            return Ok(None);
        }
        let Some(version) = rec
            .version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty() && parse_semver(v).is_some())
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let tag = rec
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("v{version}"));
        let name = rec
            .name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{app_id} {tag}"));
        let html_url = rec
            .html_url
            .as_deref()
            .map(str::trim)
            .filter(|u| u.starts_with("https://"))
            .map(str::to_owned)
            .unwrap_or_else(|| DEFAULT_RELEASE_PAGE.to_owned());
        let notes = rec.notes.unwrap_or_default();
        return Ok(Some(HarborRelease {
            tag,
            version,
            name,
            html_url,
            notes,
        }));
    }
    Ok(None)
}

/// Fetches the Harbor feed and returns `(tag, version, name, html_url, notes)` for `app_id`
/// unconditionally (for callers like MailCraft that compare versions on their own).
pub fn fetch_app_latest_tuple(
    app_id: &str,
) -> Result<Option<(String, String, String, String, String)>, String> {
    let body = crate::fetch_url_blocking(feed_url(), FETCH_TIMEOUT)?;
    let Some(rel) = parse_app_release(&body, app_id)? else {
        return Ok(None);
    };
    Ok(Some((rel.tag, rel.version, rel.name, rel.html_url, rel.notes)))
}

/// Fetches the Harbor feed and returns `(tag, version, name, html_url, notes)` if a newer release
/// than `current_version` (overridden by `HARBOR_APP_VERSION` when built via `build-port`) is
/// available for `app_id`.
pub fn check_app_update_tuple(
    app_id: &str,
    current_version: &str,
) -> Result<Option<(String, String, String, String, String)>, String> {
    let body = crate::fetch_url_blocking(feed_url(), FETCH_TIMEOUT)?;
    let Some(rel) = parse_app_release(&body, app_id)? else {
        return Ok(None);
    };
    let running = effective_version(current_version);
    if !is_newer_version(&rel.version, running) {
        return Ok(None);
    }
    Ok(Some((rel.tag, rel.version, rel.name, rel.html_url, rel.notes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_app_release_extracts_ok_entry_with_defaults() {
        let json = r#"{
            "schema": 1,
            "apps": [
                {"id": "other", "status": "ok", "version": "1.0.0"},
                {"id": "PhotoCraft", "status": "ok", "version": "0.18.0", "notes": "Fixes"}
            ]
        }"#;
        let rel = parse_app_release(json, "photocraft")
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("expected release"));
        assert_eq!(rel.tag, "v0.18.0");
        assert_eq!(rel.version, "0.18.0");
        assert_eq!(rel.name, "photocraft v0.18.0");
        assert_eq!(rel.html_url, DEFAULT_RELEASE_PAGE);
        assert_eq!(rel.notes, "Fixes");
    }

    #[test]
    fn parse_app_release_skips_non_ok_and_rejects_bad_schema() {
        let non_ok = r#"{"schema":1,"apps":[{"id":"anicraft","status":"missing","version":"0.2.0"}]}"#;
        assert_eq!(parse_app_release(non_ok, "anicraft"), Ok(None));

        let missing = r#"{"schema":1,"apps":[]}"#;
        assert_eq!(parse_app_release(missing, "anicraft"), Ok(None));

        let bad_schema = r#"{"schema":2,"apps":[]}"#;
        assert!(parse_app_release(bad_schema, "anicraft").is_err());
    }

    #[test]
    fn semver_ordering_handles_prefixes_builds_and_prereleases() {
        assert!(is_newer_version("0.19.0", "0.18.0"));
        assert!(is_newer_version("v0.19.0", "0.18.0"));
        assert!(!is_newer_version("0.18.0", "0.18.0"));
        assert!(!is_newer_version("0.17.9", "0.18.0"));
        assert!(is_newer_version("0.18.0", "0.18.0-rc.1"));
        assert!(!is_newer_version("0.18.0-rc.1", "0.18.0"));
        assert!(is_newer_version("0.18.0-rc.2", "0.18.0-rc.1"));
        assert!(is_newer_version("0.18.0-rc.10", "0.18.0-rc.2"));
        assert!(!is_newer_version("0.18.0+build.5", "0.18.0"));
    }
}
