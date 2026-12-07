//! Async HAP signing runner and DevEco OAuth loopback callback server.
//! Strictly avoids `.unwrap()`, `.expect()`, and `panic!()`.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use harbor_sign::{
    SignOptions, extract_hap_meta_file, extract_profile_json, generate_p256_key_and_csr,
    parse_profile_info, sign_hap_file,
};
use serde::Serialize;

const MAX_REQUEST_BYTES: usize = 65_536;
const MAX_TOKEN_LEN: usize = 4_096;
const PORT_ATTEMPTS: i32 = 20;
const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);

const SUCCESS_PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Craft Launcher 登录</title></head><body>\
<div style=\"font-family: HarmonyOS Sans, sans-serif; padding: 32px; text-align: center;\">\
<h2>登录信息已接收</h2><p>可以关闭此页面并返回 Craft Launcher。</p>\
</div></body></html>";

const WAITING_PAGE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Craft Launcher 登录</title></head><body>\
<div style=\"font-family: HarmonyOS Sans, sans-serif; padding: 32px; text-align: center;\">\
<h2>等待认证回调</h2><p>请在浏览器中完成华为开发者账号登录。</p>\
<script>setTimeout(function(){ location.reload(); }, 2000);</script>\
</div></body></html>";

pub(crate) struct SignRunner {
    running: AtomicBool,
    output: Mutex<Option<String>>,
}

impl SignRunner {
    pub(crate) fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            output: Mutex::new(None),
        }
    }

    pub(crate) fn start(
        self: &Arc<Self>,
        in_path: String,
        out_path: String,
        key_path: String,
        cert_path: String,
        profile_path: String,
    ) -> i32 {
        if in_path.is_empty()
            || out_path.is_empty()
            || key_path.is_empty()
            || cert_path.is_empty()
            || profile_path.is_empty()
        {
            return -1;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return 0;
        }
        if let Ok(mut slot) = self.output.lock() {
            *slot = None;
        }
        let runner = Arc::clone(self);
        std::thread::spawn(move || {
            let outcome = run_sign_job(&in_path, &out_path, &key_path, &cert_path, &profile_path);
            let message = match outcome {
                Ok(()) => "ok".to_string(),
                Err(err) => format!("err:{err}"),
            };
            if let Ok(mut slot) = runner.output.lock() {
                *slot = Some(message);
            }
            runner.running.store(false, Ordering::SeqCst);
            winit::platform::ohos::request_redraw();
        });
        1
    }

    pub(crate) fn poll(&self) -> String {
        if let Ok(mut slot) = self.output.lock() {
            slot.take().unwrap_or_default()
        } else {
            String::new()
        }
    }
}

fn run_sign_job(
    in_path: &str,
    out_path: &str,
    key_path: &str,
    cert_path: &str,
    profile_path: &str,
) -> std::result::Result<(), String> {
    let key_pem = fs::read_to_string(key_path).map_err(|e| format!("read key: {e}"))?;
    let cert_pem = fs::read_to_string(cert_path).map_err(|e| format!("read cert: {e}"))?;
    let profile_bytes = fs::read(profile_path).map_err(|e| format!("read profile: {e}"))?;
    let opts = SignOptions {
        key_pem: &key_pem,
        cert_pem: &cert_pem,
        profile_bytes: &profile_bytes,
        sign_code: true,
    };
    sign_hap_file(Path::new(in_path), Path::new(out_path), &opts)
        .map_err(|e| e.to_string())
}

