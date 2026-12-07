//! Pure, platform-agnostic helpers mapping HarmonyOS `DocumentViewPicker` URI handles to
//! desktop-compatible virtual file paths (`/ohos-doc/<handle>/<display_name>`) plus an in-memory
//! content cache for opened/saved files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const VIRTUAL_PREFIX: &str = "/ohos-doc";

/// Builds a desktop-compatible virtual path for an ArkTS URI handle.
///
/// The path is absolute, preserves the exact display filename (`path.file_name()`) and extension
/// (`path.extension()`), and stays unique across different documents that happen to share a name.
pub fn uri_path(handle: u32, display_name: &str) -> PathBuf {
    let clean = display_name
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("Document");
    PathBuf::from(format!("{VIRTUAL_PREFIX}/{handle}/{clean}"))
}

/// Extracts the ArkTS URI handle from a virtual path produced by [`uri_path`].
pub fn parse_uri_handle(path: &Path) -> Option<u32> {
    let text = path.to_str()?;
    let rest = text.strip_prefix("/ohos-doc/")?;
    let (id_part, _) = rest.split_once('/')?;
    let id = id_part.parse::<u32>().ok()?;
    (id > 0).then_some(id)
}

/// Ensures a suggested filename carries a default extension when the caller omitted one.
pub fn ensure_extension(name: &str, default_ext: Option<&str>) -> String {
    let trimmed = name.trim();
    let base = if trimmed.is_empty() { "Untitled" } else { trimmed };
    if Path::new(base).extension().is_some() {
        return base.to_owned();
    }
    match default_ext.map(|e| e.trim().trim_start_matches('.')).filter(|e| !e.is_empty()) {
        Some(ext) => format!("{base}.{ext}"),
        None => base.to_owned(),
    }
}

/// Formats file filter extensions (e.g. `["docx", ".pdf"]`) as HarmonyOS `fileSuffixChoices`
/// comma-separated dotted extensions (`".docx,.pdf"`).
pub fn format_suffix_choices<'a>(exts: impl IntoIterator<Item = &'a str>) -> String {
    let mut out: Vec<String> = Vec::new();
    for raw in exts {
        let trimmed = raw.trim().trim_start_matches('.');
        if trimmed.is_empty() || trimmed == "*" {
            continue;
        }
        let dotted = format!(".{}", trimmed.to_ascii_lowercase());
        if !out.contains(&dotted) {
            out.push(dotted);
        }
    }
    out.join(",")
}

/// In-memory byte cache keyed by virtual path so `Files::read` works synchronously after
/// `DocumentViewPicker.select` and stays consistent across in-place `Files::write` saves.
#[derive(Default)]
pub struct DocCache {
    files: Mutex<HashMap<PathBuf, Vec<u8>>>,
}

impl DocCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, path: PathBuf, bytes: Vec<u8>) {
        if let Ok(mut map) = self.files.lock() {
            map.insert(path, bytes);
        }
    }

    pub fn read(&self, path: &Path) -> Option<Vec<u8>> {
        self.files.lock().ok()?.get(path).cloned()
    }
}

static EPHEMERAL_DROP_SLOT: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(100_000);

/// Stages incoming bytes under `<docs_root>/<slot>/<safe_name>` so external "Open with..." /
/// drag-and-drop deliveries become readable POSIX paths without traversal.
pub fn stage_file_bytes(
    docs_root: &std::path::Path,
    handle: u32,
    name: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    let slot = if handle > 0 {
        handle
    } else {
        EPHEMERAL_DROP_SLOT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    };
    let dir = docs_root.join(slot.to_string());
    std::fs::create_dir_all(&dir)?;
    let raw = std::path::Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("opened-file");
    let safe: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            other => other,
        })
        .collect();
    let final_name = if safe.is_empty() || safe == "." || safe == ".." {
        "opened-file".to_owned()
    } else {
        safe
    };
    let path = dir.join(final_name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_path_roundtrips_handle_and_preserves_filename_and_extension() {
        let p = uri_path(42, "Quarterly Report.docx");
        assert!(p.to_string_lossy().starts_with("/ohos-doc/42/"));
        #[cfg(unix)]
        assert!(p.is_absolute());
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("Quarterly Report.docx"));
        assert_eq!(p.extension().and_then(|s| s.to_str()), Some("docx"));
        assert_eq!(parse_uri_handle(&p), Some(42));
    }

    #[test]
    fn uri_path_sanitizes_separators_and_rejects_non_virtual_paths() {
        let p = uri_path(7, "folder/sub\\photo.psd");
        assert_eq!(p.file_name().and_then(|s| s.to_str()), Some("photo.psd"));
        assert_eq!(parse_uri_handle(&p), Some(7));
        assert_eq!(parse_uri_handle(Path::new("/tmp/foo.docx")), None);
        assert_eq!(parse_uri_handle(Path::new("/ohos-doc/0/bad.docx")), None);
    }

    #[test]
    fn ensure_extension_appends_only_when_missing() {
        assert_eq!(ensure_extension("123", Some("docx")), "123.docx");
        assert_eq!(ensure_extension("123", Some(".psd")), "123.psd");
        assert_eq!(ensure_extension("demo.xlsx", Some("docx")), "demo.xlsx");
        assert_eq!(ensure_extension("", Some("txt")), "Untitled.txt");
    }

    #[test]
    fn format_suffix_choices_deduplicates_and_normalizes() {
        assert_eq!(
            format_suffix_choices(["DOCX", ".docx", "pdf", "*", ""]),
            ".docx,.pdf"
        );
    }
}
