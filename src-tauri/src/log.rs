use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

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
    let path = constants::app_log_path();
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(max_lines.max(1));
            lines[start..].iter().map(|s| s.to_string()).collect()
        }
        Err(_) => Vec::new(),
    }
}

pub fn clear_app_log() {
    let _ = fs::write(constants::app_log_path(), b"");
}

/// 追加一行运行日志到指定日志文件（忽略 IO 错误，日志失败不影响生成）。
pub fn append_run_line(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}", line);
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