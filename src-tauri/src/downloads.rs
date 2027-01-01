use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "download-tasks.json";

pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_PAUSED: &str = "paused";
pub const STATUS_INTERRUPTED: &str = "interrupted";
pub const STATUS_COMPLETED: &str = "completed";
pub const STATUS_FAILED: &str = "failed";

/// 2.9.2：同时下载的默认任务数（超出的任务进入队列，等待空闲槽位自动开始）。
pub const DEFAULT_CONCURRENCY: usize = 3;
/// 同时下载任务数上限（设置中可配置 1..=6）。
pub const MAX_CONCURRENCY: usize = 6;

/// 将并发上限钳制到 1..=6；0 或非法值回落到默认值。
pub fn clamp_concurrency(value: usize) -> usize {
    if value == 0 {
        DEFAULT_CONCURRENCY
    } else {
        value.min(MAX_CONCURRENCY)
    }
}

/// 持久化的模型下载任务（2.6.0）：支持暂停、继续、退出后下次启动自动续传。
/// 进度只保存任务元数据（不保存二进制），断点依赖 HuggingFace / ModelScope CLI 自身的未完成文件缓存。
#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DownloadJob {
    /// `dl-<12位十六进制>`，同时作为 Runtime 的 task_id / 运行日志文件名
    pub id: String,
    /// 目前仅 model
    pub kind: String,
    pub title: String,
    pub repo: String,
    /// auto | huggingface | hf-mirror | modelscope
    pub source: String,
    /// 自动探测时前端提供的 ModelScope 仓库（空表示暂无 / 不可用）
    #[serde(default)]
    pub ms_repo: String,
    /// 自动探测解析出的实际下载源（huggingface | hf-mirror | modelscope），断点续传沿用
    #[serde(default)]
    pub resolved_source: String,
    pub target_dir: String,
    pub include: Vec<String>,
    /// queued | running | paused | interrupted | completed | failed
    pub status: String,
    /// 0..100（完成时才到 100；运行中最高 99）
    pub progress: u32,
    /// 2.9.2 追加：完整模型总字节数（用于把单文件 / 重建字节进度换算为整模型百分比；0 表示未知）
    #[serde(default)]
    pub total_bytes: u64,
    /// 最近一条进度 / 状态说明
    pub detail: String,
    pub error: String,
    pub task_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

pub fn downloads_path() -> PathBuf {
    crate::constants::data_dir().join(FILE_NAME)
}

pub fn load(path: &Path) -> Vec<DownloadJob> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<DownloadJob>>(&raw) {
        Ok(jobs) => jobs,
        Err(err) => {
            // 2.9.2 追加修正：损坏的状态文件先改名备份保留证据，再以空队列启动，不能静默覆盖原文件。
            let backup = crate::util::backup_corrupt_file(path);
            crate::log::app_log(&format!(
                "downloads: 状态文件解析失败（{}），已备份到 {}",
                err,
                backup
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "（备份失败）".to_string())
            ));
            Vec::new()
        }
    }
}

pub fn save(path: &Path, jobs: &[DownloadJob]) -> Result<(), String> {
    let json = serde_json::to_string(jobs).map_err(|e| format!("序列化下载任务失败：{}", e))?;
    // 直接 rename 原子覆盖，不再先删旧文件（避免中途崩溃丢失整个下载队列）。
    crate::util::write_atomic(path, json.as_bytes()).map_err(|e| format!("写入下载任务文件失败：{}", e))
}

/// 启动恢复：上次进程退出时仍处于 running 的任务改为 interrupted（保留进度），
/// 等待调度器按并发上限自动续传；用户主动暂停（paused）与排队（queued）的任务保持不变。
pub fn restore_interrupted(path: &Path) -> Vec<DownloadJob> {
    let mut jobs = load(path);
    let mut changed = false;
    for job in jobs.iter_mut() {
        if job.status == STATUS_RUNNING {
            job.status = STATUS_INTERRUPTED.to_string();
            job.error.clear();
            job.detail = "上次退出时下载中断，将自动续传".to_string();
            job.updated_at = crate::util::now_ms();
            changed = true;
        }
    }
    if changed {
        let _ = save(path, &jobs);
    }
    jobs
}

/// 从 tqdm / CLI 输出行解析百分比，例如：
/// `Fetching 12 files:  33%|███ | 3/12 [..]`、`model.safetensors:  45%|...`、`Downloading 12%`。
/// 取行内第一个合法的 `数字%`（0..=100）；小数四舍五入取整。
pub fn parse_percent(line: &str) -> Option<u32> {
    let bytes = line.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b != b'%' {
            continue;
        }
        let mut j = i;
        // 跳过百分号前的空格
        while j > 0 && bytes[j - 1] == b' ' {
            j -= 1;
        }
        let end = j;
        let mut has_digit = false;
        while j > 0 && (bytes[j - 1].is_ascii_digit() || bytes[j - 1] == b'.') {
            if bytes[j - 1].is_ascii_digit() {
                has_digit = true;
            }
            j -= 1;
        }
        if !has_digit {
            continue;
        }
        if let Ok(v) = line[j..end].parse::<f64>() {
            if v.is_finite() && (0.0..=100.0).contains(&v) {
                return Some(v.round() as u32);
            }
        }
    }
    None
}

