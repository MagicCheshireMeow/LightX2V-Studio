use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Local;

use crate::constants;

/// 追加一行应用日志到 `<数据目录>/logs/app.log`，超过 2 MB 时轮转为 app.log.1。
pub fn app_log(message: &str) {
    let dir = constants::logs_dir();
    let _ = fs::create_dir_all(&dir);
    let path = constants::app_log_path();
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let backup = dir.join("app.log.1");
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(&path, &backup);
        }
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let stamp = Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(file, "[{}] {}", stamp, message);
    }
}

pub fn read_app_log(max_lines: usize) -> Vec<String> {
    let max_lines = max_lines.max(1);
    let path = constants::app_log_path();
    let Ok(meta) = fs::metadata(&path) else {
        return Vec::new();
    };
    // 2.9.2 优化：仅读取末尾 512KB（日志轮转上限 2MB）；行不够时回退整文件读取，保证返回最后 N 行。
    const TAIL_BYTES: u64 = 512 * 1024;
    let size = meta.len();
    if size > TAIL_BYTES {
        if let Ok(mut file) = File::open(&path) {
            let start = size - TAIL_BYTES;
            if file.seek(SeekFrom::Start(start)).is_ok() {
                let mut bytes = Vec::with_capacity(TAIL_BYTES as usize);
                if file.read_to_end(&mut bytes).is_ok() {
                    let text = String::from_utf8_lossy(&bytes);
                    let mut lines: Vec<&str> = text.lines().collect();
                    if !lines.is_empty() {
                        lines.remove(0); // 丢掉从中间截断的首行
                    }
                    if lines.len() >= max_lines {
                        let s = lines.len() - max_lines;
                        return lines[s..].iter().map(|s| s.to_string()).collect();
                    }
                }
            }
        }
    }
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(max_lines);
            lines[start..].iter().map(|s| s.to_string()).collect()
        }
        Err(_) => Vec::new(),
    }
}

pub fn clear_app_log() {
    let _ = fs::write(constants::app_log_path(), b"");
}

/// 2.9.2 优化：运行日志文件句柄缓存（最多保留 8 个最近写入的日志），避免每行进度都 open/close 一次。
fn open_run_logs() -> &'static Mutex<Vec<(PathBuf, File)>> {
    static OPEN_LOGS: OnceLock<Mutex<Vec<(PathBuf, File)>>> = OnceLock::new();
    OPEN_LOGS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 追加一行运行日志到指定日志文件（忽略 IO 错误，日志失败不影响生成）。
pub fn append_run_line(path: &Path, line: &str) {
    let key = path.to_path_buf();
    let mut cache = open_run_logs()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(pos) = cache.iter().position(|(p, _)| p == &key) {
        let (p, mut file) = cache.remove(pos);
        if writeln!(file, "{}", line).is_ok() {
            cache.push((p, file));
        }
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}", line);
        cache.push((key, file));
        if cache.len() > 8 {
            cache.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_and_read_file() {
        let dir = std::env::temp_dir().join(format!("lx2v-log-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("run-test.log");
        append_run_line(&path, "line-1");
        append_run_line(&path, "line-2");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("line-1"));
        assert!(text.contains("line-2"));
        let _ = fs::remove_dir_all(&dir);
    }
}