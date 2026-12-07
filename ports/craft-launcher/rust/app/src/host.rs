//! The request/answer channel between the launcher's Rust backend and the HarmonyOS shell.
//!
//! Rust never touches the network, the user's Download folder or the package manager itself: it
//! queues one line per request, the ArkTS shell runs it, and the answer comes back against the
//! request id. Everything that decides an outcome — what to fetch, which bytes a checksum must
//! match, when an install counts as finished — therefore stays in Rust, where it is tested, and
//! the platform code stays in ArkTS, which is the only side that can do it.

/// The largest HAP the launcher will download, verify and stage.
pub(crate) const MAX_HAP_BYTES: u64 = 512 << 20;
/// The longest single field (a path, a URL, a bundle name) a request may carry.
const MAX_FIELD: usize = 4096;

/// How a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// The answer is in the text.
    Ok,
    /// The shell could not do it (offline, a refused permission, a malformed answer).
    Failed,
    /// The user cancelled.
    Cancelled,
    /// The user paused a download; the text carries the bytes written so far.
    Paused,
}

impl Status {
    pub(crate) fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Ok,
            2 => Self::Cancelled,
            3 => Self::Paused,
            _ => Self::Failed,
        }
    }
}

/// One thing the Rust side asks the HarmonyOS shell to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Fetch a UTF-8 document: the Harbor feed, a GitHub release, `SHA256SUMS.txt`.
    Release { url: String },
    /// Download `url` into the app's cache under `key` (the app id, so a paused download resumes
    /// into the same file), starting at `offset` bytes; the answer is `<path><TAB><bytes written>`.
    Download { url: String, offset: u64, max: u64, key: String },
    /// Copy a downloaded file into the user's Download folder as `name` (the answer is the path),
    /// where a package manager outside the app sandbox can read it.
    Stage { source: String, name: String },
    /// Install a staged HAP: through the package manager first, which reports an exit code, and
    /// through HDAssistant (which signs the package for this device) when the package manager
    /// refuses it. The answer is `bm<TAB><exit code><TAB><output>` or `hda`.
    Install { path: String, bundle: String },
    /// The version of an installed bundle, or an empty string when it is not installed.
    Query { bundle: String },
    /// The installed versions of these bundles, as `<bundle><TAB><version>` lines: what the
    /// bundle manager will say, plus what the launcher recorded for its own installs.
    Installed { bundles: Vec<String> },
    /// Start an installed app.
    Launch { bundle: String },
    /// Remove an installed app.
    Uninstall { bundle: String },
    /// Show the launcher's staging folder, or one file in it, in the file manager.
    Open { path: String },
    /// Remember that this bundle was installed at this version, so a restart still reports it
    /// where the system won't let a normal app read another bundle's version.
    Remember { bundle: String, version: String },
    /// The launcher removed the bundle: forget it.
    Forget { bundle: String },
}

impl Request {
    /// `kind` then its fields, in the order the shell reads them.
    fn fields(&self) -> Vec<String> {
        match self {
            Self::Release { url } => vec!["release".into(), url.clone()],
            Self::Download { url, offset, max, key } => {
                vec!["download".into(), offset.to_string(), max.to_string(), url.clone(), key.clone()]
            }
            Self::Stage { source, name } => vec!["stage".into(), source.clone(), name.clone()],
            Self::Install { path, bundle } => vec!["install".into(), path.clone(), bundle.clone()],
            Self::Query { bundle } => vec!["query".into(), bundle.clone()],
            Self::Installed { bundles } => {
                let mut fields = vec!["installed".into()];
                fields.extend(bundles.iter().cloned());
                fields
            }
            Self::Launch { bundle } => vec!["launch".into(), bundle.clone()],
            Self::Uninstall { bundle } => vec!["uninstall".into(), bundle.clone()],
            Self::Open { path } => vec!["open".into(), path.clone()],
            Self::Remember { bundle, version } => vec!["remember".into(), bundle.clone(), version.clone()],
            Self::Forget { bundle } => vec!["forget".into(), bundle.clone()],
        }
    }
}

/// Encodes one request as `id<TAB>kind<TAB>field…`, or nothing when a field could break the line
/// (a tab, a newline or another control character) or is unreasonably long.
pub(crate) fn encode(id: u32, request: &Request) -> Option<String> {
    let fields = request.fields();
    if fields.iter().any(|field| field.len() > MAX_FIELD) {
        return None;
    }
    if fields.iter().any(|field| field.chars().any(|c| c == '\t' || c == '\n' || c == '\r' || c.is_control())) {
        return None;
    }
    Some(format!("{id}\t{}", fields.join("\t")))
}