/// 只解析「完整模型」级别的汇总进度行，忽略单文件进度条 / 重建字节条：
/// - HuggingFace / hf-mirror：`Fetching 10 files:  70%|...| 7/10 [..]`（整仓文件计数）
/// - ModelScope：`Downloading:  45%|...| 5/11 [..]`（整仓文件计数；注意冒号，单文件旧格式为 `Downloading [file]:`）
/// - 兼容简单整体输出：`Downloading 12%`
/// 返回 None 的行（`model.safetensors: 45%`、`Reconstructing (incomplete total...): 4%`、
/// `Reconstruction complete: 100%`、`Downloading bytes` 等）仅用于更新当前文件 / 字节详情，不得改写整体进度。
pub fn parse_overall_percent(line: &str) -> Option<u32> {
    let t = line.trim_start();
    if t.starts_with("Fetching ") && t.contains(" files:") {
        return parse_percent(t);
    }
    if t.starts_with("Downloading:") {
        return parse_percent(t);
    }
    if t.starts_with("Downloading ")
        && !t.starts_with("Downloading bytes")
        && !t.starts_with("Downloading [")
    {
        return parse_percent(t);
    }
    None
}

/// 运行中整体进度只增不减（0..=99；真正退出码 0 才置 100%）。
/// 单文件进度条、多线程并发文件条与 Reconstructing 重建条都会反复回到 0%，
/// 不能直接作为整体百分比；整体进度由「字节 / 完整模型总字节」或 `parse_overall_percent` 汇总条驱动，
/// 并统一经本函数保证单调不回退。
pub fn advance_progress(current: u32, observed: u32) -> u32 {
    current.max(observed.min(99))
}

