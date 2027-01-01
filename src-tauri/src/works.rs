//! 2.0 资产中心 · 作品扫描 / 侧车元数据 / 白名单删除。
//!
//! 设计：
//! - `scan_works(dirs, limit)` 只扫描给定输出目录的一级媒体文件（视频 / 图像），按修改时间倒序；
//!   若存在 `<文件>.meta.json` 侧车元数据（生成任务成功时由 runtime 写入，含参数快照 request）则一并返回。
//! - `write_work_meta` 在生成成功后写入侧车元数据，供资产中心「载入参数」/「舞台」展示使用。
//! - `remove_work` 只允许删除 roots（输出目录白名单）内的文件，并同步删除侧车 `.meta.json`。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;
use serde_json::Value;

use crate::command::GenerationRequest;
use crate::util::now_ms;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorkEntry {
    pub path: String,
    pub name: String,
    pub dir: String,
    pub ext: String,
    /// video | image
    pub kind: String,
    pub size_bytes: u64,
    pub modified_ms: i64,
    pub has_meta: bool,
    /// 侧车 `<输出>.meta.json` 的原始 JSON（含 request 参数快照）。
    pub meta: Option<Value>,
}

/// 按扩展名判断媒体类型；不是作品媒体（视频 / 图像）返回 None。
pub fn media_kind(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "mp4" | "webm" | "mov" | "mkv" | "avi" => Some("video"),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => Some("image"),
        _ => None,
    }
}

pub fn meta_path_for(output: &str) -> PathBuf {
    PathBuf::from(format!("{}.meta.json", output))
}

fn path_key(p: &str) -> String {
    p.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct PendingWork {
    path: String,
    name: String,
    dir: String,
    ext: String,
    kind: &'static str,
    size_bytes: u64,
    modified_ms: i64,
}

/// 扫描多个输出目录的一级媒体文件（去重目录与文件，按修改时间倒序，limit<=0 表示不限制）。
/// 2.9.2 追加优化：先排序并按 limit 截断，再只读取最终保留作品的侧车 `.meta.json`；去重改用 HashSet。
pub fn scan_works(dirs: &[String], limit: usize) -> Vec<WorkEntry> {
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let mut seen_files: HashSet<String> = HashSet::new();
    let mut pending: Vec<PendingWork> = Vec::new();
    for raw in dirs {
        let dir = raw.trim();
        if dir.is_empty() {
            continue;
        }
        let dkey = path_key(dir);
        if !seen_dirs.insert(dkey) {
            continue;
        }
        let rd = match fs::read_dir(dir) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for ent in rd.flatten() {
            let p = ent.path();
            let meta = match ent.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match media_kind(&ext) {
                Some(k) => k,
                None => continue,
            };
            let path_str = p.to_string_lossy().to_string();
            if !seen_files.insert(path_key(&path_str)) {
                continue;
            }
            pending.push(PendingWork {
                name: p
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                dir: p
                    .parent()
                    .map(|x| x.to_string_lossy().to_string())
                    .unwrap_or_default(),
                ext,
                kind,
                size_bytes: meta.len(),
                modified_ms: mtime_ms(&meta),
                path: path_str,
            });
        }
    }
    pending.sort_by(|a, b| b.modified_ms.cmp(&a.modified_ms));
    if limit > 0 && pending.len() > limit {
        pending.truncate(limit);
    }
    pending
        .into_iter()
        .map(|item| {
            let meta_val = fs::read_to_string(meta_path_for(&item.path))
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok());
            WorkEntry {
                path: item.path,
                name: item.name,
                dir: item.dir,
                ext: item.ext,
                kind: item.kind.to_string(),
                size_bytes: item.size_bytes,
                modified_ms: item.modified_ms,
                has_meta: meta_val.is_some(),
                meta: meta_val,
            }
        })
        .collect()
}

/// 生成任务成功后写入 `<输出>.meta.json`（request 与队列快照同构，可供「载入参数」复用）。
pub fn write_work_meta(output: &str, task_name: &str, request: &GenerationRequest) -> Result<(), String> {
    let p = Path::new(output);
    if !p.is_file() {
        return Err("输出文件不存在，跳过写入作品元数据".to_string());
    }
    let meta = serde_json::json!({
        "kind": "lightx2v-studio-work",
        "version": 1,
        "taskName": task_name,
        "createdAt": now_ms(),
        "request": request,
    });
    let text = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
    crate::util::write_atomic(&meta_path_for(output), text.as_bytes())
        .map_err(|e| format!("写入作品元数据失败: {}", e))
}

