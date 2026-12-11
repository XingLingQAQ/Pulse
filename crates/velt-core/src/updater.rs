//! Update downloads, exclusive staging and readiness-checked native replacement.

use crate::file_ops::{
    StagingDir, atomic_write, move_file, random_name, reject_reparse_path, write_new,
};
use std::ffi::c_void;
use std::fs;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateEventW, EVENT_MODIFY_STATE, OpenEventW,
    PROCESS_CREATION_FLAGS, SetEvent, WaitForSingleObject,
};

use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, PWSTR, w};

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/XingLingQAQ/Velt/releases/latest";
const GITHUB_LATEST_WEB_URL: &str = "https://github.com/XingLingQAQ/Velt/releases/latest";
const GITHUB_TAGS_URL: &str = "https://api.github.com/repos/XingLingQAQ/Velt/tags?per_page=5";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub body_summary: String,
    pub download_url: Option<String>,
    pub asset_size_bytes: Option<u64>,
    pub published_at: Option<String>,
    pub prerelease: Option<bool>,
    pub is_newer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

pub fn parse_semver(version: &str) -> Option<SemVer> {
    let trimmed = version.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

fn current_arch_suffix() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "-arm64.exe"
    } else {
        "-x64.exe"
    }
}

use crate::to_wide_null;

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: self.0 is a valid WinHTTP handle owned by this wrapper.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_win32_error_code() -> u32 {
    // SAFETY: GetLastError has no preconditions.
    unsafe { windows::Win32::Foundation::GetLastError().0 }
}

fn last_win32_error() -> String {
    let code = last_win32_error_code();
    format!("Win32 错误 {code}")
}

fn is_retryable_winhttp_error(code: u32) -> bool {
    matches!(
        code,
        12002 // ERROR_WINHTTP_TIMEOUT
            | 12007 // ERROR_WINHTTP_NAME_NOT_RESOLVED
            | 12029 // ERROR_WINHTTP_CANNOT_CONNECT
            | 12030 // ERROR_WINHTTP_CONNECTION_ERROR
            | 12031 // ERROR_WINHTTP_RESEND_REQUEST
            | 12152 // ERROR_WINHTTP_INVALID_SERVER_RESPONSE
            | 12175 // ERROR_WINHTTP_SECURE_FAILURE
            | 12180 // ERROR_WINHTTP_AUTODETECTION_FAILED
    )
}

struct ParsedUrl {
    host: String,
    path_and_query: String,
    port: u16,
    is_https: bool,
}

fn crack_url(url: &str) -> Result<ParsedUrl, String> {
    let wide: Vec<u16> = url.encode_utf16().collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 1024];
    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };
    // SAFETY: wide is NUL-terminated and all output buffers are valid with matching lengths.
    unsafe {
        WinHttpCrackUrl(&wide, 0, &mut comps).map_err(|_| last_win32_error())?;
    }
    let host = String::from_utf16_lossy(&host_buf[..comps.dwHostNameLength as usize]);
    let path = String::from_utf16_lossy(&path_buf[..comps.dwUrlPathLength as usize]);
    let extra = String::from_utf16_lossy(&extra_buf[..comps.dwExtraInfoLength as usize]);
    let mut path_and_query = if path.is_empty() {
        "/".to_owned()
    } else {
        path
    };
    path_and_query.push_str(&extra);
    Ok(ParsedUrl {
        host,
        path_and_query,
        port: comps.nPort,
        is_https: comps.nScheme.0 == 2,
    })
}

