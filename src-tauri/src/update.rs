use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter};

use crate::{constants, log};

pub const UPDATE_API_URL: &str =
    "https://api.github.com/repos/MagicCheshireMeow/LightX2V-Studio/releases/latest";
const UPDATE_REPO_DOWNLOAD_PREFIX: &str = "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/";
const CNB_LATEST_RELEASE_URL: &str =
    "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/latest";
const CNB_RELEASES_PREFIX: &str = "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/";
const CNB_EXE_ASSET_NAME: &str = "LightX2V Studio.exe";
const GITHUB_EXE_ASSET_NAME: &str = "LightX2V.Studio.exe";
const MIRROR_PREFIX: &str = "https://gh-proxy.com/";
const SUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
const REQUEST_UA: &str = concat!("LightX2V-Studio/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_name: String,
    pub tag_name: String,
    pub published_at: String,
    pub html_url: String,
    pub notes: String,
    pub asset_name: String,
    pub asset_size: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateProgress {
    stage: String,
    downloaded: u64,
    total: u64,
}

#[derive(Debug, Clone)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

#[derive(Debug, Clone)]
struct ReleaseInfo {
    tag_name: String,
    name: String,
    body: String,
    html_url: String,
    published_at: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateSource {
    GitHub,
    Cnb,
}

impl UpdateSource {
    fn label(self) -> &'static str {
        match self {
            UpdateSource::GitHub => "GitHub",
            UpdateSource::Cnb => "CNB",
        }
    }
}

struct CheckedUpdate {
    info: UpdateInfo,
    exe_asset: ReleaseAsset,
    sums_asset: ReleaseAsset,
    source: UpdateSource,
}

fn push_unique_url(urls: &mut Vec<String>, url: String) {
    if !url.is_empty() && !urls.iter().any(|item| item == &url) {
        urls.push(url);
    }
}

fn percent_encode_segment(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn release_asset_url(prefix: &str, tag_name: &str, asset_name: &str) -> String {
    format!(
        "{prefix}download/{}/{}",
        percent_encode_segment(tag_name.trim()),
        percent_encode_segment(asset_name.trim())
    )
}

fn cnb_release_asset_url(tag_name: &str, asset_name: &str) -> String {
    release_asset_url(CNB_RELEASES_PREFIX, tag_name, asset_name)
}

fn github_release_asset_url(tag_name: &str, asset_name: &str) -> String {
    release_asset_url(UPDATE_REPO_DOWNLOAD_PREFIX, tag_name, asset_name)
}

impl CheckedUpdate {
    /// 更新元数据来源为 GitHub 时：GitHub 官方直连 → CNB 备用资产 → gh-proxy 镜像。
    /// 来源为 CNB（即 GitHub 检查本身失败）时：CNB → GitHub 资产兜底。
    fn exe_download_urls(&self) -> Vec<String> {
        let tag = &self.info.tag_name;
        let mut urls = Vec::new();
        match self.source {
            UpdateSource::GitHub => {
                push_unique_url(&mut urls, self.exe_asset.browser_download_url.clone());
                push_unique_url(&mut urls, cnb_release_asset_url(tag, CNB_EXE_ASSET_NAME));
                if let Some(mirror) = mirror_url(&self.exe_asset.browser_download_url) {
                    push_unique_url(&mut urls, mirror);
                }
            }
            UpdateSource::Cnb => {
                push_unique_url(&mut urls, self.exe_asset.browser_download_url.clone());
                push_unique_url(&mut urls, github_release_asset_url(tag, GITHUB_EXE_ASSET_NAME));
            }
        }
        urls
    }

    fn sums_download_urls(&self) -> Vec<String> {
        let tag = &self.info.tag_name;
        let github_sums = github_release_asset_url(tag, SUMS_ASSET_NAME);
        let cnb_sums = cnb_release_asset_url(tag, SUMS_ASSET_NAME);
        let mut urls = Vec::new();
        match self.source {
            UpdateSource::GitHub => {
                push_unique_url(&mut urls, self.sums_asset.browser_download_url.clone());
                push_unique_url(&mut urls, cnb_sums);
                if let Some(mirror) = mirror_url(&github_sums) {
                    push_unique_url(&mut urls, mirror);
                }
            }
            UpdateSource::Cnb => {
                push_unique_url(&mut urls, self.sums_asset.browser_download_url.clone());
                push_unique_url(&mut urls, github_sums);
            }
        }
        urls
    }
}

fn parse_release_json(text: &str) -> Result<ReleaseInfo, String> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|e| format!("解析 GitHub Release 信息失败：{e}"))?;
    if value.get("tag_name").is_none() {
        if let Some(message) = value.get("message").and_then(|m| m.as_str()) {
            return Err(format!("GitHub API：{message}"));
        }
        return Err("GitHub Release 信息缺少 tag_name".to_string());
    }
    let tag_name = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if tag_name.is_empty() {
        return Err("GitHub Release 信息缺少版本标签".to_string());
    }
    let name = value
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let body = value
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let html_url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let published_at = value
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut assets = Vec::new();
    if let Some(list) = value.get("assets").and_then(|v| v.as_array()) {
        for item in list {
            let asset_name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let url = item
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if asset_name.is_empty() || url.is_empty() {
                continue;
            }
            let size = item.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            assets.push(ReleaseAsset {
                name: asset_name,
                browser_download_url: url,
                size,
            });
        }
    }
    Ok(ReleaseInfo {
        tag_name,
        name,
        body,
        html_url,
        published_at,
        assets,
    })
}