/// 解析 tqdm 的字节数显示（如 `737B`、`33.1GB`、`2.51M`、`0.00`）。
/// `divisor` 对应 tqdm 的 unit_divisor：HuggingFace / tqdm 默认 1000，ModelScope 显式 1024。
pub fn parse_tqdm_bytes(text: &str, divisor: f64) -> Option<u64> {
    let s = text.trim();
    if s.is_empty() || !divisor.is_finite() || divisor <= 1.0 {
        return None;
    }
    let mut end = 0usize;
    let mut dots = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch.is_ascii_digit() || ch == ',' {
            end = idx + ch.len_utf8();
        } else if ch == '.' && dots == 0 {
            dots += 1;
            end = idx + 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let number: String = s[..end].chars().filter(|c| *c != ',').collect();
    let value: f64 = number.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let unit = s[end..].trim();
    let mult = match unit {
        "" | "B" | "b" => 1.0,
        "k" | "K" | "KB" | "kB" | "KiB" => divisor,
        "M" | "MB" | "MiB" => divisor * divisor,
        "G" | "GB" | "GiB" => divisor.powi(3),
        "T" | "TB" | "TiB" => divisor.powi(4),
        _ => return None,
    };
    Some((value * mult).round() as u64)
}

/// 读取进度条最后一个 `|` 之后的 `done/total` 字节对（忽略倍数速率与方括号剩余时间）。
fn parse_tqdm_rate_pair(line: &str, divisor: f64) -> Option<(u64, u64)> {
    let bar = line.rfind('|')?;
    let after = &line[bar + 1..];
    let stats = after.split('[').next().unwrap_or(after);
    let stats = stats.split(',').next().unwrap_or(stats).trim();
    let (done_s, total_s) = stats.split_once('/')?;
    let done = parse_tqdm_bytes(done_s, divisor)?;
    let total = parse_tqdm_bytes(total_s, divisor)?;
    if total == 0 {
        return None;
    }
    Some((done.min(total), total))
}

/// 解析 HuggingFace Xet 重建条：`Reconstructing (incomplete total...): 4%|...| 1.01MB / 28.2MB, ...`
/// 返回 (已写字节累计 n, 当前进度条 total)。HF 的 total 会随文件开始递增，进度以 `n / 完整模型总字节` 为准。
pub fn parse_hf_reconstruct_bytes(line: &str) -> Option<(u64, u64)> {
    let t = line.trim_start();
    if !t.starts_with("Reconstructing") {
        return None;
    }
    parse_tqdm_rate_pair(t, 1000.0)
}

/// 解析单文件进度条：`Downloading [pytorch_model.bin]: 15%|...| 387k/2.51M [..]`（ModelScope）
/// 或旧版 HF `model.safetensors: 45%|...| 3.2G/7.1G [..]`；返回 (文件名, 已下载字节, 文件总字节)。
/// 汇总条 `Downloading: 5/11`、`Fetching N files`、`Reconstructing` 等不在此解析。
pub fn parse_file_progress(line: &str, divisor: f64) -> Option<(String, u64, u64)> {
    let t = line.trim_start();
    if t.starts_with("Fetching ")
        || t.starts_with("Reconstructing")
        || t.starts_with("Reconstruction complete")
    {
        return None;
    }
    let colon = t.find(':')?;
    let desc = t[..colon].trim();
    if desc.is_empty() || desc == "Downloading" || desc.starts_with("Downloading bytes") {
        return None;
    }
    let name = if let Some(rest) = desc.strip_prefix("Downloading [") {
        rest.strip_suffix(']')?
    } else {
        desc
    };
    if name.is_empty() {
        return None;
    }
    let (done, total) = parse_tqdm_rate_pair(t, divisor)?;
    Some((name.to_string(), done, total))
}

/// 解析 `Fetching N files` 中的文件总数，用于识别单文件下载（如 Singularity V3）。
pub fn parse_fetching_files_total(line: &str) -> Option<u64> {
    let t = line.trim_start();
    let rest = t.strip_prefix("Fetching ")?;
    let (num, _) = rest.split_once(" files")?;
    num.trim().parse::<u64>().ok()
}

/// 字节进度换算为整模型百分比（0..=100）；总字节未知或为 0 时返回 None，由调用方回退到文件计数进度。
pub fn byte_progress_percent(done: u64, total: u64) -> Option<u32> {
    if total == 0 {
        return None;
    }
    Some(((done.min(total) as u128 * 100) / total as u128) as u32)
}

/// 2.9.2：下载调度选择器（纯函数，便于单测）。
/// 返回下一个可以启动的任务下标：优先队列中 `queued`，其次上次中断的 `interrupted`；
/// 按 `updated_at` 升序（先来先下载），`exclude` 为当前已占用槽位 / 正在启动的任务 id，
/// `busy_targets` 为正在写入的目标目录（避免同一目录并发写入 / 旧进程与重下任务竞争）。
pub fn next_startable_index_with_busy_targets(jobs: &[DownloadJob], exclude: &[String], busy_targets: &[String]) -> Option<usize> {
    let mut best: Option<(i64, i64, usize)> = None;
    for (idx, job) in jobs.iter().enumerate() {
        if exclude.iter().any(|id| id == &job.id) {
            continue;
        }
        if !job.target_dir.trim().is_empty() {
            let key = target_dir_key(&job.target_dir);
            if busy_targets.iter().any(|t| t == &key) {
                continue;
            }
        }
        let priority = match job.status.as_str() {
            STATUS_QUEUED => 0,
            STATUS_INTERRUPTED => 1,
            _ => continue,
        };
        let key = (priority, job.updated_at, idx);
        if best.map(|b| (key.0, key.1, key.2) < b).unwrap_or(true) {
            best = Some(key);
        }
    }
    best.map(|b| b.2)
}

/// 兼容旧调用：无目标目录互斥的调度选择。
#[cfg(test)]
pub fn next_startable_index(jobs: &[DownloadJob], exclude: &[String]) -> Option<usize> {
    next_startable_index_with_busy_targets(jobs, exclude, &[])
}

/// 目标目录比较键：统一分隔符、去掉末尾分隔符并忽略 Windows 大小写。
pub fn target_dir_key(dir: &str) -> String {
    dir.trim()
        .trim_matches('"')
        .trim_end_matches(|c| c == '\\' || c == '/')
        .replace('/', "\\")
        .to_lowercase()
}

/// 从任务里取出可以优先续传的具体下载源（旧配置遗留 source=hf-mirror 等、或 auto 已解析的任务）。
pub fn concrete_job_source(job: &DownloadJob) -> Option<String> {
    let resolved = job.resolved_source.trim().to_lowercase();
    if crate::dl_source::is_valid_source(&resolved) && resolved != crate::dl_source::SOURCE_AUTO {
        return Some(resolved);
    }
    let src = crate::dl_source::normalize_source(&job.source);
    if src != crate::dl_source::SOURCE_AUTO {
        Some(src)
    } else {
        None
    }
}

/// 查找可复用的同模型下载任务（纯函数，便于单测）：返回最合适的任务下标。
/// 匹配条件：同仓库（或旧版 ModelScope 仓库别名 `ms_repo`）/ 目标目录 / include；source 精确匹配，
/// 或 source=auto 请求匹配旧版具体源（huggingface / hf-mirror / modelscope）且未带 resolved_source 的遗留任务。
/// 排序：精确 source 优先于遗留任务；可续传（非 completed 且 progress<100，包含 0%）优先；较新的优先。
pub fn find_download_job_index(
    jobs: &[DownloadJob],
    repo: &str,
    ms_repo: &str,
    source_norm: &str,
    target_dir: &str,
    includes: &[String],
) -> Option<usize> {
    let req_inc: Vec<&str> = includes.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
    let ms_repo = ms_repo.trim();
    let mut best: Option<((u8, u8, i64), usize)> = None;
    for (idx, job) in jobs.iter().enumerate() {
        if job.kind != "model" || job.target_dir != target_dir {
            continue;
        }
        let job_inc: Vec<&str> = job.include.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if job_inc != req_inc {
            continue;
        }
        let job_source = crate::dl_source::normalize_source(&job.source);
        let resolved = job.resolved_source.trim().to_lowercase();
        // 旧版 auto 请求 ModelScope 时旧任务 repo 可能是 ms_repo（如 MiniMax/MiniMax-H3），
        // 而新前端统一用 HF 仓库名请求；允许按 ms_repo 别名命中并迁移，避免显示旧任务却新建重复任务。
        let alias_match = !ms_repo.is_empty()
            && job.repo == ms_repo
            && (job_source == crate::dl_source::SOURCE_MODELSCOPE
                || resolved == crate::dl_source::SOURCE_MODELSCOPE
                || job_source == crate::dl_source::SOURCE_AUTO);
        if job.repo != repo && !alias_match {
            continue;
        }
        let exact = job_source == source_norm;
        let legacy = source_norm == crate::dl_source::SOURCE_AUTO
            && resolved.is_empty()
            && job_source != crate::dl_source::SOURCE_AUTO;
        if !exact && !legacy {
            continue;
        }
        let resumable = job.status != STATUS_COMPLETED && job.progress < 100;
        let score = (
            if exact { 0 } else { 1 },
            if resumable { 0 } else { 1 },
            i64::MAX - job.updated_at.max(0),
        );
        if best.map(|b| score < b.0).unwrap_or(true) {
            best = Some((score, idx));
        }
    }
    best.map(|b| b.1)
}

/// 任务进入终态时的字段更新。`run_state` 为 Runtime 的终态：success | failed | cancelled。
/// - 用户已点「暂停」→ 保持 paused，可继续
/// - 全局停止（cancelled）→ 视为 paused（可继续）
/// - success → completed 100%
/// - failed → failed + 错误信息
pub fn apply_terminal(job: &mut DownloadJob, run_state: &str, error: &str, now: i64) {
    match run_state {
        "success" => {
            job.status = STATUS_COMPLETED.to_string();
            job.progress = 100;
            job.error.clear();
            job.detail = "下载完成".to_string();
        }
        "cancelled" => {
            job.status = STATUS_PAUSED.to_string();
            job.error.clear();
            job.detail = "已暂停，已下载部分保留，可继续下载".to_string();
        }
        _ => {
            if job.status == STATUS_PAUSED {
                job.error.clear();
                job.detail = "已暂停，已下载部分保留，可继续下载".to_string();
            } else {
                job.status = STATUS_FAILED.to_string();
                let msg = if error.trim().is_empty() { "下载进程异常退出".to_string() } else { error.trim().to_string() };
                job.error = msg.clone();
                job.detail = msg;
            }
        }
    }
    job.updated_at = now;
}

/// `finish_download` 专用：只更新仍属于本次运行的任务状态，避免旧进程结束覆盖「暂停后立刻继续」
/// 已经改回 queued 的任务；cancelled 只对仍处于 running / paused 的任务生效。
pub fn apply_terminal_if_current(job: &mut DownloadJob, run_state: &str, error: &str, now: i64) -> bool {
    if job.status == STATUS_QUEUED {
        return false;
    }
    if run_state == "cancelled" && !matches!(job.status.as_str(), STATUS_RUNNING | STATUS_PAUSED) {
        return false;
    }
    apply_terminal(job, run_state, error, now);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, status: &str) -> DownloadJob {
        DownloadJob {
            id: id.to_string(),
            kind: "model".to_string(),
            title: "MiniMax-H3".to_string(),
            repo: "MiniMaxAI/MiniMax-H3".to_string(),
            source: "hf-mirror".to_string(),
            ms_repo: String::new(),
            resolved_source: String::new(),
            target_dir: "D:\\models\\MiniMax-H3".to_string(),
            include: vec![],
            status: status.to_string(),
            progress: 42,
            total_bytes: 0,
            detail: String::new(),
            error: String::new(),
            task_id: id.to_string(),
            created_at: 1,
            updated_at: 1,
        }
    }

    #[test]
    fn percent_parser_handles_tqdm_and_plain_lines() {
        assert_eq!(parse_percent("Fetching 12 files:  33%|███ | 4/12 [00:10<00:20, 1.2it/s]"), Some(33));
        assert_eq!(parse_percent("model-00001.safetensors:  45%|████ | 3.2G/7.1G [01:00<01:10]"), Some(45));
        assert_eq!(parse_percent("Downloading 12%"), Some(12));
        assert_eq!(parse_percent(" 99.6% done"), Some(100));
        assert_eq!(parse_percent("no percentage here"), None);
        assert_eq!(parse_percent("150% invalid"), None);
        assert_eq!(parse_percent("7%"), Some(7));
    }

    #[test]
    fn overall_progress_uses_model_summary_and_ignores_per_file_bars() {
        // 整体进度只认 HuggingFace「Fetching N files」与 ModelScope「Downloading: n/N」汇总条
        assert_eq!(parse_overall_percent("Fetching 10 files:   0%|          | 0/10 [00:00<?, ?it/s]"), Some(0));
        assert_eq!(parse_overall_percent("Fetching 10 files:  70%|███████   | 7/10 [00:05<00:03,  1.22s/it]"), Some(70));
        assert_eq!(parse_overall_percent("Downloading:  45%|████▌     | 5/11 [00:01<00:01,  3.63file/s]"), Some(45));
        assert_eq!(parse_overall_percent("Downloading 12%"), Some(12));
        // 单文件进度条 / 重建进度 / 字节速率 / 旧版单文件 desc 都不能改写整体进度
        assert_eq!(parse_overall_percent("config.json:   0%|          | 0.00/662 [00:00<?, ?B/s]"), None);
        assert_eq!(parse_overall_percent("pytorch_model.bin:  15%|█▌        | 387k/2.51M [00:00<00:01, 1.91MB/s]"), None);
        assert_eq!(parse_overall_percent("Reconstructing (incomplete total...):   4%|▎         | 1.01MB / 28.2MB,  103kB/s"), None);
        assert_eq!(parse_overall_percent("Reconstruction complete: 100%|██████████| 28.2MB / 28.2MB, 4.25MB/s"), None);
        assert_eq!(parse_overall_percent("Downloading bytes: ▏         |  433kB,  518kB/s"), None);
        assert_eq!(parse_overall_percent("Downloading [pytorch_model.bin]: 15%|█▌ | 387k/2.51M"), None);
    }

    #[test]
    fn progress_tracks_latest_value_and_caps_before_completion() {
        assert_eq!(advance_progress(0, 33), 33);
        assert_eq!(advance_progress(33, 10), 33, "整体进度不允许被单文件回退");
        assert_eq!(advance_progress(60, 100), 99);
        assert_eq!(advance_progress(99, 100), 99);
        assert_eq!(advance_progress(99, 5), 99);
    }

    #[test]
    fn model_progress_sequence_never_resets_on_per_file_lines() {
        // 取自 2.9.2 真实下载日志的混合顺序（HF Fetching + Reconstructing + 单文件；ModelScope Downloading + 并发单文件）
        let hf_sequence = [
            "Fetching 10 files:   0%|          | 0/10 [00:00<?, ?it/s]",
            "Reconstructing (incomplete total...): 100%|██████████|   737B /   737B",
            "Fetching 10 files:  10%|█         | 1/10 [00:00<00:05,  1.59it/s]",
            "Reconstructing (incomplete total...):   5%|▌         |   737B / 13.7kB",
            "Reconstructing (incomplete total...):  96%|█████████▌| 13.7kB / 14.2kB",
            "Fetching 10 files:  30%|███       | 3/10 [00:01<00:02,  2.79it/s]",
            "Reconstructing (incomplete total...):   3%|▎         | 14.2kB /  464kB",
            "Reconstructing (incomplete total...):   0%|          | 14.2kB / 27.7MB",
            "Reconstructing (incomplete total...):   4%|▎         | 1.01MB / 28.2MB,  103kB/s",
            "Fetching 10 files:  70%|███████   | 7/10 [00:05<00:03,  1.22s/it]",
            "Fetching 10 files:  90%|█████████ | 9/10 [00:05<00:00,  1.35it/s]",
            "Reconstructing (incomplete total...): 100%|██████████| 28.2MB / 28.2MB,  238kB/s",
            "Reconstruction complete: 100%|██████████| 28.2MB / 28.2MB, 4.25MB/s",
        ];
        let mut p = 0;
        let mut seen = Vec::new();
        for line in hf_sequence {
            if let Some(obs) = parse_overall_percent(line) {
                p = advance_progress(p, obs);
                seen.push(p);
            }
        }
        // HF 最后一个文件完成前 Fetching 汇总条停在 90%，由进程退出码 0 置 100%
        assert_eq!(seen, vec![0, 10, 30, 70, 90]);

        let ms_sequence = [
            "Downloading:   0%|          | 0/11 [00:00<?, ?file/s]",
            "Downloading:   9%|▉         | 1/11 [00:01<00:13,  1.30s/file]",
            "config.json:   0%|          | 0.00/662 [00:00<?, ?B/s]",
            "Downloading:  27%|██▋       | 3/11 [00:01<00:03,  2.55file/s]",
            "flax_model.msgpack:  32%|███▏      | 133k/412k [00:00<00:00, 1.05MB/s]",
            "pytorch_model.bin:   0%|          | 0.00/2.51M [00:00<?, ?B/s]",
            "Downloading:  45%|████▌     | 5/11 [00:01<00:01,  3.63file/s]",
            "pytorch_model.bin:   5%|▌         | 129k/2.51M [00:00<00:02, 1.13MB/s]",
            "merges.txt:  23%|██▎       | 106k/456k [00:00<00:01, 605kB/s]",
            "tf_model.h5:   0%|          | 0.00/452k [00:00<?, ?B/s]",
            "pytorch_model.bin:  15%|█▌        | 387k/2.51M [00:00<00:01, 1.91MB/s]",
            "Downloading:  64%|██████▎   | 7/11 [00:02<00:00,  4.51file/s]",
            "pytorch_model.bin: 100%|█████████▉| 2.51M/2.51M [00:00<00:00, 5.29MB/s]",
            "Downloading:  82%|████████▏ | 9/11 [00:02<00:00,  5.03file/s]",
            "Downloading:  100%|██████████| 11/11 [00:03<00:00,  3.41file/s]",
        ];
        let mut p = 0;
        let mut seen = Vec::new();
        for line in ms_sequence {
            if let Some(obs) = parse_overall_percent(line) {
                p = advance_progress(p, obs);
                seen.push(p);
            }
        }
        assert_eq!(seen, vec![0, 9, 27, 45, 64, 82, 99]);
    }

    #[test]
    fn scheduler_picks_queued_first_then_interrupted_fifo() {
        let mut q1 = sample("dl-q1", STATUS_QUEUED);
        q1.updated_at = 20;
        let mut q2 = sample("dl-q2", STATUS_QUEUED);
        q2.updated_at = 10;
        let mut i1 = sample("dl-i1", STATUS_INTERRUPTED);
        i1.updated_at = 1;
        let run = sample("dl-run", STATUS_RUNNING);
        let paused = sample("dl-paused", STATUS_PAUSED);
        let jobs = vec![q1, run, i1, paused, q2];
        let exclude: Vec<String> = vec![];
        // queued 中 updated_at 最小的是 dl-q2（索引 4），优先于 interrupted
        assert_eq!(next_startable_index(&jobs, &exclude), Some(4));
        let exclude = vec!["dl-q2".to_string()];
        assert_eq!(next_startable_index(&jobs, &exclude), Some(0));
        let exclude = vec!["dl-q2".to_string(), "dl-q1".to_string()];
        assert_eq!(next_startable_index(&jobs, &exclude), Some(2));
        let exclude = vec!["dl-q2".to_string(), "dl-q1".to_string(), "dl-i1".to_string()];
        assert_eq!(next_startable_index(&jobs, &exclude), None);
    }

    #[test]
    fn concurrency_is_clamped() {
        assert_eq!(clamp_concurrency(0), DEFAULT_CONCURRENCY);
        assert_eq!(clamp_concurrency(1), 1);
        assert_eq!(clamp_concurrency(6), 6);
        assert_eq!(clamp_concurrency(99), MAX_CONCURRENCY);
    }

    #[test]
    fn terminal_transitions_keep_resumable_states() {
        let mut paused = sample("dl-a", STATUS_PAUSED);
        apply_terminal(&mut paused, "cancelled", "", 10);
        assert_eq!(paused.status, STATUS_PAUSED);
        assert_eq!(paused.progress, 42);

        let mut stopped = sample("dl-b", STATUS_RUNNING);
        apply_terminal(&mut stopped, "cancelled", "", 10);
        assert_eq!(stopped.status, STATUS_PAUSED);
        assert_eq!(stopped.progress, 42);

        let mut ok = sample("dl-c", STATUS_RUNNING);
        apply_terminal(&mut ok, "success", "", 10);
        assert_eq!(ok.status, STATUS_COMPLETED);
        assert_eq!(ok.progress, 100);

        let mut bad = sample("dl-d", STATUS_PAUSED);
        apply_terminal(&mut bad, "failed", "进程退出", 10);
        assert_eq!(bad.status, STATUS_PAUSED, "paused job killed by stop must stay paused");

        let mut failed = sample("dl-e", STATUS_RUNNING);
        apply_terminal(&mut failed, "failed", "Python 不可用", 10);
        assert_eq!(failed.status, STATUS_FAILED);
        assert_eq!(failed.error, "Python 不可用");
    }

    #[test]
    fn store_roundtrip_and_restore_running_to_interrupted() {
        let dir = std::env::temp_dir().join(format!("lx2v-dl-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("download-tasks.json");
        let jobs = vec![sample("dl-run", STATUS_RUNNING), sample("dl-pause", STATUS_PAUSED), sample("dl-done", STATUS_COMPLETED)];
        save(&path, &jobs).expect("save");
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains('\n'), "download state must be compact JSON without pretty indentation");
        let restored = restore_interrupted(&path);
        assert_eq!(restored.len(), 3);
        assert_eq!(restored[0].status, STATUS_INTERRUPTED);
        assert_eq!(restored[0].progress, 42);
        assert!(restored[0].detail.contains("自动续传"));
        assert_eq!(restored[1].status, STATUS_PAUSED);
        assert_eq!(restored[2].status, STATUS_COMPLETED);
        // 再次加载（已持久化）
        let again = load(&path);
        assert_eq!(again[0].status, STATUS_INTERRUPTED);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn terminal_finish_does_not_overwrite_requeued_job() {
        // 暂停后立刻继续：状态已变回 queued，旧进程结束的 cancelled 结果不能覆盖它
        let mut requeued = sample("dl-requeue", STATUS_QUEUED);
        requeued.progress = 42;
        assert!(!apply_terminal_if_current(&mut requeued, "cancelled", "", 20));
        assert_eq!(requeued.status, STATUS_QUEUED);
        assert_eq!(requeued.progress, 42);
        assert!(!apply_terminal_if_current(&mut requeued, "success", "", 21));
        assert_eq!(requeued.status, STATUS_QUEUED);

        // 仍处于 running / paused 的任务收到 cancelled 时保留原有语义：变为 paused 可续传
        let mut running = sample("dl-running", STATUS_RUNNING);
        assert!(apply_terminal_if_current(&mut running, "cancelled", "", 22));
        assert_eq!(running.status, STATUS_PAUSED);
        let mut paused = sample("dl-paused", STATUS_PAUSED);
        assert!(apply_terminal_if_current(&mut paused, "cancelled", "", 23));
        assert_eq!(paused.status, STATUS_PAUSED);
    }

    #[test]
    fn scheduler_respects_target_dir_mutex_for_duplicate_downloads() {
        let mut a = sample("dl-target-a", STATUS_QUEUED);
        a.target_dir = "D:\\models\\SameDir\\".to_string();
        a.updated_at = 1;
        let mut b = sample("dl-target-b", STATUS_QUEUED);
        b.target_dir = "d:/models/samedir".to_string();
        b.updated_at = 2;
        let mut c = sample("dl-target-c", STATUS_QUEUED);
        c.target_dir = "D:\\models\\OtherDir".to_string();
        c.updated_at = 3;
        let jobs = vec![a, b, c];
        assert_eq!(target_dir_key("D:\\models\\SameDir\\"), "d:\\models\\samedir");
        let busy = vec![target_dir_key("d:/models/samedir/")];
        assert_eq!(next_startable_index_with_busy_targets(&jobs, &[], &busy), Some(2));
        let busy_other = vec![target_dir_key("D:\\models\\OtherDir")];
        assert_eq!(next_startable_index_with_busy_targets(&jobs, &[], &busy_other), Some(0));
        let busy_all = vec![target_dir_key("d:/models/samedir"), target_dir_key("d:/models/otherdir")];
        assert_eq!(next_startable_index_with_busy_targets(&jobs, &[], &busy_all), None);
    }

    #[test]
    fn auto_request_reuses_legacy_concrete_source_job_before_creating_new_one() {
        let mut legacy = sample("dl-legacy", STATUS_PAUSED);
        legacy.source = "hf-mirror".to_string();
        legacy.resolved_source.clear();
        legacy.updated_at = 50;
        let legacy_idx = 0;

        let mut exact_old = sample("dl-auto-old", STATUS_PAUSED);
        exact_old.source = "auto".to_string();
        exact_old.resolved_source = "hf-mirror".to_string();
        exact_old.progress = 0;
        exact_old.updated_at = 100;

        let mut exact_new = sample("dl-auto-new", STATUS_PAUSED);
        exact_new.source = "auto".to_string();
        exact_new.resolved_source = "hf-mirror".to_string();
        exact_new.progress = 65;
        exact_new.updated_at = 10;

        let mut wrong_source = sample("dl-other-source", STATUS_PAUSED);
        wrong_source.source = "modelscope".to_string();
        wrong_source.resolved_source.clear();
        wrong_source.updated_at = 999;

        let jobs = vec![legacy, exact_old.clone(), exact_new.clone(), wrong_source];
        // 精确 auto 匹配优先于遗留任务；progress=0 的未完成任务同样视为可续传，较新的 exact_old 优先
        assert_eq!(find_download_job_index(&jobs, &jobs[0].repo, "", "auto", &jobs[0].target_dir, &[]), Some(1));
        // 已完成的较新 exact_new 不如可续传的 exact_old 优先
        let mut done_new = exact_new.clone();
        done_new.status = STATUS_COMPLETED.to_string();
        let jobs2 = vec![jobs[0].clone(), exact_old.clone(), done_new];
        assert_eq!(find_download_job_index(&jobs2, &jobs2[0].repo, "", "auto", &jobs2[0].target_dir, &[]), Some(1));
        // 仅有遗留任务时 auto 请求复用旧具体源任务（保留断点），而不是新建
        let only_legacy = vec![jobs[0].clone()];
        assert_eq!(find_download_job_index(&only_legacy, &only_legacy[0].repo, "", "auto", &only_legacy[0].target_dir, &[]), Some(legacy_idx));
        assert_eq!(concrete_job_source(&only_legacy[0]).as_deref(), Some("hf-mirror"));
        // 显式 huggingface 请求不应匹配 hf-mirror 遗留任务
        assert_eq!(find_download_job_index(&only_legacy, &only_legacy[0].repo, "", "huggingface", &only_legacy[0].target_dir, &[]), None);
    }

    #[test]
    fn legacy_modelscope_repo_alias_matches_auto_request_and_keeps_resume() {
        let mut legacy = sample("dl-ms-legacy", STATUS_PAUSED);
        legacy.repo = "MiniMax/MiniMax-H3".to_string();
        legacy.source = "modelscope".to_string();
        legacy.progress = 0;
        let req_repo = "MiniMaxAI/MiniMax-H3";
        let ms_repo = "MiniMax/MiniMax-H3";
        assert_eq!(find_download_job_index(&[legacy.clone()], req_repo, ms_repo, "auto", &legacy.target_dir, &[]), Some(0));
        // 显式 huggingface 请求不能命中旧 ModelScope 任务
        assert_eq!(find_download_job_index(&[legacy.clone()], req_repo, ms_repo, "huggingface", &legacy.target_dir, &[]), None);
        assert_eq!(concrete_job_source(&legacy).as_deref(), Some("modelscope"));
    }

    #[test]
    fn byte_progress_parsers_cover_hf_single_file_and_modelscope() {
        let total = 66_280_502_560u64;
        let line = "Reconstructing (incomplete total...):  50%|█████     | 33.1GB / 66.3GB,  103kB/s";
        let (done, line_total) = parse_hf_reconstruct_bytes(line).expect("hf reconstruct bytes");
        assert_eq!(done, 33_100_000_000);
        assert_eq!(line_total, 66_300_000_000);
        assert_eq!(byte_progress_percent(line_total, total), Some(100));
        assert_eq!(byte_progress_percent(33_100_000_000, total), Some(49));
        assert_eq!(byte_progress_percent(1, 0), None);

        let ms = "Downloading [pytorch_model.bin]:  15%|█▌        | 387k/2.51M [00:00<00:01, 1.91MB/s]";
        let (name, d, t) = parse_file_progress(ms, 1024.0).expect("ms file progress");
        assert_eq!(name, "pytorch_model.bin");
        assert_eq!(d, 387 * 1024);
        assert_eq!(t, (2.51f64 * 1024.0 * 1024.0).round() as u64);
        let old_hf = "model-00001.safetensors:  45%|████ | 3.2G/7.1G [01:00<01:10]";
        let (n2, d2, t2) = parse_file_progress(old_hf, 1000.0).expect("old hf file progress");
        assert_eq!(n2, "model-00001.safetensors");
        assert_eq!(d2, 3_200_000_000);
        assert_eq!(t2, 7_100_000_000);
        assert_eq!(parse_file_progress("Fetching 10 files:  70%|...| 7/10", 1000.0), None);
        assert_eq!(parse_file_progress("Downloading:  45%|...| 5/11 [00:01]", 1024.0), None);
        assert_eq!(parse_fetching_files_total("Fetching 1 files:   0%|          | 0/1 [00:00<?, ?it/s]"), Some(1));
        assert_eq!(parse_fetching_files_total("Fetching 10 files:  70%|..."), Some(10));
        assert_eq!(parse_fetching_files_total("other"), None);
    }

    #[test]
    fn corrupt_state_is_backed_up_instead_of_silently_overwritten() {
        let dir = std::env::temp_dir().join(format!("lx2v-dl-corrupt-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("download-tasks.json");
        fs::write(&path, b"{not-json").unwrap();
        let jobs = load(&path);
        assert!(jobs.is_empty());
        assert!(!path.exists());
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), b"{not-json");
        let _ = fs::remove_dir_all(&dir);
    }
}