fn winhttp_get_bytes_with_proxy(
    parsed: &ParsedUrl,
    accept: Option<&str>,
    access_type: WINHTTP_ACCESS_TYPE,
) -> Result<(u32, Vec<u8>), (u32, String)> {
    let agent = to_wide_null(concat!("Velt/", env!("CARGO_PKG_VERSION")));
    // SAFETY: Standard WinHTTP synchronous GET sequence with RAII handle cleanup.
    unsafe {
        let session = WinHttpHandle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access_type,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }
        let _ = WinHttpSetTimeouts(session.0, 5_000, 5_000, 15_000, 15_000);

        let host_w = to_wide_null(&parsed.host);
        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ));
        if connect.0.is_null() {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }

        let path_w = to_wide_null(&parsed.path_and_query);
        let flags = if parsed.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpHandle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }

        let headers_w: Option<Vec<u16>> =
            accept.map(|a| format!("Accept: {a}\r\n").encode_utf16().collect());
        let headers_slice: Option<&[u16]> = headers_w.as_deref();
        if WinHttpSendRequest(request.0, headers_slice, None, 0, 0, 0).is_err() {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()).is_err() {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast::<c_void>()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .is_err()
        {
            let code = last_win32_error_code();
            return Err((code, format!("Win32 错误 {code}")));
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut avail).is_err() {
                let code = last_win32_error_code();
                return Err((code, format!("Win32 错误 {code}")));
            }
            if avail == 0 {
                break;
            }
            let chunk_len = avail.min(64 * 1024) as usize;
            let start = out.len();
            out.resize(start + chunk_len, 0);
            let mut read: u32 = 0;
            if WinHttpReadData(
                request.0,
                out[start..].as_mut_ptr().cast::<c_void>(),
                chunk_len as u32,
                &mut read,
            )
            .is_err()
            {
                let code = last_win32_error_code();
                return Err((code, format!("Win32 错误 {code}")));
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Ok((status, out))
    }
}

fn winhttp_get_bytes(url: &str, accept: Option<&str>) -> Result<(u32, Vec<u8>), String> {
    let parsed = crack_url(url)?;
    let modes = [
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ACCESS_TYPE_NO_PROXY,
    ];
    let mut last_err = String::new();
    for (idx, mode) in modes.into_iter().enumerate() {
        match winhttp_get_bytes_with_proxy(&parsed, accept, mode) {
            Ok(ok) => return Ok(ok),
            Err((code, msg)) => {
                last_err = msg;
                if idx + 1 < modes.len() && is_retryable_winhttp_error(code) {
                    continue;
                }
                if idx == 0 && !is_retryable_winhttp_error(code) {
                    // WinHttpOpen with AUTOMATIC_PROXY can fail on some systems; try DEFAULT_PROXY once.
                    continue;
                }
                break;
            }
        }
    }
    Err(last_err)
}

fn unescape_json_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16)
                    && let Some(ch) = char::from_u32(code)
                {
                    out.push(ch);
                }
            }
            Some(other) => out.push(other),
            None => break,
        }
    }
    out
}

fn find_json_string_from(json: &str, key: &str, start_at: usize) -> Option<(String, usize)> {
    let needle = format!("\"{key}\"");
    let mut pos = start_at;
    while let Some(found) = json[pos..].find(&needle) {
        let after_key = pos + found + needle.len();
        let rest = json[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_rest = after_colon.trim_start();
            if let Some(after_quote) = val_rest.strip_prefix('"') {
                let mut escaped = false;
                for (i, ch) in after_quote.char_indices() {
                    if escaped {
                        escaped = false;
                        continue;
                    }
                    if ch == '\\' {
                        escaped = true;
                        continue;
                    }
                    if ch == '"' {
                        let raw = &after_quote[..i];
                        let abs_end = json.len() - after_quote.len() + i + 1;
                        return Some((unescape_json_string(raw), abs_end));
                    }
                }
            }
        }
        pos = after_key;
    }
    None
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    find_json_string_from(json, key, 0).map(|(s, _)| s)
}

fn find_top_level_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let key_bytes = key.as_bytes();
    let mut i = 0;
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'{' | b'[' => {
                depth += 1;
                i += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                if depth == 1 {
                    let key_start = i + 1;
                    let key_end = key_start + key_bytes.len();
                    if key_end < bytes.len()
                        && &bytes[key_start..key_end] == key_bytes
                        && bytes[key_end] == b'"'
                    {
                        let mut j = key_end + 1;
                        while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == b':' {
                            return Some(json[j + 1..].trim_start());
                        }
                    }
                }
                in_str = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_leading_json_string(val_rest: &str) -> Option<String> {
    let after_quote = val_rest.strip_prefix('"')?;
    let mut escaped = false;
    for (i, ch) in after_quote.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            return Some(unescape_json_string(&after_quote[..i]));
        }
    }
    None
}