/// 删除白名单 roots 内的作品文件及其侧车元数据。
pub fn remove_work(path: &str, roots: &[String]) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("路径为空".to_string());
    }
    let target = PathBuf::from(trimmed);
    let canon = fs::canonicalize(&target).map_err(|e| format!("文件不存在或无法访问：{}", e))?;
    let allowed = roots.iter().any(|r| {
        let rt = r.trim();
        if rt.is_empty() {
            return false;
        }
        match fs::canonicalize(rt) {
            Ok(root) => canon.starts_with(&root),
            Err(_) => false,
        }
    });
    if !allowed {
        return Err("该文件不在受信任的输出目录内，已拒绝删除".to_string());
    }
    if !canon.is_file() {
        return Err("目标不是文件".to_string());
    }
    fs::remove_file(&canon).map_err(|e| format!("删除文件失败：{}", e))?;
    let mp = meta_path_for(&canon.to_string_lossy());
    if mp.is_file() {
        let _ = fs::remove_file(&mp);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("lx2v-works-{}-{}-{}", tag, std::process::id(), n));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn media_kind_rules() {
        assert_eq!(media_kind("MP4"), Some("video"));
        assert_eq!(media_kind("webm"), Some("video"));
        assert_eq!(media_kind("PNG"), Some("image"));
        assert_eq!(media_kind("jpeg"), Some("image"));
        assert_eq!(media_kind("json"), None);
        assert_eq!(media_kind("txt"), None);
        assert_eq!(media_kind(""), None);
    }

    #[test]
    fn scan_works_reads_meta_sorts_and_dedupes() {
        let root = temp_dir("scan");
        let a = root.join("a.mp4");
        let b = root.join("b.png");
        let c = root.join("c.txt");
        fs::write(&a, b"video-bytes").unwrap();
        fs::write(&b, b"png").unwrap();
        fs::write(&c, b"skip").unwrap();
        // 子目录不扫描（只扫一级）
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("d.mp4"), b"x").unwrap();
        let req = GenerationRequest {
            task: "t2v".into(),
            prompt: "橘猫".into(),
            width: 832,
            height: 480,
            ..Default::default()
        };
        write_work_meta(&a.to_string_lossy(), "a.mp4", &req).unwrap();
        let dirs = vec![
            root.to_string_lossy().to_string(),
            root.to_string_lossy().to_string().to_uppercase(),
        ];
        let list = scan_works(&dirs, 100);
        assert_eq!(list.len(), 2, "{:?}", list);
        let va = list.iter().find(|w| w.name == "a.mp4").unwrap();
        assert_eq!(va.kind, "video");
        assert_eq!(va.ext, "mp4");
        assert_eq!(va.size_bytes, 11);
        assert!(va.has_meta);
        let meta = va.meta.as_ref().unwrap();
        assert_eq!(meta["taskName"], "a.mp4");
        assert_eq!(meta["request"]["prompt"], "橘猫");
        assert_eq!(meta["request"]["width"], 832);
        let vb = list.iter().find(|w| w.name == "b.png").unwrap();
        assert_eq!(vb.kind, "image");
        assert!(!vb.has_meta);
        assert!(vb.meta.is_none());
        // limit 生效
        assert_eq!(scan_works(&dirs, 1).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remove_work_enforces_whitelist_and_cleans_meta() {
        let root = temp_dir("rm-root");
        let other = temp_dir("rm-other");
        let inside = root.join("out.mp4");
        let outside = other.join("secret.mp4");
        fs::write(&inside, b"1").unwrap();
        fs::write(&outside, b"2").unwrap();
        let req = GenerationRequest { task: "t2v".into(), ..Default::default() };
        write_work_meta(&inside.to_string_lossy(), "out.mp4", &req).unwrap();
        let meta = meta_path_for(&inside.to_string_lossy());
        assert!(meta.is_file());
        let roots = vec![root.to_string_lossy().to_string()];
        // 白名单外拒绝删除，文件保留
        let err = remove_work(&outside.to_string_lossy(), &roots).unwrap_err();
        assert!(err.contains("受信任"), "{}", err);
        assert!(outside.is_file());
        // 白名单内允许删除文件与侧车元数据
        remove_work(&inside.to_string_lossy(), &roots).unwrap();
        assert!(!inside.exists());
        assert!(!meta.exists());
        // 不存在 / 空路径报错
        assert!(remove_work("", &roots).is_err());
        assert!(remove_work(&inside.to_string_lossy(), &roots).is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&other);
    }
}