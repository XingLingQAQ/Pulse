use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest,
};
use windows::core::{PCWSTR, PWSTR, w};

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/XingLingQAQ/Velt/releases/latest";
const GITHUB_LATEST_WEB_URL: &str = "https://github.com/XingLingQAQ/Velt/releases/latest";
const GITHUB_TAGS_URL: &str = "https://api.github.com/repos/XingLingQAQ/Velt/tags?per_page=5";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
    pub body_summary: String,
    pub download_url: Option<String>,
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

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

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

fn last_win32_error() -> String {
    // SAFETY: GetLastError has no preconditions.
    let code = unsafe { windows::Win32::Foundation::GetLastError().0 };
    format!("Win32 错误 {code}")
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

fn winhttp_get_bytes(url: &str, accept: Option<&str>) -> Result<(u32, Vec<u8>), String> {
    let parsed = crack_url(url)?;
    let agent = to_wide_null(concat!("Velt/", env!("CARGO_PKG_VERSION")));
    // SAFETY: Standard WinHTTP synchronous GET sequence with RAII handle cleanup.
    unsafe {
        let mut session = WinHttpHandle(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            session = WinHttpHandle(WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
        }
        if session.0.is_null() {
            return Err(last_win32_error());
        }

        let host_w = to_wide_null(&parsed.host);
        let connect = WinHttpHandle(WinHttpConnect(
            session.0,
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ));
        if connect.0.is_null() {
            return Err(last_win32_error());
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
            return Err(last_win32_error());
        }

        let headers_w: Option<Vec<u16>> =
            accept.map(|a| format!("Accept: {a}\r\n").encode_utf16().collect());
        let headers_slice: Option<&[u16]> = headers_w.as_deref();
        if WinHttpSendRequest(request.0, headers_slice, None, 0, 0, 0).is_err() {
            return Err(last_win32_error());
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()).is_err() {
            return Err(last_win32_error());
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
            return Err(last_win32_error());
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut avail).is_err() {
                return Err(last_win32_error());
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
                return Err(last_win32_error());
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }
        Ok((status, out))
    }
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

fn extract_matching_asset_url(json: &str, suffix: &str) -> Option<String> {
    let mut pos = 0;
    while let Some((url, next_pos)) = find_json_string_from(json, "browser_download_url", pos) {
        if url.ends_with(suffix) && !url.ends_with("-setup.exe") {
            return Some(url);
        }
        pos = next_pos;
    }
    None
}

fn summarize_release_body(body: &str) -> String {
    let first_lines: Vec<&str> = body
        .lines()
        .map(str::trim)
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
    let tag_name = extract_json_string(json, "tag_name")?;
    let html_url = extract_json_string(json, "html_url")
        .unwrap_or_else(|| format!("https://github.com/XingLingQAQ/Velt/releases/tag/{tag_name}"));
    let body = extract_json_string(json, "body").unwrap_or_default();
    let download_url = extract_matching_asset_url(json, arch_suffix);
    let is_newer = is_newer_version(current_version, &tag_name);
    Some(ReleaseInfo {
        tag_name,
        html_url,
        body_summary: summarize_release_body(&body),
        download_url,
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

    let update_dir = std::env::temp_dir().join("VeltUpdate");
    fs::create_dir_all(&update_dir).map_err(|e| e.to_string())?;
    let new_exe = update_dir.join("velt-new.exe");
    {
        let mut f = File::create(&new_exe).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
    }

    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    schedule_self_replace(&current_exe, &new_exe, &update_dir)?;
    Ok(new_exe)
}

const TASKMGR_IFEO_REG_PATH: &str =
    r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";

fn build_self_replace_script(
    current_exe: &Path,
    new_exe: &Path,
    sync_ifeo: bool,
    old_pid: u32,
) -> String {
    let cur = current_exe.display();
    let new = new_exe.display();
    let bak = format!("{cur}.bak");
    let ifeo_sync_cmd = if sync_ifeo {
        format!(
            "reg add \"{TASKMGR_IFEO_REG_PATH}\" /v Debugger /t REG_SZ /d \"\\\"{cur}\\\"\" /f >nul 2>&1\r\n"
        )
    } else {
        String::new()
    };
    let ifeo_recover_cmd = if sync_ifeo {
        format!(
            "if not exist \"{cur}\" reg delete \"{TASKMGR_IFEO_REG_PATH}\" /v Debugger /f >nul 2>&1\r\n"
        )
    } else {
        String::new()
    };
    format!(
        "@echo off\r\n\
         setlocal\r\n\
         for /L %%i in (1,1,20) do (\r\n\
           if exist \"{cur}\" (\r\n\
             move /Y \"{cur}\" \"{bak}\" >nul 2>&1\r\n\
             if not errorlevel 1 goto replace\r\n\
           ) else (\r\n\
             goto replace\r\n\
           )\r\n\
           ping -n 2 127.0.0.1 >nul\r\n\
         )\r\n\
         exit /b 1\r\n\
         :replace\r\n\
         move /Y \"{new}\" \"{cur}\" >nul 2>&1\r\n\
         if errorlevel 1 goto rollback\r\n\
         {ifeo_sync_cmd}\
         start \"\" \"{cur}\" --takeover-pid {old_pid}\r\n\
         ping -n 2 127.0.0.1 >nul\r\n\
         del /F /Q \"{bak}\" >nul 2>&1\r\n\
         del \"%~f0\" >nul 2>&1\r\n\
         exit /b 0\r\n\
         :rollback\r\n\
         if exist \"{bak}\" move /Y \"{bak}\" \"{cur}\" >nul 2>&1\r\n\
         {ifeo_recover_cmd}\
         del \"%~f0\" >nul 2>&1\r\n\
         exit /b 1\r\n"
    )
}

fn schedule_self_replace(
    current_exe: &Path,
    new_exe: &Path,
    update_dir: &Path,
) -> Result<(), String> {
    let script_path = update_dir.join("apply-update.cmd");
    let sync_ifeo = crate::ifeo::is_taskmgr_replaced_by_any_velt();
    let script = build_self_replace_script(current_exe, new_exe, sync_ifeo, std::process::id());
    fs::write(&script_path, script).map_err(|e| e.to_string())?;

    Command::new("cmd.exe")
        .args(["/C", &script_path.to_string_lossy()])
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn self_replace_script_backs_up_and_rolls_back_on_failure() {
        let script = build_self_replace_script(
            Path::new(r"C:\Program Files\Velt\velt.exe"),
            Path::new(r"C:\Temp\velt-new.exe"),
            false,
            4242,
        );
        assert!(script.contains(
            r#"move /Y "C:\Program Files\Velt\velt.exe" "C:\Program Files\Velt\velt.exe.bak""#
        ));
        assert!(
            script.contains(r#"move /Y "C:\Temp\velt-new.exe" "C:\Program Files\Velt\velt.exe""#)
        );
        assert!(
            script.contains(r#"start "" "C:\Program Files\Velt\velt.exe" --takeover-pid 4242"#)
        );
        assert!(script.contains("if errorlevel 1 goto rollback"));
        assert!(script.contains(
            r#"if exist "C:\Program Files\Velt\velt.exe.bak" move /Y "C:\Program Files\Velt\velt.exe.bak" "C:\Program Files\Velt\velt.exe""#
        ));
        assert!(script.contains(r#"del /F /Q "C:\Program Files\Velt\velt.exe.bak""#));
        assert!(!script.contains("reg add"));
        assert!(!script.contains("reg delete"));
    }

    #[test]
    fn self_replace_script_syncs_and_recovers_ifeo_when_enabled() {
        let script = build_self_replace_script(
            Path::new(r"C:\Program Files\Velt\velt.exe"),
            Path::new(r"C:\Temp\velt-new.exe"),
            true,
            9001,
        );
        assert!(script.contains(
            r#"reg add "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe" /v Debugger /t REG_SZ /d "\"C:\Program Files\Velt\velt.exe\"" /f >nul 2>&1"#
        ));
        assert!(
            script.contains(r#"start "" "C:\Program Files\Velt\velt.exe" --takeover-pid 9001"#)
        );
        assert!(script.contains(
            r#"if not exist "C:\Program Files\Velt\velt.exe" reg delete "HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe" /v Debugger /f >nul 2>&1"#
        ));
    }

    #[test]
    #[ignore = "live GitHub WinHTTP check"]
    fn live_check_latest_release_succeeds() {
        let info = check_latest_release("0.1.0").expect("WinHTTP check_latest_release failed");
        println!("live release info: {info:?}");
        assert!(info.tag_name.starts_with('v'));
    }
}