fn extract_top_level_string(json: &str, key: &str) -> Option<String> {
    parse_leading_json_string(find_top_level_value(json, key)?)
}

fn extract_top_level_bool(json: &str, key: &str) -> Option<bool> {
    let rest = find_top_level_value(json, key)?;
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_top_level_u64(json: &str, key: &str) -> Option<u64> {
    let rest = find_top_level_value(json, key)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse::<u64>().ok()
}

fn extract_matching_asset(json: &str, suffix: &str) -> (Option<String>, Option<u64>) {
    let Some(assets_rest) = find_top_level_value(json, "assets") else {
        return (None, None);
    };
    if !assets_rest.starts_with('[') {
        return (None, None);
    }
    let bytes = assets_rest.as_bytes();
    let mut i = 1;
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0i32;
    let mut obj_start: Option<usize> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => {
                if depth == 0 {
                    obj_start = Some(i);
                }
                depth += 1;
            }
            b'}' => {
                depth -= 1;
                if depth == 0
                    && let Some(start) = obj_start.take()
                {
                    let obj = &assets_rest[start..=i];
                    if let Some(url) = extract_top_level_string(obj, "browser_download_url")
                        && url.ends_with(suffix)
                        && !url.ends_with("-setup.exe")
                    {
                        let size = extract_top_level_u64(obj, "size");
                        return (Some(url), size);
                    }
                }
            }
            b']' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    (None, None)
}

fn strip_markdown_line(line: &str) -> String {
    let mut s = line.trim();
    // Strip leading heading hashes (#, ##, ### ...)
    s = s.trim_start_matches('#').trim_start();
    // Strip blockquote marker
    while let Some(rest) = s.strip_prefix('>') {
        s = rest.trim_start();
    }
    // Strip unordered list bullets (-, *, +)
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        s = rest.trim_start();
    } else {
        // Strip ordered list prefix like "1. " or "12) "
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 {
            let after_digits = &s[digits..];
            if let Some(rest) = after_digits
                .strip_prefix(". ")
                .or_else(|| after_digits.strip_prefix(") "))
            {
                s = rest.trim_start();
            }
        }
    }
    // Remove simple inline markdown wrappers (**, __, `)
    s.replace("**", "").replace("__", "").replace('`', "")
}

fn summarize_release_body(body: &str) -> String {
    let first_lines: Vec<String> = body
        .lines()
        .map(strip_markdown_line)
        .filter(|l| !l.is_empty())
        .take(2)
        .collect();
    let joined = first_lines.join(" · ");
    let mut out = String::new();
    for ch in joined.chars().take(120) {
        out.push(ch);
    }
    if joined.chars().count() > 120 {
        out.push('…');
    }
    out
}

pub(crate) fn parse_latest_release_json(
    json: &str,
    current_version: &str,
    arch_suffix: &str,
) -> Option<ReleaseInfo> {
    let tag_name = extract_top_level_string(json, "tag_name")
        .or_else(|| extract_json_string(json, "tag_name"))?;
    let html_url = extract_top_level_string(json, "html_url")
        .or_else(|| extract_json_string(json, "html_url"))
        .unwrap_or_else(|| format!("https://github.com/XingLingQAQ/Velt/releases/tag/{tag_name}"));
    let body = extract_top_level_string(json, "body")
        .or_else(|| extract_json_string(json, "body"))
        .unwrap_or_default();
    let published_at = extract_top_level_string(json, "published_at");
    let prerelease = extract_top_level_bool(json, "prerelease");
    let (download_url, asset_size_bytes) = extract_matching_asset(json, arch_suffix);
    let is_newer = is_newer_version(current_version, &tag_name);
    Some(ReleaseInfo {
        tag_name,
        html_url,
        body_summary: summarize_release_body(&body),
        download_url,
        asset_size_bytes,
        published_at,
        prerelease,
        is_newer,
    })
}