fn extract_next_data_json(html: &str) -> Result<&str, String> {
    let marker_pos = html
        .find("__NEXT_DATA__")
        .ok_or_else(|| "CNB Release 页面缺少 __NEXT_DATA__ 数据".to_string())?;
    html[..marker_pos]
        .rfind("<script")
        .ok_or_else(|| "CNB Release 页面结构异常：未找到脚本起始标签".to_string())?;
    let tag_end = html[marker_pos..]
        .find('>')
        .map(|offset| marker_pos + offset + 1)
        .ok_or_else(|| "CNB Release 页面结构异常：脚本标签未闭合".to_string())?;
    let rest = &html[tag_end..];
    let content_end = rest
        .find("</script>")
        .ok_or_else(|| "CNB Release 页面结构异常：未找到脚本结束标签".to_string())?;
    let content = rest[..content_end].trim();
    if content.is_empty() {
        return Err("CNB Release 页面缺少发布数据".to_string());
    }
    Ok(content)
}

fn parse_cnb_release_html(html: &str) -> Result<ReleaseInfo, String> {
    let json_text = extract_next_data_json(html)?;
    let root: serde_json::Value = serde_json::from_str(json_text)
        .map_err(|e| format!("解析 CNB Release 页面数据失败：{e}"))?;
    let page = root
        .pointer("/props/pageProps")
        .ok_or_else(|| "CNB Release 页面缺少 pageProps".to_string())?;
    let release = page
        .pointer("/releasesDetailData/release")
        .filter(|value| !value.is_null())
        .ok_or_else(|| "CNB Release 页面未返回发布信息".to_string())?;
    let tag_name = release
        .get("tagRef")
        .and_then(|value| value.as_str())
        .map(|value| value.strip_prefix("refs/tags/").unwrap_or(value).trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            page.get("tagName")
                .and_then(|value| value.as_str())
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        })
        .ok_or_else(|| "CNB Release 信息缺少版本标签".to_string())?;
    let name = release
        .get("title")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let body = release
        .get("body")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let published_at = release
        .get("publishedAt")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let html_url = format!(
        "{CNB_RELEASES_PREFIX}tag/{}",
        percent_encode_segment(&tag_name)
    );
    let mut assets = Vec::new();
    if let Some(list) = release.get("assets").and_then(|value| value.as_array()) {
        for item in list {
            let asset_name = item
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if asset_name.is_empty() {
                continue;
            }
            let size = item
                .get("sizeInByte")
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            assets.push(ReleaseAsset {
                browser_download_url: cnb_release_asset_url(&tag_name, &asset_name),
                name: asset_name,
                size,
            });
        }
    }
    Ok(ReleaseInfo {
        tag_name,
        name,
        body,
        html_url,
        published_at,
        assets,
    })
}