/// One answer from the HarmonyOS shell, waiting for the backend that asked for it.
#[derive(Clone, Debug)]
pub(crate) struct HostResult {
    pub(crate) id: u32,
    pub(crate) status: Status,
    pub(crate) text: String,
}

/// A download's progress, from the shell's own byte counter.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HostProgress {
    pub(crate) id: u32,
    pub(crate) done: u64,
    pub(crate) total: u64,
}

/// What `Request::Download` answered.
pub(crate) fn download_answer(text: &str) -> Option<(String, u64)> {
    let (path, bytes) = text.split_once('\t')?;
    if path.is_empty() || path.len() > MAX_FIELD {
        return None;
    }
    Some((path.to_string(), bytes.trim().parse().ok()?))
}

/// What `Request::Install` answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InstallAnswer {
    /// HDAssistant took the file over: it signs and installs it in its own window.
    HandedOff,
    /// The package manager ran: its exit code and what it printed.
    PackageManager { code: i32, output: String },
}

pub(crate) fn install_answer(text: &str) -> Option<InstallAnswer> {
    if text.trim() == "hda" {
        return Some(InstallAnswer::HandedOff);
    }
    let mut parts = text.splitn(3, '\t');
    if parts.next()? != "bm" {
        return None;
    }
    let code = parts.next()?.trim().parse().ok()?;
    Some(InstallAnswer::PackageManager { code, output: parts.next().unwrap_or_default().to_string() })
}

/// The last non-empty line of a tool's output, which is where the reason usually is.
pub(crate) fn last_line(output: &str) -> String {
    let line = output.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
    let mut trimmed: String = line.chars().take(300).collect();
    if line.chars().count() > 300 {
        trimmed.push('…');
    }
    trimmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_keep_their_fields_in_order() {
        let id = 7;
        let line =
            encode(id, &Request::Download { url: "https://example.com/a.hap".into(), offset: 1024, max: MAX_HAP_BYTES, key: "photocraft".into() })
                .unwrap();
        assert_eq!(line, format!("7\tdownload\t1024\t{MAX_HAP_BYTES}\thttps://example.com/a.hap\tphotocraft"));
        let line = encode(id, &Request::Stage { source: "/cache/1.hap".into(), name: "photocraft-0.5.0-harmonyos-universal.hap".into() }).unwrap();
        assert_eq!(line, "7\tstage\t/cache/1.hap\tphotocraft-0.5.0-harmonyos-universal.hap");
        assert_eq!(encode(id, &Request::Open { path: String::new() }).unwrap(), "7\topen\t");
    }

    #[test]
    fn a_field_that_would_break_the_line_is_refused() {
        for bad in ["a\tb", "a\nb", "a\rb", "a\u{0}b"] {
            assert!(encode(1, &Request::Query { bundle: bad.into() }).is_none(), "{bad:?}");
        }
        assert!(encode(1, &Request::Query { bundle: "x".repeat(MAX_FIELD + 1) }).is_none());
    }

    #[test]
    fn download_answers_are_a_path_and_a_byte_count() {
        assert_eq!(download_answer("/cache/harbor/1.hap\t2048"), Some(("/cache/harbor/1.hap".into(), 2048)));
        assert_eq!(download_answer(""), None);
        assert_eq!(download_answer("/cache/harbor/1.hap"), None);
        assert_eq!(download_answer("/cache/harbor/1.hap\tmany"), None);
    }

    #[test]
    fn install_answers_say_who_installed_it() {
        assert_eq!(install_answer("hda"), Some(InstallAnswer::HandedOff));
        assert_eq!(
            install_answer("bm\t0\tinstall bundle successfully"),
            Some(InstallAnswer::PackageManager { code: 0, output: "install bundle successfully".into() })
        );
        assert_eq!(
            install_answer("bm\t1\terror: signature verification failed\nerror: install failed"),
            Some(InstallAnswer::PackageManager { code: 1, output: "error: signature verification failed\nerror: install failed".into() })
        );
        assert_eq!(install_answer("nonsense"), None);
    }

    #[test]
    fn the_last_line_of_a_tool_is_its_reason() {
        assert_eq!(last_line("starting\n\nerror: no signature\n"), "error: no signature");
        assert_eq!(last_line(""), "");
        assert_eq!(last_line(&"x".repeat(400)).chars().count(), 301);
    }
}