pub(crate) fn parse_tags_json(json: &str, current_version: &str) -> Option<ReleaseInfo> {
    let tag_name = extract_json_string(json, "name")?;
    let is_newer = is_newer_version(current_version, &tag_name);
    Some(ReleaseInfo {
        html_url: format!("https://github.com/XingLingQAQ/Velt/releases/tag/{tag_name}"),
        tag_name,
        body_summary: String::new(),
        download_url: None,
        asset_size_bytes: None,
        published_at: None,
        prerelease: None,
        is_newer,
    })
}

pub(crate) fn parse_latest_release_html(
    html: &str,
    current_version: &str,
    arch_suffix: &str,
) -> Option<ReleaseInfo> {
    let needle = "/XingLingQAQ/Velt/releases/tag/";
    let pos = html.find(needle)?;
    let rest = &html[pos + needle.len()..];
    let end = rest
        .find(|c: char| matches!(c, '"' | '\'' | '<' | '?' | '#' | '/' | '&') || c.is_whitespace())
        .unwrap_or(rest.len());
    let tag_name = rest[..end].trim();
    if tag_name.is_empty() || parse_semver(tag_name).is_none() {
        return None;
    }
    let tag = tag_name.to_owned();
    let is_newer = is_newer_version(current_version, &tag);
    Some(ReleaseInfo {
        html_url: format!("https://github.com/XingLingQAQ/Velt/releases/tag/{tag}"),
        download_url: Some(format!(
            "https://github.com/XingLingQAQ/Velt/releases/download/{tag}/velt-{tag}{arch_suffix}"
        )),
        tag_name: tag,
        body_summary: String::new(),
        asset_size_bytes: None,
        published_at: None,
        prerelease: None,
        is_newer,
    })
}

pub fn check_latest_release(current_version: &str) -> Result<ReleaseInfo, String> {
    let (status, bytes) = winhttp_get_bytes(
        GITHUB_LATEST_RELEASE_URL,
        Some("application/vnd.github+json"),
    )?;
    if status == 200 {
        let text = String::from_utf8_lossy(&bytes);
        if let Some(info) = parse_latest_release_json(&text, current_version, current_arch_suffix())
        {
            return Ok(info);
        }
    } else if status == 403 || status == 429 {
        let (web_status, web_bytes) = winhttp_get_bytes(GITHUB_LATEST_WEB_URL, Some("text/html"))?;
        if web_status == 200 {
            let html = String::from_utf8_lossy(&web_bytes);
            if let Some(info) =
                parse_latest_release_html(&html, current_version, current_arch_suffix())
            {
                return Ok(info);
            }
        }
        return Err(format!("GitHub API 返回 HTTP {status}"));
    } else if status != 404 {
        return Err(format!("GitHub API 返回 HTTP {status}"));
    }

    let (tag_status, tag_bytes) =
        winhttp_get_bytes(GITHUB_TAGS_URL, Some("application/vnd.github+json"))?;
    if tag_status != 200 {
        return Err(format!("检查更新失败（HTTP {tag_status}）"));
    }
    let text = String::from_utf8_lossy(&tag_bytes);
    parse_tags_json(&text, current_version).ok_or_else(|| "未解析到可用版本信息".to_owned())
}