pub(crate) fn generate_key_csr_sync(key_path: &str, csr_path: &str, subject: &str) -> String {
    let dn = if subject.trim().is_empty() {
        "C=CN,O=HDA,OU=Debug,CN=Harmony Debug Assistant"
    } else {
        subject.trim()
    };
    let (key_pem, csr_pem) = match generate_p256_key_and_csr(dn) {
        Ok(pair) => pair,
        Err(err) => return err.to_string(),
    };
    for p in [key_path, csr_path] {
        if let Some(parent) = Path::new(p).parent().filter(|d| !d.as_os_str().is_empty()) {
            if let Err(err) = fs::create_dir_all(parent) {
                return err.to_string();
            }
        }
    }
    if let Err(err) = fs::write(key_path, key_pem) {
        return err.to_string();
    }
    if let Err(err) = fs::write(csr_path, csr_pem) {
        return err.to_string();
    }
    String::new()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectProfileOut {
    ok: bool,
    profile_type: String,
    bundle_name: String,
    app_identifier: String,
    allowed_acls: Vec<String>,
    device_ids: Vec<String>,
    not_before: Option<i64>,
    not_after: Option<i64>,
    error: String,
}

pub(crate) fn inspect_profile_sync(profile_path: &str) -> String {
    let err_json = |msg: String| -> String {
        serde_json::to_string(&InspectProfileOut {
            ok: false,
            profile_type: String::new(),
            bundle_name: String::new(),
            app_identifier: String::new(),
            allowed_acls: Vec::new(),
            device_ids: Vec::new(),
            not_before: None,
            not_after: None,
            error: msg,
        })
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"json error\"}".to_string())
    };
    let bytes = match fs::read(profile_path) {
        Ok(b) => b,
        Err(e) => return err_json(e.to_string()),
    };
    let json = match extract_profile_json(&bytes) {
        Ok(j) => j,
        Err(e) => return err_json(e.to_string()),
    };
    let info = match parse_profile_info(&json) {
        Ok(i) => i,
        Err(e) => return err_json(e.to_string()),
    };
    serde_json::to_string(&InspectProfileOut {
        ok: true,
        profile_type: info.profile_type,
        bundle_name: info.bundle_name,
        app_identifier: info.app_identifier,
        allowed_acls: info.allowed_acls,
        device_ids: info.device_ids,
        not_before: info.not_before,
        not_after: info.not_after,
        error: String::new(),
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"json error\"}".to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HapMetaOut {
    ok: bool,
    bundle_name: String,
    version_name: String,
    permissions: Vec<String>,
    acl: Vec<String>,
    error: String,
}

pub(crate) fn extract_hap_meta_sync(hap_path: &str) -> String {
    let err_json = |msg: String| -> String {
        serde_json::to_string(&HapMetaOut {
            ok: false,
            bundle_name: String::new(),
            version_name: String::new(),
            permissions: Vec::new(),
            acl: Vec::new(),
            error: msg,
        })
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"json error\"}".to_string())
    };
    match extract_hap_meta_file(Path::new(hap_path)) {
        Ok(meta) => serde_json::to_string(&HapMetaOut {
            ok: true,
            bundle_name: meta.bundle_name,
            version_name: meta.version_name,
            permissions: meta.permissions,
            acl: meta.acl,
            error: String::new(),
        })
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"json error\"}".to_string()),
        Err(e) => err_json(e.to_string()),
    }
}

pub(crate) struct OAuthServer {
    state: Mutex<OAuthState>,
}

struct OAuthState {
    stop_flag: Option<Arc<AtomicBool>>,
    result: Arc<Mutex<Option<String>>>,
}

impl OAuthServer {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(OAuthState {
                stop_flag: None,
                result: Arc::new(Mutex::new(None)),
            }),
        }
    }

    pub(crate) fn start(&self, start_port: i32, expected_state: String) -> i32 {
        self.stop();
        if expected_state.is_empty() {
            return -1;
        }
        let Some((listener, bound_port)) = bind_loopback(start_port) else {
            return -1;
        };
        if listener.set_nonblocking(true).is_err() {
            return -1;
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let result = Arc::new(Mutex::new(None));
        if let Ok(mut guard) = self.state.lock() {
            guard.stop_flag = Some(Arc::clone(&stop_flag));
            guard.result = Arc::clone(&result);
        } else {
            return -1;
        }

        std::thread::spawn(move || {
            let outcome = serve_until_token(listener, &expected_state, &stop_flag);
            if !stop_flag.load(Ordering::Relaxed) {
                if let Ok(mut slot) = result.lock() {
                    *slot = Some(outcome);
                }
                winit::platform::ohos::request_redraw();
            }
        });
        bound_port
    }

    pub(crate) fn poll(&self) -> String {
        if let Ok(guard) = self.state.lock() {
            if let Ok(mut slot) = guard.result.lock() {
                return slot.take().unwrap_or_default();
            }
        }
        String::new()
    }

    pub(crate) fn stop(&self) {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(flag) = guard.stop_flag.take() {
                flag.store(true, Ordering::Relaxed);
            }
            if let Ok(mut slot) = guard.result.lock() {
                *slot = None;
            }
        }
    }
}

