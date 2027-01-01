//! 模型下载源自动探测（2.9.2）
//!
//! 下载源选项：auto（自动探测，默认）| huggingface | hf-mirror | modelscope。
//! 自动探测按「模型是否有对应仓库 + 各源连通性 / 延迟」为每个模型选择下载源：
//! - ModelScope 仅在模型提供 ms 仓库、且不是带 `--include` 的单文件下载时参与探测；
//! - 并发探测 huggingface / hf-mirror / modelscope 的模型 API，取可连通且延迟最低者；
//! - 全部不可达时回退 hf-mirror 镜像（国内推荐），让下载进程给出可诊断的失败信息。

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::process::Command;

use crate::process::hide_console;

pub const SOURCE_AUTO: &str = "auto";
pub const SOURCE_HF: &str = "huggingface";
pub const SOURCE_HF_MIRROR: &str = "hf-mirror";
pub const SOURCE_MODELSCOPE: &str = "modelscope";

const PROBE_CONNECT_TIMEOUT_SECS: &str = "3";
const PROBE_MAX_TIME_SECS: &str = "6";
const PROBE_HARD_TIMEOUT: Duration = Duration::from_secs(8);
const CACHE_TTL_OK: Duration = Duration::from_secs(120);
const CACHE_TTL_FAIL: Duration = Duration::from_secs(15);
const TOTAL_CONNECT_TIMEOUT_SECS: &str = "4";
const TOTAL_MAX_TIME_SECS: &str = "10";
const TOTAL_CACHE_TTL_OK: Duration = Duration::from_secs(600);
const TOTAL_CACHE_TTL_FAIL: Duration = Duration::from_secs(30);

/// 把前端 / 配置文件传入的下载源归一化为已知值；未知值回落到 auto。
pub fn normalize_source(input: &str) -> String {
    match input.trim().to_lowercase().as_str() {
        "huggingface" => SOURCE_HF.to_string(),
        "hf-mirror" => SOURCE_HF_MIRROR.to_string(),
        "modelscope" => SOURCE_MODELSCOPE.to_string(),
        _ => SOURCE_AUTO.to_string(),
    }
}

/// 前端可选的下载源是否合法（包含 auto）。
pub fn is_valid_source(input: &str) -> bool {
    matches!(input.trim().to_lowercase().as_str(), SOURCE_AUTO | SOURCE_HF | SOURCE_HF_MIRROR | SOURCE_MODELSCOPE)
}

/// 用于展示的下载源名称。
pub fn source_label(source: &str) -> &'static str {
    match source {
        SOURCE_HF => "HuggingFace",
        SOURCE_HF_MIRROR => "hf-mirror 镜像",
        SOURCE_MODELSCOPE => "ModelScope",
        _ => "自动探测",
    }
}

/// ModelScope 是否参与自动探测：需要提供 ModelScope 仓库，且当前不是 `--include` 单文件下载
/// （ModelScope CLI 暂不支持 include，避免拉取整个大仓库）。
pub fn modelscope_eligible(ms_repo: &str, include: &[String]) -> bool {
    !ms_repo.trim().is_empty() && !include.iter().any(|s| !s.trim().is_empty())
}