pub fn download_and_apply_update(download_url: &str) -> Result<PathBuf, String> {
    let (status, bytes) = winhttp_get_bytes(download_url, None)?;
    if status != 200 {
        return Err(format!("下载更新失败（HTTP {status}）"));
    }
    if bytes.len() < 64 || &bytes[..2] != b"MZ" {
        return Err("下载文件校验失败：非有效 Windows 可执行文件".to_owned());
    }
    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = StagingDir::create(&std::env::temp_dir()).map_err(|e| e.to_string())?;
    protect_update_directory(&dir.path)?;
    let new_exe = dir.path.join("velt-new.exe");
    write_new(&new_exe, &bytes).map_err(|e| e.to_string())?;
    let helper = dir.path.join("apply-update.exe");
    write_new(&helper, &fs::read(&current_exe).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    crate::native_process::spawn(
        &helper,
        &[
            std::ffi::OsStr::new("--apply-update"),
            current_exe.as_os_str(),
            std::ffi::OsStr::new(&std::process::id().to_string()),
        ],
        CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP,
        None,
    )
    .map_err(|e| e.to_string())?;
    Ok(new_exe)
}

fn protect_update_directory(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        SetFileSecurityW,
    };
    let sddl = if crate::is_elevated() {
        w!("D:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)")
    } else {
        w!("D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)")
    };
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: sddl is terminated; descriptor receives a LocalAlloc-owned security descriptor.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl,
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .map_err(|e| e.to_string())?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: the staging directory is pinned against replacement and descriptor is valid.
    let result = unsafe {
        SetFileSecurityW(
            PCWSTR(wide.as_ptr()),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        )
    }
    .ok();
    // SAFETY: conversion allocated descriptor with LocalAlloc; the synchronous call is complete.
    let _ = unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    result.map_err(|e| e.to_string())
}

const UPDATE_READY_ENV: &str = "VELT_UPDATE_READY_EVENT";

/// Called only after the new application's first paint and instance takeover.
pub fn signal_update_ready() {
    let Ok(name) = std::env::var(UPDATE_READY_ENV) else {
        return;
    };
    if !name.starts_with("Local\\VeltUpdate-") {
        return;
    }
    let name = to_wide_null(&name);
    // SAFETY: name is terminated; only signaling rights are requested on an existing event.
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) })
    else {
        return;
    };
    // SAFETY: OpenEventW transferred a unique event handle.
    let _event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    // SAFETY: event is live with EVENT_MODIFY_STATE access.
    let _ = unsafe { SetEvent(event) };
}

fn replace_and_start(
    current: &Path,
    bytes: &[u8],
    backup: &Path,
    start: impl FnOnce() -> Result<bool, String>,
) -> Result<(), String> {
    reject_reparse_path(current).map_err(|e| e.to_string())?;
    // A running image can be renamed, but cannot be replaced in place.
    move_file(current, backup, false).map_err(|e| e.to_string())?;
    if let Err(error) = atomic_write(current, bytes) {
        move_file(backup, current, false).map_err(|e| e.to_string())?;
        return Err(error.to_string());
    }
    match start() {
        Ok(true) => fs::remove_file(backup).map_err(|e| e.to_string()),
        Ok(false) => Err(format!("新版尚未就绪，旧版本已保留在 {}", backup.display())),
        Err(error) => {
            let original = fs::read(backup).map_err(|e| e.to_string())?;
            atomic_write(current, &original).map_err(|e| e.to_string())?;
            Err(error)
        }
    }
}