fn select_exe_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets.iter().find(|asset| {
        let lower = asset.name.to_ascii_lowercase();
        let normalized = lower.replace(' ', ".");
        normalized == "lightx2v.studio.exe"
            || (normalized.starts_with("lightx2v") && normalized.ends_with(".exe"))
    })
}

fn select_sums_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|asset| asset.name.eq_ignore_ascii_case(SUMS_ASSET_NAME))
}

fn clean_version(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .trim()
        .to_string()
}

fn parse_version(raw: &str) -> Vec<u64> {
    clean_version(raw)
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .filter_map(|part| part.parse::<u64>().ok())
        .collect()
}

/// 返回 latest 是否比 current 新（按数字段逐段比较，忽略前缀 v 与预发布后缀）。
pub fn version_gt(latest: &str, current: &str) -> bool {
    let a = parse_version(latest);
    let b = parse_version(current);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let n = a.len().max(b.len());
    for i in 0..n {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

/// 从 `SHA256SUMS.txt` 中解析目标文件的 SHA-256（支持文件名带空格、`*` 前缀与 CRLF）。
pub fn parse_checksum(text: &str, asset_name: &str) -> Option<String> {
    let wanted_exe = asset_name.to_ascii_lowercase().ends_with(".exe");
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(hash) = line.split_whitespace().next() else {
            continue;
        };
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let rest = line[hash.len()..].trim();
        let name = rest.trim_start_matches('*').trim();
        if name.eq_ignore_ascii_case(asset_name)
            || (wanted_exe && name.to_ascii_lowercase().ends_with(".exe"))
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("无法读取更新文件：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("读取更新文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let hex = digest.iter().map(|b| format!("{:02x}", b)).collect::<String>();
    Ok(hex)
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(crate::process::CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

fn mirror_url(url: &str) -> Option<String> {
    if url.starts_with(UPDATE_REPO_DOWNLOAD_PREFIX) {
        Some(format!("{MIRROR_PREFIX}{url}"))
    } else {
        None
    }
}

fn fetch_text(url: &str, timeout_secs: u64) -> Result<String, String> {
    let mut cmd = Command::new("curl.exe");
    cmd.args([
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        "--connect-timeout",
        "15",
        "--max-time",
        &timeout_secs.to_string(),
        "-A",
        REQUEST_UA,
        url,
    ]);
    hide_console(&mut cmd);
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 curl.exe：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("网络请求失败（curl 退出码 {}）", out.status.code().unwrap_or(-1))
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn fetch_first_text(urls: &[String], timeout_secs: u64) -> Result<String, String> {
    if urls.is_empty() {
        return Err("没有可用的下载地址".to_string());
    }
    let mut errors = Vec::new();
    for (index, url) in urls.iter().enumerate() {
        match fetch_text(url, timeout_secs) {
            Ok(text) => {
                if index > 0 {
                    log::app_log(&format!("update: 已从备用地址获取文本：{url}"));
                }
                return Ok(text);
            }
            Err(err) => {
                errors.push(format!("{url}：{err}"));
                if index + 1 < urls.len() {
                    log::app_log(&format!(
                        "update: 请求失败，尝试下一个地址：{url}（{err}）"
                    ));
                }
            }
        }
    }
    Err(format!("全部地址均请求失败：{}", errors.join("；")))
}

fn checked_from_release(
    release: ReleaseInfo,
    source: UpdateSource,
) -> Result<CheckedUpdate, String> {
    let exe_asset = select_exe_asset(&release.assets)
        .cloned()
        .ok_or_else(|| "最新版本缺少 LightX2V Studio 可执行文件资产".to_string())?;
    let sums_asset = select_sums_asset(&release.assets)
        .cloned()
        .ok_or_else(|| "最新版本缺少 SHA256SUMS.txt，无法校验更新文件".to_string())?;
    let latest_version = clean_version(&release.tag_name);
    let info = UpdateInfo {
        current_version: constants::VERSION.to_string(),
        latest_version: latest_version.clone(),
        has_update: version_gt(&latest_version, constants::VERSION),
        release_name: if release.name.is_empty() {
            format!("LightX2V Studio {latest_version}")
        } else {
            release.name
        },
        tag_name: release.tag_name,
        published_at: release.published_at,
        html_url: release.html_url,
        notes: release.body,
        asset_name: exe_asset.name.clone(),
        asset_size: exe_asset.size,
    };
    Ok(CheckedUpdate {
        info,
        exe_asset,
        sums_asset,
        source,
    })
}

fn fetch_github_checked_update() -> Result<CheckedUpdate, String> {
    let text = fetch_text(UPDATE_API_URL, 30)?;
    let release = parse_release_json(&text)?;
    checked_from_release(release, UpdateSource::GitHub)
}

fn fetch_cnb_checked_update() -> Result<CheckedUpdate, String> {
    let text = fetch_text(CNB_LATEST_RELEASE_URL, 50)?;
    let release = parse_cnb_release_html(&text)?;
    checked_from_release(release, UpdateSource::Cnb)
}

fn fetch_checked_update() -> Result<CheckedUpdate, String> {
    match fetch_github_checked_update() {
        Ok(checked) => Ok(checked),
        Err(github_err) => {
            log::app_log(&format!(
                "update: GitHub 检查更新失败，尝试 CNB 备用源：{github_err}"
            ));
            fetch_cnb_checked_update().map_err(|cnb_err| {
                format!("GitHub 检查更新失败：{github_err}；CNB 备用源也失败：{cnb_err}")
            })
        }
    }
}

pub fn check_update() -> Result<UpdateInfo, String> {
    fetch_checked_update().map(|checked| checked.info)
}

fn emit_progress(app: &AppHandle, stage: &str, downloaded: u64, total: u64) {
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: stage.to_string(),
            downloaded,
            total,
        },
    );
}

/// 运行 curl 下载；下载期间每 200ms 读取目标文件大小并发送 `update-progress`。
/// `resume` 为 true 时对已存在的部分文件使用 `-C -` 续传。
fn run_download(
    app: &AppHandle,
    url: &str,
    dest: &Path,
    total: u64,
    resume: bool,
) -> Result<(), String> {
    let dest_str = dest.to_string_lossy().to_string();
    let mut args: Vec<String> = vec![
        "-L".into(),
        "--fail".into(),
        "--silent".into(),
        "--show-error".into(),
        "--connect-timeout".into(),
        "15".into(),
        "--max-time".into(),
        "900".into(),
        "-A".into(),
        REQUEST_UA.into(),
    ];
    if resume {
        args.push("-C".into());
        args.push("-".into());
    }
    args.push("-o".into());
    args.push(dest_str);
    args.push(url.to_string());
    let mut cmd = Command::new("curl.exe");
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_console(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法运行 curl.exe：{e}"))?;
    let mut last_emit = Instant::now() - Duration::from_millis(300);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    let downloaded = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                    emit_progress(app, "downloading", downloaded, total);
                    return Ok(());
                }
                return Err(format!(
                    "下载更新失败（curl 退出码 {}）",
                    status.code().unwrap_or(-1)
                ));
            }
            Ok(None) => {
                if last_emit.elapsed() >= Duration::from_millis(200) {
                    let downloaded = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                    emit_progress(app, "downloading", downloaded, total);
                    last_emit = Instant::now();
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("等待更新下载失败：{e}")),
        }
    }
}

fn download_verified(
    app: &AppHandle,
    urls: &[String],
    dest: &Path,
    expected_size: u64,
    expected_sha256: &str,
) -> Result<(), String> {
    if let Ok(meta) = fs::metadata(dest) {
        if meta.is_file()
            && (expected_size == 0 || meta.len() == expected_size)
            && sha256_file(dest).map(|h| h.eq_ignore_ascii_case(expected_sha256)).unwrap_or(false)
        {
            emit_progress(app, "verifying", meta.len(), expected_size);
            return Ok(());
        }
    }
    if urls.is_empty() {
        return Err("没有可用的更新下载地址".to_string());
    }
    let existing_len = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
    let mut last_err = String::new();
    for (index, candidate) in urls.iter().enumerate() {
        if index > 0 {
            let _ = fs::remove_file(dest);
            log::app_log(&format!("update: 尝试备用下载地址 {candidate}"));
        }
        let can_resume = index == 0
            && existing_len > 0
            && (expected_size == 0 || existing_len < expected_size);
        match run_download(app, candidate, dest, expected_size, can_resume) {
            Ok(()) => {
                emit_progress(app, "verifying", expected_size, expected_size);
                let len = fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                if expected_size > 0 && len != expected_size {
                    last_err = format!(
                        "更新文件大小不符（期望 {} 字节，实际 {} 字节）",
                        expected_size, len
                    );
                    let _ = fs::remove_file(dest);
                    continue;
                }
                match sha256_file(dest) {
                    Ok(got) if got.eq_ignore_ascii_case(expected_sha256) => return Ok(()),
                    Ok(got) => {
                        last_err = format!(
                            "更新文件 SHA-256 校验失败（期望 {}，实际 {}）",
                            expected_sha256, got
                        );
                        let _ = fs::remove_file(dest);
                    }
                    Err(e) => {
                        last_err = e;
                        let _ = fs::remove_file(dest);
                    }
                }
            }
            Err(e) => {
                last_err = e;
                if can_resume {
                    // 服务器不支持续传或续传失败：删除半成品后完整重试当前地址
                    let _ = fs::remove_file(dest);
                    let _ = run_download(app, candidate, dest, expected_size, false);
                    if fs::metadata(dest).map(|m| m.len() == expected_size || expected_size == 0).unwrap_or(false) {
                        if sha256_file(dest).map(|h| h.eq_ignore_ascii_case(expected_sha256)).unwrap_or(false) {
                            return Ok(());
                        }
                    }
                    let _ = fs::remove_file(dest);
                }
            }
        }
    }
    Err(if last_err.is_empty() {
        "下载更新失败".to_string()
    } else {
        last_err
    })
}

fn ps_quote(value: &Path) -> String {
    let text = value.to_string_lossy();
    format!("'{}'", text.replace('\'', "''"))
}

fn ps_quote_str(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn build_update_script(
    target: &Path,
    update: &Path,
    backup: &Path,
    script: &Path,
    pid: u32,
) -> String {
    let work_dir = target
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    format!(
        r#"$ErrorActionPreference = 'Stop'
$target = {target}
$update = {update}
$backup = {backup}
$script = {script}
$workDir = {work_dir}
$pidToWait = {pid}
$deadline = (Get-Date).AddSeconds(60)
while ((Get-Process -Id $pidToWait -ErrorAction SilentlyContinue) -and ((Get-Date) -lt $deadline)) {{
    Start-Sleep -Milliseconds 250
}}
if (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue) {{ exit 1 }}
if (Test-Path -LiteralPath $backup) {{ Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }}
try {{
    Move-Item -LiteralPath $target -Destination $backup -Force
    Move-Item -LiteralPath $update -Destination $target -Force
}} catch {{
    try {{ Set-Content -LiteralPath (Join-Path $env:TEMP 'lx2v-update-error.log') -Value $_.Exception.Message -Encoding UTF8 }} catch {{}}
    if ((Test-Path -LiteralPath $backup) -and (-not (Test-Path -LiteralPath $target))) {{
        Move-Item -LiteralPath $backup -Destination $target -Force -ErrorAction SilentlyContinue
    }}
    exit 1
}}
Start-Process -FilePath $target -WorkingDirectory $workDir
Start-Sleep -Milliseconds 800
Remove-Item -LiteralPath $script -Force -ErrorAction SilentlyContinue
"#,
        target = ps_quote(target),
        update = ps_quote(update),
        backup = ps_quote(backup),
        script = ps_quote(script),
        work_dir = ps_quote_str(&work_dir),
        pid = pid,
    )
}

fn update_archive_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".update");
    PathBuf::from(os)
}

fn update_backup_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

/// 下载、校验并启动替换脚本；调用后会安排应用退出，由替换脚本完成 exe 替换并重启。
pub fn install_update_blocking(app: &AppHandle) -> Result<String, String> {
    let checked = fetch_checked_update()?;
    if !checked.info.has_update {
        return Err("当前已是最新版本".to_string());
    }
    let current_exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "无法定位程序所在目录".to_string())?
        .to_path_buf();
    let probe = exe_dir.join(format!(".lx2v-update-write-{}", std::process::id()));
    fs::write(&probe, b"ok").map_err(|e| {
        format!("程序所在目录不可写，无法自动更新（请以管理员身份运行或从 Releases 手动下载）：{e}")
    })?;
    let _ = fs::remove_file(&probe);

    let sums_urls = checked.sums_download_urls();
    let sums_text = fetch_first_text(&sums_urls, 30)?;
    let expected_sha = parse_checksum(&sums_text, &checked.exe_asset.name)
        .ok_or_else(|| format!("无法从 SHA256SUMS.txt 找到 {} 的校验值", checked.exe_asset.name))?;

    let update_path = update_archive_path(&current_exe);
    let exe_urls = checked.exe_download_urls();
    log::app_log(&format!(
        "update: 元数据来源 {}，开始下载 {}（{} 字节，候选地址 {} 个）",
        checked.source.label(),
        checked.exe_asset.name,
        checked.exe_asset.size,
        exe_urls.len()
    ));
    download_verified(
        app,
        &exe_urls,
        &update_path,
        checked.exe_asset.size,
        &expected_sha,
    )?;
    log::app_log(&format!("update: 校验通过 {}", update_path.display()));

    emit_progress(app, "preparing", checked.exe_asset.size, checked.exe_asset.size);
    let backup_path = update_backup_path(&current_exe);
    let script_path = std::env::temp_dir().join(format!(
        "lx2v-update-{}.ps1",
        std::process::id()
    ));
    let script = build_update_script(
        &current_exe,
        &update_path,
        &backup_path,
        &script_path,
        std::process::id(),
    );
    let mut script_bytes = Vec::with_capacity(script.len() + 3);
    script_bytes.extend_from_slice(b"\xEF\xBB\xBF");
    script_bytes.extend_from_slice(script.as_bytes());
    fs::write(&script_path, &script_bytes).map_err(|e| format!("写入更新脚本失败：{e}"))?;

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
        &script_path.to_string_lossy(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    hide_console(&mut cmd);
    let child = cmd.spawn().map_err(|e| {
        let _ = fs::remove_file(&script_path);
        format!("启动更新脚本失败：{e}")
    })?;
    let _ = child.id();
    log::app_log(&format!(
        "update: 已启动替换脚本，准备退出并重启到 {}",
        checked.info.latest_version
    ));

    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(900));
        handle.exit(0);
    });
    Ok(checked.info.latest_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release_json() -> &'static str {
        r#"{
          "tag_name": "v2.8.0",
          "name": "LightX2V Studio 2.8.0",
          "body": "Self-update",
          "html_url": "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/tag/v2.8.0",
          "published_at": "2026-12-30T08:00:00Z",
          "assets": [
            {"name": "en.json.br", "size": 30155, "browser_download_url": "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/en.json.br"},
            {"name": "LightX2V.Studio.exe", "size": 15217664, "browser_download_url": "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe"},
            {"name": "SHA256SUMS.txt", "size": 440, "browser_download_url": "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/SHA256SUMS.txt"}
          ]
        }"#
    }

    #[test]
    fn version_comparison_handles_prefix_and_numeric_parts() {
        assert!(version_gt("v2.8.0", "2.7.1"));
        assert!(version_gt("2.10.0", "2.9.9"));
        assert!(version_gt("v2.10.0", "2.9.2"));
        assert!(version_gt("2.11.0", "2.10.0"));
        assert!(version_gt("v2.11.0", "2.10.0"));
        assert!(!version_gt("2.8.0", "2.8.0"));
        assert!(!version_gt("2.7.1", "2.8.0"));
        assert!(version_gt("v2.8.1", "2.8"));
        assert!(!version_gt("", "2.8.0"));
    }

    #[test]
    fn parses_release_json_and_selects_assets() {
        let release = parse_release_json(sample_release_json()).unwrap();
        assert_eq!(release.tag_name, "v2.8.0");
        assert_eq!(release.name, "LightX2V Studio 2.8.0");
        assert_eq!(release.assets.len(), 3);
        let exe = select_exe_asset(&release.assets).unwrap();
        assert_eq!(exe.name, "LightX2V.Studio.exe");
        assert_eq!(exe.size, 15217664);
        let sums = select_sums_asset(&release.assets).unwrap();
        assert_eq!(sums.name, "SHA256SUMS.txt");
        let info = UpdateInfo {
            current_version: "2.7.1".into(),
            latest_version: clean_version(&release.tag_name),
            has_update: version_gt("v2.8.0", "2.7.1"),
            release_name: release.name,
            tag_name: release.tag_name,
            published_at: release.published_at,
            html_url: release.html_url,
            notes: release.body,
            asset_name: exe.name.clone(),
            asset_size: exe.size,
        };
        assert!(info.has_update);
        assert_eq!(info.latest_version, "2.8.0");
    }

    #[test]
    fn parses_checksum_with_spaces_and_crlf() {
        let text = "# checksums\r\n\
            cf487d6c4ea20d7519321ec0cd7b824717e34ede7eb58ba026f0e4ea1526d18b  LightX2V Studio.exe\r\n\
            5dc28d0658fc06ab70d32c914eb15f5b1194b01a220b4f3af4f197beaf8ae8c4 *en.json.br\r\n";
        assert_eq!(
            parse_checksum(text, "LightX2V.Studio.exe").as_deref(),
            Some("cf487d6c4ea20d7519321ec0cd7b824717e34ede7eb58ba026f0e4ea1526d18b")
        );
        assert_eq!(
            parse_checksum(text, "en.json.br").as_deref(),
            Some("5dc28d0658fc06ab70d32c914eb15f5b1194b01a220b4f3af4f197beaf8ae8c4")
        );
        assert_eq!(parse_checksum(text, "zh-TW.json.br"), None);
        assert_eq!(parse_checksum("not a checksum", "LightX2V.Studio.exe"), None);
    }

    #[test]
    fn update_script_quotes_paths_with_spaces_and_apostrophes() {
        let target = Path::new(r"D:\LightX2V Studio\Bob's LightX2V Studio.exe");
        let update = Path::new(r"D:\LightX2V Studio\Bob's LightX2V Studio.exe.update");
        let backup = Path::new(r"D:\LightX2V Studio\Bob's LightX2V Studio.exe.old");
        let script = Path::new(r"C:\Temp\lx2v-update-42.ps1");
        let text = build_update_script(target, update, backup, script, 1234);
        assert!(text.contains("$target = 'D:\\LightX2V Studio\\Bob''s LightX2V Studio.exe'"));
        assert!(text.contains("$pidToWait = 1234"));
        assert!(text.contains("Move-Item -LiteralPath $target -Destination $backup -Force"));
        assert!(text.contains("Start-Process -FilePath $target -WorkingDirectory $workDir"));
        assert!(text.contains("Remove-Item -LiteralPath $script"));
    }

    #[test]
    fn mirror_url_only_rewrites_repo_release_urls() {
        let url = "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe";
        assert_eq!(
            mirror_url(url).as_deref(),
            Some("https://gh-proxy.com/https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe")
        );
        assert_eq!(mirror_url("https://api.github.com/repos/x/y"), None);
    }

    fn sample_cnb_release_html() -> String {
        let data = serde_json::json!({
            "props": {
                "pageProps": {
                    "tagName": "v2.8.0",
                    "releasesDetailData": {
                        "release": {
                            "tagRef": "refs/tags/v2.8.0",
                            "title": "LightX2V Studio 2.8.0",
                            "body": "CNB release notes",
                            "publishedAt": "2026-12-30T08:16:54Z",
                            "assets": [
                                {"name": "en.json.br", "sizeInByte": 30379},
                                {"name": "LightX2V Studio.exe", "sizeInByte": 15272960},
                                {"name": "SHA256SUMS.txt", "sizeInByte": 440}
                            ]
                        }
                    }
                }
            }
        });
        format!(
            "<!DOCTYPE html><html><body><script id=\"__NEXT_DATA__\" type=\"application/json\">{}</script></body></html>",
            data
        )
    }

    #[test]
    fn parses_cnb_release_html_and_builds_encoded_asset_urls() {
        let html = sample_cnb_release_html();
        let release = parse_cnb_release_html(&html).unwrap();
        assert_eq!(release.tag_name, "v2.8.0");
        assert_eq!(release.name, "LightX2V Studio 2.8.0");
        assert_eq!(release.body, "CNB release notes");
        assert_eq!(
            release.html_url,
            "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/tag/v2.8.0"
        );
        let exe = select_exe_asset(&release.assets).unwrap();
        let exe_url = exe.browser_download_url.clone();
        assert_eq!(exe.name, "LightX2V Studio.exe");
        assert_eq!(exe.size, 15272960);
        assert_eq!(
            exe_url,
            "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/download/v2.8.0/LightX2V%20Studio.exe"
        );
        let sums = select_sums_asset(&release.assets).unwrap();
        assert_eq!(
            sums.browser_download_url,
            "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/download/v2.8.0/SHA256SUMS.txt"
        );
        let checked = checked_from_release(release, UpdateSource::Cnb).unwrap();
        let exe_urls = checked.exe_download_urls();
        assert_eq!(exe_urls[0], exe_url);
        assert_eq!(
            exe_urls[1],
            "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe"
        );
        let sums_urls = checked.sums_download_urls();
        assert_eq!(sums_urls[0], "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/download/v2.8.0/SHA256SUMS.txt");
        assert_eq!(
            sums_urls[1],
            "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/SHA256SUMS.txt"
        );
    }

    #[test]
    fn github_primary_download_order_prefers_github_then_cnb_then_proxy() {
        let release = parse_release_json(sample_release_json()).unwrap();
        let checked = checked_from_release(release, UpdateSource::GitHub).unwrap();
        let exe_urls = checked.exe_download_urls();
        assert_eq!(
            exe_urls,
            vec![
                "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe".to_string(),
                "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/download/v2.8.0/LightX2V%20Studio.exe".to_string(),
                "https://gh-proxy.com/https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/download/v2.8.0/LightX2V.Studio.exe".to_string(),
            ]
        );
        let sums_urls = checked.sums_download_urls();
        assert_eq!(sums_urls.len(), 3);
        assert_eq!(sums_urls[1], "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/download/v2.8.0/SHA256SUMS.txt");
    }

    #[test]
    fn percent_encode_path_segment_escapes_spaces_and_keeps_unreserved() {
        assert_eq!(percent_encode_segment("LightX2V Studio.exe"), "LightX2V%20Studio.exe");
        assert_eq!(percent_encode_segment("v2.8.1"), "v2.8.1");
        assert_eq!(percent_encode_segment("a_b-c.d~e"), "a_b-c.d~e");
    }
}