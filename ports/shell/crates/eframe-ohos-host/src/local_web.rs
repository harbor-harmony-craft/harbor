//! Ephemeral loopback static HTTP server for bundled local HTML documentation (e.g. AniCraft's
//! offline user guide), avoiding `xdg-open` and single-file sandbox restrictions on HarmonyOS.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_REQUEST_LINE: usize = 8192;
const MAX_HEADER_LINES: usize = 64;

static SERVERS: OnceLock<Mutex<HashMap<PathBuf, u16>>> = OnceLock::new();

fn servers() -> &'static Mutex<HashMap<PathBuf, u16>> {
    SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Starts (or reuses) a background loopback HTTP server rooted at `dir`, returning the bound port.
pub fn serve_directory(dir: &Path) -> Result<u16, String> {
    let root = std::fs::canonicalize(dir)
        .map_err(|e| format!("cannot resolve documentation folder {}: {e}", dir.display()))?;
    if !root.is_dir() {
        return Err(format!("not a directory: {}", root.display()));
    }
    if let Ok(map) = servers().lock()
        && let Some(&port) = map.get(&root)
    {
        return Ok(port);
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("cannot bind local documentation server: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot read bound port: {e}"))?
        .port();

    let thread_root = root.clone();
    std::thread::Builder::new()
        .name(format!("ohos-local-web-{port}"))
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let root_ref = thread_root.clone();
                let _ = std::thread::Builder::new()
                    .name("ohos-local-web-conn".to_owned())
                    .spawn(move || handle_connection(stream, &root_ref));
            }
        })
        .map_err(|e| format!("cannot start local documentation server thread: {e}"))?;

    if let Ok(mut map) = servers().lock() {
        map.insert(root, port);
    }
    Ok(port)
}

fn handle_connection(mut stream: TcpStream, root: &Path) {
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut request_line = String::new();
    let Ok(n) = reader.by_ref().take(MAX_REQUEST_LINE as u64).read_line(&mut request_line) else {
        return;
    };
    if n == 0 || n >= MAX_REQUEST_LINE {
        return;
    }
    // Drain request headers cleanly so the client receives the HTTP response without RST.
    for _ in 0..MAX_HEADER_LINES {
        let mut hdr = String::new();
        match reader.by_ref().take(MAX_REQUEST_LINE as u64).read_line(&mut hdr) {
            Ok(0) | Err(_) => break,
            Ok(_) if hdr == "\r\n" || hdr == "\n" => break,
            Ok(_) => {}
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let raw_target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        let _ = write_error(&mut stream, "405 Method Not Allowed");
        return;
    }

    let rel_path = match sanitize_request_path(raw_target) {
        Some(p) => p,
        None => {
            let _ = write_error(&mut stream, "403 Forbidden");
            return;
        }
    };

    let mut candidate = if rel_path.as_os_str().is_empty() {
        root.join("index.html")
    } else {
        root.join(&rel_path)
    };
    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }

    let Ok(canonical) = std::fs::canonicalize(&candidate) else {
        let _ = write_error(&mut stream, "404 Not Found");
        return;
    };
    if !canonical.starts_with(root) || !canonical.is_file() {
        let _ = write_error(&mut stream, "403 Forbidden");
        return;
    }

    let Ok(bytes) = std::fs::read(&canonical) else {
        let _ = write_error(&mut stream, "404 Not Found");
        return;
    };
    let content_type = content_type_for(&canonical);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    if method == "GET" {
        let _ = stream.write_all(&bytes);
    }
    let _ = stream.flush();
}

fn write_error(stream: &mut TcpStream, status: &str) -> std::io::Result<()> {
    let body = status.as_bytes();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

fn sanitize_request_path(target: &str) -> Option<PathBuf> {
    let without_frag = target.split('#').next().unwrap_or(target);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);
    let decoded = percent_decode(without_query)?;
    let trimmed = decoded.trim_start_matches('/');
    let mut out = PathBuf::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_str()?;
                if s.contains('\\') || s.contains('\0') {
                    return None;
                }
                out.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(out)
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn content_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("ico") => "image/x-icon",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Opens a local HTML file (or directory with `index.html`) through a loopback HTTP server so
/// sibling stylesheets, scripts, search indices, and `#anchor` redirects load in HarmonyOS Browser.
pub fn open_local_path(path: &Path) -> Result<(), String> {
    let is_html = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));
    if is_html
        && path.is_file()
        && let Some(parent) = path.parent()
        && let Some(file_name) = path.file_name().and_then(|n| n.to_str())
    {
        let port = serve_directory(parent)?;
        let encoded = percent_encode_segment(file_name);
        crate::request_url(&format!("http://127.0.0.1:{port}/{encoded}"));
        return Ok(());
    }
    if path.is_dir() && path.join("index.html").is_file() {
        let port = serve_directory(path)?;
        crate::request_url(&format!("http://127.0.0.1:{port}/index.html"));
        return Ok(());
    }
    crate::request_url(&path.to_string_lossy());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("harbor-local-web-{label}-{nanos}"));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn http_get(port: u16, target: &str) -> String {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
            panic!("connect failed");
        };
        let req = format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(req.as_bytes());
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        resp
    }

    #[test]
    fn serve_directory_serves_html_css_and_blocks_traversal() {
        let dir = temp_dir("serve");
        let sub = dir.join("assets");
        let _ = std::fs::create_dir_all(&sub);
        let _ = std::fs::write(dir.join("index.html"), "<h1>Guide</h1>");
        let _ = std::fs::write(sub.join("book.css"), "body { color: #111; }");

        let port = match serve_directory(&dir) {
            Ok(p) => p,
            Err(e) => panic!("serve_directory failed: {e}"),
        };

        let html = http_get(port, "/index.html?q=test");
        assert!(html.starts_with("HTTP/1.1 200 OK"), "{html}");
        assert!(html.contains("Content-Type: text/html; charset=utf-8"), "{html}");
        assert!(html.contains("<h1>Guide</h1>"), "{html}");

        let css = http_get(port, "/assets/book.css");
        assert!(css.starts_with("HTTP/1.1 200 OK"), "{css}");
        assert!(css.contains("Content-Type: text/css; charset=utf-8"), "{css}");
        assert!(css.contains("body { color: #111; }"), "{css}");

        let escaped = http_get(port, "/%2e%2e/secret.txt");
        assert!(escaped.starts_with("HTTP/1.1 403 Forbidden"), "{escaped}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
