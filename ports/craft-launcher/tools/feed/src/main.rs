//! Builds the Harbor feed: the manifest this port publishes so the launcher can find the newest
//! HarmonyOS build of each app, with the URL and SHA-256 it downloads and verifies.
//!
//! Upstream apps publish desktop packages for Windows, macOS, Linux and FreeBSD; a HarmonyOS
//! build is a separate artifact this port produces from the same release, and this tool turns a
//! directory of them into the one document the launcher reads. The names it accepts are the ones
//! the launcher's asset picker understands:
//!
//! ```text
//! <app>-<version>-harmonyos-universal.hap
//! ```
//!
//! Every catalog app gets an entry: an `ok` one with its build, or an `unsupported` one that says
//! the app has no HarmonyOS build yet, so the catalog shows "Not available here" rather than
//! pretending a release exists. Nothing private is embedded: a feed is URLs, sizes and hashes.
//!
//! ```text
//! cargo run -- --dir dist --base-url https://github.com/me/craft-launcher/releases/download/harbor-feed --out harbor-feed.json
//! ```

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use artcraft_launcher_core::hosted_catalog;
use artcraft_launcher_core::version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The port's own release storage: the `harbor-feed` tag on the launcher's releases.
const DEFAULT_BASE_URL: &str = "https://github.com/harbor-harmony-craft/harbor/releases/download/harbor-feed";
const SUFFIX: &str = "-harmonyos-universal.hap";
const MAX_FEED_BYTES: usize = 1 << 20;

struct Arguments {
    dir: PathBuf,
    base_url: String,
    out: Option<PathBuf>,
    generated: Option<String>,
    /// Per-app bundles when a harmony build does not use the app's desktop bundle id.
    bundles: HashMap<String, String>,
}

struct Build {
    name: String,
    version: String,
    path: PathBuf,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("harbor-feed: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let Some(arguments) = parse_arguments()? else {
        print_usage();
        return Ok(());
    };
    if !allowed_base_url(&arguments.base_url) {
        return Err("--base-url must be an https address with no spaces".into());
    }
    let builds = scan(&arguments.dir)?;
    let document = build_document(&builds, &arguments.base_url, arguments.generated.as_deref(), &arguments.bundles)?;
    let mut text = serde_json::to_string_pretty(&document).map_err(|error| format!("couldn't write the feed: {error}"))?;
    text.push('\n');
    if text.len() > MAX_FEED_BYTES {
        return Err(format!("the feed would be {} bytes, past the launcher's {MAX_FEED_BYTES}-byte limit", text.len()));
    }
    match &arguments.out {
        Some(path) => std::fs::write(path, &text).map_err(|error| format!("couldn't write {}: {error}", path.display()))?,
        None => std::io::stdout().write_all(text.as_bytes()).map_err(|error| format!("couldn't write the feed: {error}"))?,
    }
    let built = builds.len();
    let total = hosted_catalog::apps().len();
    eprintln!("harbor-feed: {built} of {total} apps have a HarmonyOS build");
    Ok(())
}

fn parse_arguments() -> Result<Option<Arguments>, String> {
    let mut dir: Option<PathBuf> = None;
    let mut base_url = DEFAULT_BASE_URL.to_string();
    let mut out: Option<PathBuf> = None;
    let mut generated: Option<String> = None;
    let mut bundles: HashMap<String, String> = HashMap::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--dir" => dir = Some(PathBuf::from(require(&mut arguments, "--dir")?)),
            "--base-url" => base_url = require(&mut arguments, "--base-url")?,
            "--out" => out = Some(PathBuf::from(require(&mut arguments, "--out")?)),
            "--generated" => generated = Some(require(&mut arguments, "--generated")?),
            "--bundle" => {
                let pair = require(&mut arguments, "--bundle")?;
                let Some((app, bundle)) = pair.split_once('=') else { return Err("--bundle takes <app>=<bundle>".into()) };
                if hosted_catalog::apps().iter().all(|catalog| catalog.id != app) {
                    return Err(format!("--bundle names {app:?}, which is not a catalog app"));
                }
                if !valid_bundle(bundle) {
                    return Err(format!("--bundle names {bundle:?}, which is not a bundle id"));
                }
                bundles.insert(app.to_string(), bundle.to_string());
            }
            "--help" | "-h" => return Ok(None),
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    let Some(dir) = dir else { return Err("--dir is required (try --help)".into()) };
    Ok(Some(Arguments { dir, base_url, out, generated, bundles }))
}

fn require(arguments: &mut impl Iterator<Item = String>, name: &str) -> Result<String, String> {
    arguments.next().ok_or_else(|| format!("{name} needs a value"))
}

fn print_usage() {
    println!(
        "harbor-feed: builds the HarmonyOS port's release manifest\n\n\
         usage: harbor-feed --dir <directory> [--base-url <url>] [--out <file>] [--generated <rfc3339>]\n\
         [--bundle <app>=<bundle> ...]\n\n\
         Every file named <app>-<version>-harmonyos-universal.hap in the directory becomes that\n\
         app's newest build; every other catalog app is listed as having no HarmonyOS build.\n\
         The default --base-url is {DEFAULT_BASE_URL}."
    );
}

/// The builds in `dir`, newest per app.
fn scan(dir: &Path) -> Result<HashMap<&'static str, Build>, String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("couldn't read {}: {error}", dir.display()))?;
    let mut builds: HashMap<&'static str, Build> = HashMap::new();
    for entry in entries {
        let entry = entry.map_err(|error| format!("couldn't read {}: {error}", dir.display()))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
        let Some((app, version)) = parse_name(name) else { continue };
        match builds.get(app) {
            Some(existing) if !newer(version, &existing.version) => {}
            _ => {
                builds.insert(app, Build { name: name.to_string(), version: version.to_string(), path: path.clone() });
            }
        }
    }
    Ok(builds)
}