/// 生成用于探测的模型 API 地址（同时验证模型在该源是否存在 / 可访问）。
pub fn model_probe_url(source: &str, repo: &str) -> String {
    let repo = repo.trim().trim_matches('/');
    match source {
        SOURCE_MODELSCOPE => format!("https://www.modelscope.cn/api/v1/models/{}", repo),
        SOURCE_HF_MIRROR => format!("https://hf-mirror.com/api/models/{}", repo),
        _ => format!("https://huggingface.co/api/models/{}", repo),
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ProbeOutcome {
    pub source: String,
    pub ok: bool,
    pub status: u16,
    pub elapsed_ms: u64,
    pub error: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedSource {
    /// 实际下载源：huggingface | hf-mirror | modelscope
    pub source: String,
    /// 实际要下载的仓库名（ModelScope 可能使用与 HuggingFace 不同的仓库名）
    pub repo: String,
    /// 为什么选择该源（用于提示与日志）
    pub reason: String,
}

fn source_priority(source: &str) -> u8 {
    match source {
        SOURCE_HF_MIRROR => 0,
        SOURCE_MODELSCOPE => 1,
        SOURCE_HF => 2,
        _ => 9,
    }
}

/// HTTP 状态是否代表「源可连通且模型可访问」：
/// 2xx/3xx 正常；401/403/451 代表仓库存在但需要授权（网络与源本身可用）。
fn is_reachable_status(status: u16) -> bool {
    (200..400).contains(&status) || matches!(status, 401 | 403 | 451)
}

/// 解析 `curl -w "%{http_code} %{time_total}"` 的输出。
pub fn parse_probe_output(stdout: &str) -> Option<(u16, u64)> {
    let mut parts = stdout.split_whitespace();
    let status = parts.next()?.parse::<u16>().ok()?;
    let secs = parts.next()?.parse::<f64>().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    Some((status, (secs * 1000.0).round() as u64))
}

/// 从探测结果中选择下载源：可连通且延迟最低者优先；延迟相同按 hf-mirror → ModelScope → HuggingFace。
/// 全部不可达时回退 hf-mirror 镜像。
pub fn choose_from_probes(probes: &[ProbeOutcome]) -> (String, String) {
    let mut reachable: Vec<&ProbeOutcome> = probes.iter().filter(|p| p.ok).collect();
    if reachable.is_empty() {
        return (
            SOURCE_HF_MIRROR.to_string(),
            "各下载源连通性探测均失败，已回退 hf-mirror 镜像".to_string(),
        );
    }
    reachable.sort_by(|a, b| {
        a.elapsed_ms
            .cmp(&b.elapsed_ms)
            .then_with(|| source_priority(&a.source).cmp(&source_priority(&b.source)))
    });
    let best = reachable[0];
    let label = source_label(&best.source);
    let secs = best.elapsed_ms as f64 / 1000.0;
    let reason = if reachable.len() == 1 {
        format!("仅 {} 可连通（{:.2}s）", label, secs)
    } else {
        format!("{} 延迟最低（{:.2}s）", label, secs)
    };
    (best.source.clone(), reason)
}

struct CacheEntry {
    at: Instant,
    outcome: ProbeOutcome,
}

fn probe_cache() -> &'static Mutex<HashMap<String, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_lookup(key: &str) -> Option<ProbeOutcome> {
    let guard = probe_cache().lock().ok()?;
    let entry = guard.get(key)?;
    let ttl = if entry.outcome.ok { CACHE_TTL_OK } else { CACHE_TTL_FAIL };
    if entry.at.elapsed() <= ttl {
        Some(entry.outcome.clone())
    } else {
        None
    }
}

fn cache_store(key: String, outcome: &ProbeOutcome) {
    if let Ok(mut guard) = probe_cache().lock() {
        guard.insert(
            key,
            CacheEntry {
                at: Instant::now(),
                outcome: outcome.clone(),
            },
        );
    }
}

async fn probe_cached(source: &str, url: &str) -> ProbeOutcome {
    let key = format!("{}|{}", source, url);
    if let Some(outcome) = cache_lookup(&key) {
        return outcome;
    }
    let outcome = probe_url(source, url).await;
    cache_store(key, &outcome);
    outcome
}

async fn probe_url(source: &str, url: &str) -> ProbeOutcome {
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let devnull = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut cmd = Command::new(curl_bin);
    hide_console(&mut cmd);
    cmd.args([
        "-sS",
        "-L",
        "-o",
        devnull,
        "--connect-timeout",
        PROBE_CONNECT_TIMEOUT_SECS,
        "--max-time",
        PROBE_MAX_TIME_SECS,
        "-w",
        "%{http_code} %{time_total}",
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let started = Instant::now();
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ProbeOutcome {
                source: source.to_string(),
                ok: false,
                status: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                error: format!("无法启动 {}：{}", curl_bin, e),
            }
        }
    };
    let output = match tokio::time::timeout(PROBE_HARD_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return ProbeOutcome {
                source: source.to_string(),
                ok: false,
                status: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                error: format!("等待 curl 探测失败：{}", e),
            }
        }
        Err(_) => {
            return ProbeOutcome {
                source: source.to_string(),
                ok: false,
                status: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                error: "探测超时".to_string(),
            }
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if let Some((status, elapsed_ms)) = parse_probe_output(&stdout) {
        let ok = output.status.success() && is_reachable_status(status);
        ProbeOutcome {
            source: source.to_string(),
            ok,
            status,
            elapsed_ms,
            error: if ok {
                String::new()
            } else if stderr.is_empty() {
                format!("HTTP {}", status)
            } else {
                stderr
            },
        }
    } else {
        ProbeOutcome {
            source: source.to_string(),
            ok: false,
            status: 0,
            elapsed_ms: started.elapsed().as_millis() as u64,
            error: if stderr.is_empty() { "无法解析探测结果".to_string() } else { stderr },
        }
    }
}

/// 2.9.2 追加修正：完整模型文件列表 API（用于计算整模型总字节数，把单文件 / 重建字节进度换算为整体百分比）。
pub fn file_tree_url(source: &str, repo: &str) -> String {
    let repo = repo.trim().trim_matches('/');
    match source {
        SOURCE_MODELSCOPE => format!(
            "https://www.modelscope.cn/api/v1/models/{}/repo/files?Revision=master&Recursive=true",
            repo
        ),
        SOURCE_HF_MIRROR => format!("https://hf-mirror.com/api/models/{}/tree/main?recursive=true", repo),
        _ => format!("https://huggingface.co/api/models/{}/tree/main?recursive=true", repo),
    }
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn include_matches(path: &str, include: &[String]) -> bool {
    let pats: Vec<&str> = include.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    if pats.is_empty() {
        return true;
    }
    pats.iter().any(|pat| glob_match(pat, path))
}

/// 解析文件树 API 并汇总完整模型字节数（支持 include 过滤；未知 / 空仓返回 None）。
/// HuggingFace：`[{type:"file", path, size, lfs:{size}}]`（LFS 大文件以 lfs.size 为准）；
/// ModelScope：`{Data:{Files:[{Type:"blob"|"tree", Path, Size}]}}`（仅统计 blob）。
pub fn parse_total_bytes(source: &str, body: &str, include: &[String]) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut total: u128 = 0;
    let mut matched = 0u64;
    if normalize_source(source) == SOURCE_MODELSCOPE {
        let files = v.get("Data")?.get("Files")?.as_array()?;
        for item in files {
            let typ = item.get("Type").and_then(|x| x.as_str()).unwrap_or("blob");
            if typ.eq_ignore_ascii_case("tree") || typ.eq_ignore_ascii_case("directory") {
                continue;
            }
            let Some(path) = item.get("Path").and_then(|x| x.as_str()) else {
                continue;
            };
            if !include_matches(path, include) {
                continue;
            }
            let size = item.get("Size").and_then(|x| x.as_u64()).unwrap_or(0);
            total = total.saturating_add(size as u128);
            matched += 1;
        }
    } else {
        let files = v.as_array()?;
        for item in files {
            let typ = item.get("type").and_then(|x| x.as_str()).unwrap_or("");
            if !typ.eq_ignore_ascii_case("file") {
                continue;
            }
            let Some(path) = item.get("path").and_then(|x| x.as_str()) else {
                continue;
            };
            if !include_matches(path, include) {
                continue;
            }
            let lfs_size = item
                .get("lfs")
                .and_then(|l| l.get("size"))
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let size = if lfs_size > 0 {
                lfs_size
            } else {
                item.get("size").and_then(|x| x.as_u64()).unwrap_or(0)
            };
            total = total.saturating_add(size as u128);
            matched += 1;
        }
    }
    if matched == 0 || total == 0 {
        return None;
    }
    u64::try_from(total).ok()
}

struct TotalCacheEntry {
    at: Instant,
    bytes: Option<u64>,
}

fn total_cache() -> &'static Mutex<HashMap<String, TotalCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, TotalCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn total_cache_lookup(key: &str) -> Option<Option<u64>> {
    let guard = total_cache().lock().ok()?;
    let entry = guard.get(key)?;
    let ttl = if entry.bytes.is_some() { TOTAL_CACHE_TTL_OK } else { TOTAL_CACHE_TTL_FAIL };
    if entry.at.elapsed() <= ttl {
        Some(entry.bytes)
    } else {
        None
    }
}

fn total_cache_store(key: String, bytes: Option<u64>) {
    if let Ok(mut guard) = total_cache().lock() {
        guard.insert(key, TotalCacheEntry { at: Instant::now(), bytes });
    }
}

/// 查询完整模型总字节数（带缓存与短超时；失败返回 0，由调用方回退到文件计数进度）。
pub async fn fetch_total_bytes(source: &str, repo: &str, include: &[String]) -> u64 {
    let repo = repo.trim().trim_matches('/');
    if repo.is_empty() {
        return 0;
    }
    let includes: Vec<String> = include
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let key = format!("{}|{}|{}", normalize_source(source), repo, includes.join(","));
    if let Some(cached) = total_cache_lookup(&key) {
        return cached.unwrap_or(0);
    }
    let url = file_tree_url(source, repo);
    let curl_bin = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl_bin);
    hide_console(&mut cmd);
    cmd.args([
        "-sS",
        "-L",
        "--compressed",
        "--connect-timeout",
        TOTAL_CONNECT_TIMEOUT_SECS,
        "--max-time",
        TOTAL_MAX_TIME_SECS,
        &url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    let result = async {
        let child = cmd.spawn().ok()?;
        let output = tokio::time::timeout(Duration::from_secs(12), child.wait_with_output()).await.ok()?.ok()?;
        if !output.status.success() {
            return None;
        }
        let body = String::from_utf8_lossy(&output.stdout);
        parse_total_bytes(source, &body, &includes)
    }
    .await;
    total_cache_store(key, result);
    result.unwrap_or(0)
}

/// 自动探测并解析模型的下载源（仅用于 source=auto；显式源不调用本函数）。
pub async fn resolve_source(repo: &str, ms_repo: &str, include: &[String]) -> ResolvedSource {
    let repo = repo.trim();
    let ms_repo = ms_repo.trim();
    let hf_url = model_probe_url(SOURCE_HF, repo);
    let mirror_url = model_probe_url(SOURCE_HF_MIRROR, repo);
    let ms_fut = async {
        if modelscope_eligible(ms_repo, include) {
            Some(probe_cached(SOURCE_MODELSCOPE, &model_probe_url(SOURCE_MODELSCOPE, ms_repo)).await)
        } else {
            None
        }
    };
    let (hf, mirror, ms) = tokio::join!(
        probe_cached(SOURCE_HF, &hf_url),
        probe_cached(SOURCE_HF_MIRROR, &mirror_url),
        ms_fut
    );
    let mut probes = vec![hf, mirror];
    if let Some(m) = ms {
        probes.push(m);
    }
    let (source, reason) = choose_from_probes(&probes);
    let effective_repo = if source == SOURCE_MODELSCOPE && !ms_repo.is_empty() {
        ms_repo.to_string()
    } else {
        repo.to_string()
    };
    ResolvedSource {
        source,
        repo: effective_repo,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(source: &str, ok: bool, status: u16, elapsed_ms: u64) -> ProbeOutcome {
        ProbeOutcome {
            source: source.to_string(),
            ok,
            status,
            elapsed_ms,
            error: String::new(),
        }
    }

    #[test]
    fn source_normalization_and_validation() {
        assert_eq!(normalize_source(" AUTO "), SOURCE_AUTO);
        assert_eq!(normalize_source("HuggingFace"), SOURCE_HF);
        assert_eq!(normalize_source("hf-mirror"), SOURCE_HF_MIRROR);
        assert_eq!(normalize_source("ModelScope"), SOURCE_MODELSCOPE);
        assert_eq!(normalize_source("unknown"), SOURCE_AUTO);
        assert!(is_valid_source("auto"));
        assert!(is_valid_source("hf-mirror"));
        assert!(!is_valid_source("nope"));
        assert_eq!(source_label(SOURCE_AUTO), "自动探测");
        assert_eq!(source_label(SOURCE_MODELSCOPE), "ModelScope");
    }

    #[test]
    fn probe_url_targets_model_api_for_each_source() {
        assert_eq!(
            model_probe_url(SOURCE_HF, "Wan-AI/Wan2.1-T2V-1.3B"),
            "https://huggingface.co/api/models/Wan-AI/Wan2.1-T2V-1.3B"
        );
        assert_eq!(
            model_probe_url(SOURCE_HF_MIRROR, "/org/repo/"),
            "https://hf-mirror.com/api/models/org/repo"
        );
        assert_eq!(
            model_probe_url(SOURCE_MODELSCOPE, "MiniMax/MiniMax-H3"),
            "https://www.modelscope.cn/api/v1/models/MiniMax/MiniMax-H3"
        );
    }

    #[test]
    fn probe_output_parser_handles_curl_metrics() {
        assert_eq!(parse_probe_output("200 0.745065\n"), Some((200, 745)));
        assert_eq!(parse_probe_output("404 0.3850"), Some((404, 385)));
        assert_eq!(parse_probe_output("000 4.009804"), Some((0, 4010)));
        assert_eq!(parse_probe_output("garbage"), None);
        assert_eq!(parse_probe_output("200 abc"), None);
        assert_eq!(parse_probe_output("200 -1"), None);
    }

    #[test]
    fn reachability_status_allows_gated_repos_but_not_missing_or_server_error() {
        assert!(is_reachable_status(200));
        assert!(is_reachable_status(307));
        assert!(is_reachable_status(401));
        assert!(is_reachable_status(403));
        assert!(!is_reachable_status(404));
        assert!(!is_reachable_status(500));
        assert!(!is_reachable_status(0));
    }

    #[test]
    fn choose_picks_reachable_lowest_latency_then_deterministic_tie_break() {
        let probes = vec![
            probe(SOURCE_HF, false, 0, 0),
            probe(SOURCE_HF_MIRROR, true, 200, 1260),
            probe(SOURCE_MODELSCOPE, true, 200, 740),
        ];
        let (source, reason) = choose_from_probes(&probes);
        assert_eq!(source, SOURCE_MODELSCOPE);
        assert!(reason.contains("ModelScope"));
        assert!(reason.contains("0.74s"));

        // 延迟相同：hf-mirror 优先于 ModelScope / HuggingFace
        let tied = vec![
            probe(SOURCE_HF, true, 200, 500),
            probe(SOURCE_MODELSCOPE, true, 200, 500),
            probe(SOURCE_HF_MIRROR, true, 200, 500),
        ];
        assert_eq!(choose_from_probes(&tied).0, SOURCE_HF_MIRROR);

        // 只有 HuggingFace 可连通（hf-mirror 404、ModelScope 404）
        let only_hf = vec![
            probe(SOURCE_HF, true, 200, 900),
            probe(SOURCE_HF_MIRROR, false, 404, 300),
            probe(SOURCE_MODELSCOPE, false, 404, 200),
        ];
        let (source, reason) = choose_from_probes(&only_hf);
        assert_eq!(source, SOURCE_HF);
        assert!(reason.contains("仅 HuggingFace 可连通"));
    }

    #[test]
    fn choose_falls_back_to_hf_mirror_when_all_probes_fail() {
        let probes = vec![
            probe(SOURCE_HF, false, 0, 4000),
            probe(SOURCE_HF_MIRROR, false, 0, 4000),
            probe(SOURCE_MODELSCOPE, false, 0, 4000),
        ];
        let (source, reason) = choose_from_probes(&probes);
        assert_eq!(source, SOURCE_HF_MIRROR);
        assert!(reason.contains("回退"));
    }

    #[test]
    fn modelscope_is_skipped_for_include_downloads_or_missing_repo() {
        assert!(modelscope_eligible("MiniMax/MiniMax-H3", &[]));
        assert!(modelscope_eligible("MiniMax/MiniMax-H3", &["  ".to_string()]));
        assert!(!modelscope_eligible("", &[]));
        assert!(!modelscope_eligible("MiniMax/MiniMax-H3", &["bf16.safetensors".to_string()]));
    }

    #[test]
    fn file_tree_urls_and_total_bytes_parsing() {
        assert_eq!(
            file_tree_url(SOURCE_HF, "Wan-AI/Wan2.1-T2V-1.3B"),
            "https://huggingface.co/api/models/Wan-AI/Wan2.1-T2V-1.3B/tree/main?recursive=true"
        );
        assert_eq!(
            file_tree_url(SOURCE_HF_MIRROR, "DataifyResearch/Minimax-h3_Singularity_V3"),
            "https://hf-mirror.com/api/models/DataifyResearch/Minimax-h3_Singularity_V3/tree/main?recursive=true"
        );
        assert_eq!(
            file_tree_url(SOURCE_MODELSCOPE, "MiniMax/MiniMax-H3"),
            "https://www.modelscope.cn/api/v1/models/MiniMax/MiniMax-H3/repo/files?Revision=master&Recursive=true"
        );
        let hf = r#"[
            {"type":"file","path":"config.json","size":662},
            {"type":"file","path":"model.safetensors","size":130,"lfs":{"size":66280502560}},
            {"type":"directory","path":"assets","size":0}
        ]"#;
        assert_eq!(parse_total_bytes(SOURCE_HF_MIRROR, hf, &[]), Some(66280503222));
        assert_eq!(
            parse_total_bytes(SOURCE_HF_MIRROR, hf, &["model.safetensors".to_string()]),
            Some(66280502560)
        );
        assert_eq!(parse_total_bytes(SOURCE_HF_MIRROR, hf, &["other.bin".to_string()]), None);
        let ms = r#"{"Code":200,"Data":{"Files":[
            {"Path":"FL2VA","Type":"tree","Size":0},
            {"Path":"FL2VA/a.bin","Type":"blob","Size":100},
            {"Path":"b.bin","Type":"blob","Size":250}
        ]}}"#;
        assert_eq!(parse_total_bytes(SOURCE_MODELSCOPE, ms, &[]), Some(350));
        assert_eq!(parse_total_bytes(SOURCE_MODELSCOPE, ms, &["*.bin".to_string()]), Some(350));
        assert_eq!(parse_total_bytes(SOURCE_MODELSCOPE, "{bad", &[]), None);
    }

    #[test]
    fn probe_cache_hits_fresh_entries_and_expires_by_outcome_ttl() {
        let ok_key = "unit-test-cache|ok-url";
        let fail_key = "unit-test-cache|fail-url";
        if let Ok(mut guard) = probe_cache().lock() {
            guard.remove(ok_key);
            guard.remove(fail_key);
        }
        let ok_outcome = probe(SOURCE_HF_MIRROR, true, 200, 120);
        let fail_outcome = probe(SOURCE_HF, false, 0, 4000);
        cache_store(ok_key.to_string(), &ok_outcome);
        cache_store(fail_key.to_string(), &fail_outcome);
        let hit = cache_lookup(ok_key).expect("fresh successful probe should hit cache");
        assert_eq!(hit.elapsed_ms, 120);
        assert_eq!(hit.source, SOURCE_HF_MIRROR);
        let fail_hit = cache_lookup(fail_key).expect("fresh failed probe should be cached briefly");
        assert!(!fail_hit.ok);

        // 成功探测 TTL 120s、失败探测 TTL 15s：人为回拨缓存时间验证过期未命中
        if let Ok(mut guard) = probe_cache().lock() {
            guard.insert(ok_key.to_string(), CacheEntry {
                at: Instant::now() - CACHE_TTL_OK - Duration::from_secs(1),
                outcome: ok_outcome.clone(),
            });
            guard.insert(fail_key.to_string(), CacheEntry {
                at: Instant::now() - CACHE_TTL_FAIL - Duration::from_secs(1),
                outcome: fail_outcome.clone(),
            });
        }
        assert!(cache_lookup(ok_key).is_none(), "expired successful entry must miss");
        assert!(cache_lookup(fail_key).is_none(), "expired failed entry must miss");
        if let Ok(mut guard) = probe_cache().lock() {
            guard.remove(ok_key);
            guard.remove(fail_key);
        }
    }
}