fn bind_loopback(start_port: i32) -> Option<(TcpListener, i32)> {
    let base = if (1024..=65500).contains(&start_port) {
        start_port
    } else {
        3904
    };
    for port in base..base + PORT_ATTEMPTS {
        let addr = format!("127.0.0.1:{port}");
        if let Ok(listener) = TcpListener::bind(&addr) {
            return Some((listener, port));
        }
    }
    None
}

fn serve_until_token(
    listener: TcpListener,
    expected_state: &str,
    stop_flag: &AtomicBool,
) -> String {
    let deadline = Instant::now() + OAUTH_TIMEOUT;
    while !stop_flag.load(Ordering::Relaxed) {
        if Instant::now() >= deadline {
            return "err:登录超时，请重试".to_string();
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if let Some(token) = handle_client(&mut stream, expected_state) {
                    return format!("ok:{token}");
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(err) => return format!("err:回调监听失败 ({err})"),
        }
    }
    "err:已取消".to_string()
}

fn handle_client(stream: &mut TcpStream, expected_state: &str) -> Option<String> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

    let mut req = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    while req.len() < MAX_REQUEST_BYTES {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                req.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos);
                        let headers_str = String::from_utf8_lossy(&req[..pos]);
                        content_len = parse_content_length(&headers_str);
                    }
                }
                if let Some(end) = header_end {
                    if req.len() >= end + 4 + content_len {
                        break;
                    }
                }
            }
            Err(_) => break,
        }
    }

    let req_str = String::from_utf8_lossy(&req);
    let token = if req.len() < MAX_REQUEST_BYTES {
        extract_valid_callback_token(&req_str, header_end, expected_state)
    } else {
        None
    };

    let page = if token.is_some() { SUCCESS_PAGE } else { WAITING_PAGE };
    let _ = stream.write_all(page.as_bytes());
    let _ = stream.flush();
    token
}

fn parse_content_length(headers: &str) -> usize {
    for line in headers.lines().skip(1) {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return val.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    0
}

fn extract_param<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=");
    let mut offset = 0usize;
    while let Some(pos) = source[offset..].find(&needle) {
        let abs = offset + pos;
        let boundary_ok = abs == 0
            || matches!(source.as_bytes()[abs - 1], b'&' | b'?' | b' ' | b'\n');
        if boundary_ok {
            let start = abs + needle.len();
            let end = source[start..]
                .find(['&', ' ', '\r', '\n'])
                .map_or(source.len(), |i| start + i);
            let val = &source[start..end];
            if !val.is_empty() {
                return Some(val);
            }
        }
        offset = abs + needle.len();
    }
    None
}

fn extract_valid_callback_token(
    req: &str,
    header_end: Option<usize>,
    expected_state: &str,
) -> Option<String> {
    let first_line = req.lines().next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    if method != "POST" || (target != "/callback" && !target.starts_with("/callback?")) {
        return None;
    }
    let body = header_end.map_or("", |end| {
        let start = end + 4;
        req.get(start..).unwrap_or("")
    });
    let supplied = extract_param(target, "state")
        .or_else(|| extract_param(target, "code"))
        .or_else(|| extract_param(body, "state"))
        .or_else(|| extract_param(body, "code"));
    if let Some(s) = supplied {
        if s != expected_state {
            return None;
        }
    }
    if expected_state.is_empty() {
        return None;
    }
    let source = if header_end.is_some() { body } else { target };
    for key in ["tempToken", "token", "hwid_account", "access_token"] {
        if let Some(tok) = extract_param(source, key) {
            if tok.len() <= MAX_TOKEN_LEN && !tok.contains(['\r', '\n']) {
                return Some(tok.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_post_callback_token() {
        let req = "POST /callback HTTP/1.1\r\nHost: localhost\r\nContent-Length: 42\r\n\r\nstate=abc123&tempToken=tok_xyz_987&extra=1";
        let end = req.find("\r\n\r\n");
        let tok = extract_valid_callback_token(req, end, "abc123");
        assert_eq!(tok.as_deref(), Some("tok_xyz_987"));
    }

    #[test]
    fn rejects_mismatched_state() {
        let req = "POST /callback HTTP/1.1\r\nContent-Length: 39\r\n\r\nstate=wrong&tempToken=tok_xyz_987";
        let end = req.find("\r\n\r\n");
        assert_eq!(extract_valid_callback_token(req, end, "abc123"), None);
    }
}