/// An app id and its version from `<app>-<version>-harmonyos-universal.hap`, when the name carries
/// a catalog app and a version the launcher can compare.
fn parse_name(name: &str) -> Option<(&'static str, &str)> {
    let base = name.strip_suffix(SUFFIX)?;
    for app in hosted_catalog::apps() {
        for stem in app.stems() {
            let Some(rest) = base.strip_prefix(stem) else { continue };
            let Some(rest) = rest.strip_prefix('-') else { continue };
            if version::parse(rest).is_some() {
                return Some((app.id, rest));
            }
        }
    }
    None
}

fn newer(candidate: &str, current: &str) -> bool {
    match (version::parse(candidate), version::parse(current)) {
        (Some(candidate), Some(current)) => artcraft_launcher_core::version::is_newer(&candidate, &current),
        _ => false,
    }
}

fn build_document(
    builds: &HashMap<&'static str, Build>,
    base_url: &str,
    generated: Option<&str>,
    bundles: &HashMap<String, String>,
) -> Result<Value, String> {
    let mut apps = Vec::new();
    for app in hosted_catalog::apps() {
        let Some(build) = builds.get(app.id) else {
            apps.push(json!({
                "id": app.id,
                "status": "unsupported",
                "reason": format!("no HarmonyOS build of {} is published yet", app.name),
            }));
            continue;
        };
        let (sha256, size) = digest(&build.path)?;
        let tag = format!("v{}", build.version);
        apps.push(json!({
            "id": app.id,
            "status": "ok",
            "version": build.version,
            "tag": tag,
            "name": format!("{} {}", app.name, build.version),
            "html_url": format!("{}/tag/{tag}", app.releases_url()),
            "bundle": bundles.get(app.id).cloned().unwrap_or_else(|| app.bundle_id()),
            "hap": {
                "name": build.name,
                "url": format!("{}/{}", base_url.trim_end_matches('/'), build.name),
                "sha256": sha256,
                "size": size,
            },
        }));
    }
    let mut document = json!({ "schema": 1, "apps": apps });
    if let Some(generated) = generated {
        document["generated"] = json!(generated);
    }
    Ok(document)
}

/// The lowercase SHA-256 and the byte count of a file, read in chunks so a large HAP is fine.
fn digest(path: &Path) -> Result<(String, u64), String> {
    let file = File::open(path).map_err(|error| format!("couldn't read {}: {error}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut size = 0_u64;
    loop {
        let read = reader.read(&mut buffer).map_err(|error| format!("couldn't read {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        size = size.saturating_add(read as u64);
    }
    Ok((format!("{:x}", hasher.finalize()), size))
}

fn valid_bundle(bundle: &str) -> bool {
    !bundle.is_empty()
        && bundle.len() <= 128
        && !bundle.starts_with('.')
        && bundle.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// An address the launcher will download from: HTTPS everywhere, or plain HTTP to this machine
/// for a developer's own test feed on an emulator.
fn allowed_base_url(url: &str) -> bool {
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        return !authority.is_empty();
    }
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default().split(':').next().unwrap_or_default();
    matches!(host, "127.0.0.1" | "localhost" | "10.0.2.2")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_carry_a_catalog_app_and_a_version() {
        assert_eq!(parse_name("photocraft-0.5.0-harmonyos-universal.hap"), Some(("photocraft", "0.5.0")));
        assert_eq!(parse_name("pdfcraft-0.2.1-harmonyos-universal.hap"), Some(("pdfcraft", "0.2.1")));
        assert_eq!(parse_name("printcraft-0.2.1-harmonyos-universal.hap"), Some(("pdfcraft", "0.2.1")));
        assert_eq!(parse_name("photocraft-0.5.0-windows-x64.msi"), None);
        assert_eq!(parse_name("unknown-1.0.0-harmonyos-universal.hap"), None);
        assert_eq!(parse_name("photocraft-notaversion-harmonyos-universal.hap"), None);
    }

    #[test]
    fn only_plain_https_addresses_are_accepted() {
        assert!(allowed_base_url("https://github.com/me/releases/download/harbor-feed"));
        assert!(allowed_base_url("http://127.0.0.1:8765"));
        assert!(allowed_base_url("http://10.0.2.2:8765"));
        for bad in ["http://github.com/x", "https://", "https://example.com/a b", "file:///etc/passwd"] {
            assert!(!allowed_base_url(bad), "{bad}");
        }
    }

    #[test]
    fn a_feed_lists_every_app_and_hashes_each_build() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("feed-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let hap = dir.join("photocraft-0.5.0-harmonyos-universal.hap");
        std::fs::write(&hap, b"hap").unwrap();
        let builds = scan(&dir).unwrap();
        let document = build_document(&builds, "https://github.com/me/x", None, &HashMap::new()).unwrap();
        let apps = document["apps"].as_array().unwrap();
        assert_eq!(apps.len(), hosted_catalog::apps().len());
        let photocraft = apps.iter().find(|app| app["id"] == "photocraft").unwrap();
        assert_eq!(photocraft["status"], "ok");
        assert_eq!(photocraft["version"], "0.5.0");
        assert_eq!(photocraft["hap"]["sha256"], "5038589b74f95666d74782cea99a54d39e540d63009d4755cefae536624d5708");
        assert_eq!(photocraft["hap"]["url"], "https://github.com/me/x/photocraft-0.5.0-harmonyos-universal.hap");
        let lightcraft = apps.iter().find(|app| app["id"] == "lightcraft").unwrap();
        assert_eq!(lightcraft["status"], "unsupported");
        let _ = std::fs::remove_file(&hap);
        let _ = std::fs::remove_dir(&dir);
    }
}
