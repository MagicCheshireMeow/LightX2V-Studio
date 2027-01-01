use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::command::GenerationRequest;
use crate::util::now_ms;

pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_RUNNING: &str = "running";
pub const STATUS_SUCCESS: &str = "success";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_CANCELLED: &str = "cancelled";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct QueueTask {
    pub id: String,
    pub name: String,
    /// queued | running | success | failed | cancelled
    pub status: String,
    /// 入队时的完整参数快照（不可变）。
    pub snapshot: GenerationRequest,
    pub created_at: i64,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub ended_at: Option<i64>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub output_path: String,
    #[serde(default)]
    pub log_file: String,
    /// 以下两项不落盘，列举时按磁盘实际情况刷新。
    #[serde(default)]
    pub output_exists: bool,
    #[serde(default)]
    pub output_size: u64,
}

pub fn load(path: &Path) -> Vec<QueueTask> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<QueueTask>>(&text) {
        Ok(tasks) => tasks,
        Err(err) => {
            // 2.9.2 追加修正：损坏队列文件先备份保留，再以空队列启动，不再静默清空。
            let backup = crate::util::backup_corrupt_file(path);
            crate::log::app_log(&format!(
                "queue: 队列文件解析失败（{}），已备份到 {}",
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

pub fn save(path: &Path, tasks: &[QueueTask]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(tasks).map_err(|e| e.to_string())?;
    // 原子写：写临时文件并落盘后直接覆盖，失败时不回退到直接覆盖旧文件。
    crate::util::write_atomic(path, json.as_bytes())
}

/// 启动时恢复队列：上次退出时仍为 running 的任务标记为失败（保留重试入口），避免意外重跑长任务。
pub fn restore_interrupted(path: &Path) -> Vec<QueueTask> {
    let mut tasks = load(path);
    let mut changed = false;
    for task in tasks.iter_mut() {
        if task.status == STATUS_RUNNING {
            task.status = STATUS_FAILED.to_string();
            task.error = "程序上次退出时任务被中断（如需重跑请点击「重试」）".to_string();
            task.ended_at = Some(now_ms());
            changed = true;
        }
    }
    if changed {
        let _ = save(path, &tasks);
    }
    tasks
}

/// 刷新成功任务的输出文件状态（是否存在、大小）。
pub fn refresh_output_meta(tasks: &mut [QueueTask]) {
    for task in tasks.iter_mut() {
        if task.status == STATUS_SUCCESS && !task.output_path.is_empty() {
            match fs::metadata(&task.output_path) {
                Ok(meta) if meta.is_file() => {
                    task.output_exists = true;
                    task.output_size = meta.len();
                }
                _ => {
                    task.output_exists = false;
                    task.output_size = 0;
                }
            }
        } else {
            task.output_exists = false;
            task.output_size = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task() -> QueueTask {
        QueueTask {
            id: "t1".into(),
            name: "out.mp4".into(),
            status: STATUS_RUNNING.into(),
            snapshot: GenerationRequest::default(),
            created_at: 1,
            started_at: Some(2),
            ended_at: None,
            exit_code: None,
            error: String::new(),
            output_path: String::new(),
            log_file: String::new(),
            output_exists: false,
            output_size: 0,
        }
    }

    #[test]
    fn restore_interrupted_marks_running_failed() {
        let dir = std::env::temp_dir().join(format!("lx2v-queue-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("q.json");
        let mut queued = sample_task();
        queued.id = "t2".into();
        queued.status = STATUS_QUEUED.into();
        save(&path, &[sample_task(), queued]).unwrap();
        let restored = restore_interrupted(&path);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].status, STATUS_FAILED);
        assert!(restored[0].error.contains("中断"));
        assert_eq!(restored[1].status, STATUS_QUEUED);
        let reloaded = load(&path);
        assert_eq!(reloaded[0].status, STATUS_FAILED);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_queue_file_is_backed_up_and_preserved() {
        let dir = std::env::temp_dir().join(format!("lx2v-queue-corrupt-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("q.json");
        fs::write(&path, b"{broken-queue").unwrap();
        let tasks = load(&path);
        assert!(tasks.is_empty());
        assert!(!path.exists());
        let backups: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.to_string_lossy().contains(".corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), b"{broken-queue");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_output_meta_checks_disk() {
        let dir = std::env::temp_dir().join(format!("lx2v-queue-meta-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("out.mp4");
        fs::write(&file, b"12345").unwrap();
        let mut task = sample_task();
        task.status = STATUS_SUCCESS.into();
        task.output_path = file.to_string_lossy().to_string();
        let mut tasks = vec![task];
        refresh_output_meta(&mut tasks);
        assert!(tasks[0].output_exists);
        assert_eq!(tasks[0].output_size, 5);
        let _ = fs::remove_dir_all(&dir);
    }
}