/// Runs in the staged copy of Velt; paths never pass through a command interpreter.
pub fn run_update_helper(current: &Path, old_pid: u32) -> Result<(), String> {
    let helper = std::env::current_exe().map_err(|e| e.to_string())?;
    let parent = helper.parent().ok_or("无法确定更新目录")?;
    let _dir = StagingDir::open(parent).map_err(|e| e.to_string())?;
    let new_exe = parent.join("velt-new.exe");
    reject_reparse_path(&new_exe).map_err(|e| e.to_string())?;
    let bytes = fs::read(&new_exe).map_err(|e| e.to_string())?;
    let backup =
        current.with_extension(format!("{}.bak", random_name().map_err(|e| e.to_string())?));
    let name = format!(
        "Local\\VeltUpdate-{}",
        random_name().map_err(|e| e.to_string())?
    );
    let wide = to_wide_null(&name);
    // SAFETY: wide is terminated; the returned manual-reset event is owned below.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR(wide.as_ptr())) }
        .map_err(|e| e.to_string())?;
    // SAFETY: CreateEventW returned a live, owned handle.
    let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    replace_and_start(current, &bytes, &backup, || {
        let child = crate::native_process::spawn(
            current,
            &[
                std::ffi::OsStr::new("--takeover-pid"),
                std::ffi::OsStr::new(&old_pid.to_string()),
            ],
            PROCESS_CREATION_FLAGS(0),
            Some((UPDATE_READY_ENV, &name)),
        )
        .map_err(|e| e.to_string())?;
        // SAFETY: the event handle remains live throughout this bounded wait.
        let ready =
            unsafe { WaitForSingleObject(HANDLE(event.as_raw_handle()), 30_000) } == WAIT_OBJECT_0;
        // SAFETY: child is the owned process handle returned by CreateProcessW.
        match unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 0) } {
            WAIT_OBJECT_0 => Err("新版本启动失败，已尝试恢复旧版本".to_owned()),
            WAIT_TIMEOUT => Ok(ready),
            _ => Err(std::io::Error::last_os_error().to_string()),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    #[test]
    fn semver_parses_and_compares_versions() {
        assert_eq!(
            parse_semver("v0.1.0"),
            Some(SemVer {
                major: 0,
                minor: 1,
                patch: 0
            })
        );
        assert_eq!(
            parse_semver("1.2.3-rc.1"),
            Some(SemVer {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("v0.1.0", "0.1.1"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
        assert!(!is_newer_version("0.1.0", "invalid"));
    }

    #[test]
    fn parses_latest_release_json_and_matches_arch_portable_exe() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/XingLingQAQ/Velt/releases/tag/v0.2.0",
            "body": "新增自动更新\n修复高 DPI 布局",
            "assets": [
                {"browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.0/velt-v0.2.0-x64-setup.exe"},
                {"browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.0/velt-v0.2.0-x64.exe"},
                {"browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.0/velt-v0.2.0-arm64.exe"}
            ]
        }"#;
        let x64 = parse_latest_release_json(json, "0.1.0", "-x64.exe").unwrap();
        assert!(x64.is_newer);
        assert_eq!(x64.tag_name, "v0.2.0");
        assert_eq!(
            x64.download_url.as_deref(),
            Some(
                "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.0/velt-v0.2.0-x64.exe"
            )
        );
        assert_eq!(x64.body_summary, "新增自动更新 · 修复高 DPI 布局");

        let arm64 = parse_latest_release_json(json, "0.1.0", "-arm64.exe").unwrap();
        assert_eq!(
            arm64.download_url.as_deref(),
            Some(
                "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.0/velt-v0.2.0-arm64.exe"
            )
        );
    }

    #[test]
    fn parses_release_metadata_from_matching_asset_and_strips_markdown() {
        let json = r###"{
            "tag_name": "v0.2.9",
            "html_url": "https://github.com/XingLingQAQ/Velt/releases/tag/v0.2.9",
            "published_at": "2026-12-12T01:40:00Z",
            "prerelease": false,
            "body": "## 更新亮点\n- 优化 **内存清理** 与 `WinHTTP` 超时处理\n- 修复侧边栏图标",
            "assets": [
                {"name": "velt-v0.2.9-x64-setup.exe", "size": 9999999, "browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.9/velt-v0.2.9-x64-setup.exe"},
                {"name": "velt-v0.2.9-x64.exe", "size": 5033164, "browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.9/velt-v0.2.9-x64.exe"},
                {"name": "velt-v0.2.9-arm64.exe", "size": 4194304, "browser_download_url": "https://github.com/XingLingQAQ/Velt/releases/download/v0.2.9/velt-v0.2.9-arm64.exe"}
            ]
        }"###;
        let x64 = parse_latest_release_json(json, "0.2.8", "-x64.exe").unwrap();
        assert_eq!(x64.asset_size_bytes, Some(5_033_164));
        assert_eq!(x64.published_at.as_deref(), Some("2026-12-12T01:40:00Z"));
        assert_eq!(x64.prerelease, Some(false));
        assert_eq!(
            x64.body_summary,
            "更新亮点 · 优化 内存清理 与 WinHTTP 超时处理"
        );

        let arm64 = parse_latest_release_json(json, "0.2.8", "-arm64.exe").unwrap();
        assert_eq!(arm64.asset_size_bytes, Some(4_194_304));

        let html = r#"<a href="/XingLingQAQ/Velt/releases/tag/v0.2.9">v0.2.9</a>"#;
        let web = parse_latest_release_html(html, "0.2.8", "-x64.exe").unwrap();
        assert_eq!(web.asset_size_bytes, None);
        assert_eq!(web.published_at, None);
        assert_eq!(web.prerelease, None);
    }

    #[test]
    fn parses_tags_fallback_json() {
        let json = r#"[{"name":"v0.2.1"}]"#;
        let info = parse_tags_json(json, "0.1.0").unwrap();
        assert!(info.is_newer);
        assert_eq!(info.tag_name, "v0.2.1");
        assert_eq!(
            info.html_url,
            "https://github.com/XingLingQAQ/Velt/releases/tag/v0.2.1"
        );
        assert!(info.download_url.is_none());
    }

    #[test]
    fn replacement_keeps_backup_until_ready_and_rolls_back_spawn_failure()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = StagingDir::create(&std::env::temp_dir())?;
        protect_update_directory(&dir.path)?;
        let current = dir.path.join("Velt %PATH% & ! 测试.exe");
        let backup = dir.path.join("old.bak");
        write_new(&current, b"old")?;
        write_new(&backup, b"existing backup")?;
        assert!(
            replace_and_start(&current, b"new", &backup, || panic!("overwrote backup")).is_err()
        );
        assert_eq!(fs::read(&current)?, b"old");
        assert_eq!(fs::read(&backup)?, b"existing backup");
        fs::remove_file(&backup)?;
        assert!(replace_and_start(&current, b"new", &backup, || Ok(false)).is_err());
        assert_eq!(fs::read(&backup)?, b"old");
        fs::remove_file(&backup)?;
        assert!(
            replace_and_start(&current, b"next", &backup, || Err("launch failed".into())).is_err()
        );
        assert_eq!(fs::read(&current)?, b"new");
        assert_eq!(fs::read(&backup)?, b"new");
        fs::remove_file(&backup)?;
        replace_and_start(&current, b"ready", &backup, || Ok(true))?;
        assert_eq!(fs::read(&current)?, b"ready");
        assert!(!backup.exists());
        let path = dir.path.clone();
        drop(dir);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    fn replacement_renames_only_our_running_test_image() -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{BufRead, BufReader};
        use std::process::Stdio;
        let dir = StagingDir::create(&std::env::temp_dir())?;
        let current = dir.path.join("update-child-test.exe");
        let backup = dir.path.join("test.bak");
        let original = fs::read(std::env::current_exe()?)?;
        write_new(&current, &original)?;
        let mut child = Command::new(&current)
            .args(["--exact", "process::tests::controlled_child", "--nocapture"])
            .env("VELT_CORE_TEST_CHILD", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .spawn()?;
        let mut reader = BufReader::new(child.stdout.take().ok_or("missing child output")?);
        let mut line = String::new();
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err("test child exited before readiness".into());
            }
            if line.trim_end().ends_with("READY") {
                break;
            }
        }
        let result = replace_and_start(&current, b"replacement", &backup, || Ok(false));
        drop(child.stdin.take());
        let status = child.wait()?;
        assert!(status.success());
        assert!(result.is_err());
        assert_eq!(fs::read(&current)?, b"replacement");
        assert_eq!(fs::read(&backup)?, original);
        let path = dir.path.clone();
        drop(dir);
        fs::remove_dir_all(path)?;
        Ok(())
    }

    #[test]
    #[ignore = "live GitHub WinHTTP check"]
    fn live_check_latest_release_succeeds() {
        let info = check_latest_release("0.1.0").expect("WinHTTP check_latest_release failed");
        println!("live release info: {info:?}");
        assert!(info.tag_name.starts_with('v'));
    }
}
