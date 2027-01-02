use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 原子写文件：先写同目录临时文件并落盘，再直接 rename 覆盖目标（Windows 下 std rename 会原子替换已存在文件，
/// 不先删目标，避免 remove + rename 之间的空窗期导致状态文件丢失）。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let tmp = path.with_extension(match path.extension().and_then(|s| s.to_str()) {
        Some(ext) if !ext.is_empty() => format!("{ext}.tmp"),
        _ => "tmp".to_string(),
    });
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("写入临时文件失败：{e}"))?;
        f.write_all(bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
        f.sync_all().map_err(|e| format!("刷新临时文件失败：{e}"))?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("替换目标文件失败：{err}"));
    }
    Ok(())
}

/// 备份损坏的状态文件（同目录 `.corrupt-<时间戳>.bak`），保留原内容供排查与手工恢复。
pub fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let backup = path.with_file_name(format!("{name}.corrupt-{stamp}.bak"));
    fs::rename(path, &backup).ok().map(|_| backup)
}

/// 只读文件末尾最多 `max_bytes` 字节（用于结束下载时检测缺依赖，避免同步读入整份大日志）。
pub fn read_file_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut f) = fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if start > 0 && f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Windows 下可读的文件大小：1024 进制逐级换算 B→KB→MB→GB→TB，保留一位小数。
#[allow(dead_code)]
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

/// 命令预览/复制用：按 Windows 命令行习惯给含空白或特殊字符的参数加双引号。
pub fn quote_win_arg(arg: &str) -> String {
    if arg.is_empty() {
        return "\"\"".to_string();
    }
    let needs_quote = arg.chars().any(|c| {
        c.is_whitespace() || matches!(c, '&' | '|' | '<' | '>' | '^' | '"' | '(' | ')')
    });
    if !needs_quote {
        return arg.to_string();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if ch == '"' {
            out.push_str("\\\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

pub fn is_image_task(task: &str) -> bool {
    matches!(task, "t2i" | "i2i" | "ti2i")
}

/// 超分辨率任务（RelayVSR / SwiftVR / SeedVR2）：输入可为视频或图片，不需要提示词与尺寸校验。
pub fn is_sr_task(task: &str) -> bool {
    task == "sr"
}

pub fn is_video_task(task: &str) -> bool {
    !is_image_task(task) && !is_sr_task(task)
}

/// MiniMax-H3 音视频任务（t2av / i2av / l2av / fl2av / ref2av）。
pub fn is_h3_task(task: &str) -> bool {
    matches!(task, "t2av" | "i2av" | "l2av" | "fl2av" | "ref2av")
}

/// MiniMax-H3 音视频模型家族（不含 minimax_h3_image 与 minimax_h3_causal）。
/// 2.4.0 上游新增 minimax_h3_subject_replace / minimax_h3_remake 两个 ref2av 编辑模式。
pub fn is_h3_video_model(model_cls: &str) -> bool {
    matches!(
        model_cls.trim().to_ascii_lowercase().as_str(),
        "minimax_h3"
            | "minimax_h3_animate"
            | "minimax_h3_replace"
            | "minimax_h3_subject_replace"
            | "minimax_h3_remake"
    )
}

/// MiniMax-H3 视频编辑模式（仅支持 ref2av，输入驱动视频 + 参考图）。
pub fn is_h3_edit_model(model_cls: &str) -> bool {
    matches!(
        model_cls.trim().to_ascii_lowercase().as_str(),
        "minimax_h3_animate" | "minimax_h3_replace" | "minimax_h3_subject_replace" | "minimax_h3_remake"
    )
}

/// MAGI-2 音视频模型（magi2 / magi2-preview）。
pub fn is_magi2_model(model_cls: &str) -> bool {
    matches!(model_cls.trim().to_ascii_lowercase().as_str(), "magi2" | "magi2-preview")
}

/// MAGI-2-preview（114B 预览版）：请求规格走 `--size 高 宽` + 预览 / 精修专用参数，
/// 不接受官方 magi2 的 `--seconds` / `--aspect_ratio` / `--resolution` / `--fps` / `--reference_groups`。
pub fn is_magi2_preview_model(model_cls: &str) -> bool {
    model_cls.trim().eq_ignore_ascii_case("magi2-preview")
}

/// 2.4.0 上游仅接受 `--size`、不接受 `--aspect_ratio` 的图像模型。
pub fn image_model_size_only(model_cls: &str) -> bool {
    matches!(
        model_cls.trim().to_ascii_lowercase().as_str(),
        "moss_image" | "ideogram" | "hunyuan_image3"
    )
}

/// 上游 `i2i` / `ti2i` 中 `image_path` 为列表（支持多张参考图）的模型。
pub fn image_model_multi_ref(model_cls: &str) -> bool {
    matches!(
        model_cls.trim().to_ascii_lowercase().as_str(),
        "qwen_image" | "qwen_image_21" | "minimax_h3_image" | "ideogram" | "hunyuan_image3" | "z_image" | "flux2"
    )
}

/// 任务是否需要 `--image_path` 输入（首帧 / 参考图）。ref2av 的多参考素材单独处理。
pub fn task_uses_image(task: &str) -> bool {
    matches!(
        task,
        "i2v" | "i2i" | "ti2i" | "flf2v" | "s2v" | "rs2v" | "i2av" | "fl2av" | "refa2v" | "refa2av"
    )
}

pub fn task_uses_last_frame(task: &str) -> bool {
    matches!(task, "flf2v" | "l2av" | "fl2av")
}

pub fn task_uses_audio(task: &str) -> bool {
    matches!(task, "s2v" | "rs2v" | "refa2v" | "refa2av" | "ltx2_s2v")
}

/// 字母数字短 ID（用于日志文件名等）。
pub fn safe_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// 极简 base64 编码（避免为图片预览引入额外依赖）。
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut i = 0usize;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = (data[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

/// 去掉终端 ANSI 转义序列，避免日志面板出现乱码控制符。
pub fn strip_ansi(input: &str) -> String {
    if !input.contains('\u{1b}') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                while let Some(&c) = chars.peek() {
                    chars.next();
                    if c.is_ascii_alphabetic() || c == '@' {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

/// 简单 shell 风格拆分（支持单引号、双引号、反斜杠转义引号）。
pub fn split_args(input: &str) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    if matches!(chars.peek(), Some('"') | Some('\\')) {
                        if let Some(next) = chars.next() {
                            current.push(next);
                        }
                    } else {
                        current.push(ch);
                    }
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    quote = Some(ch);
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                } else {
                    current.push(ch);
                    has_token = true;
                }
            }
        }
    }
    if has_token || !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_size_standard() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024 - 1024 * 100), "2.9 MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1.0 GB");
    }

    #[test]
    fn split_args_basic() {
        assert_eq!(split_args("  --a 1 --b \"hello world\" --c 'x y' "), vec!["--a", "1", "--b", "hello world", "--c", "x y"]);
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("--x=\"a b\""), vec!["--x=a b"]);
        assert_eq!(split_args("--p \"say \\\"hi\\\"\""), vec!["--p", "say \"hi\""]);
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_win_arg("abc"), "abc");
        assert_eq!(quote_win_arg("a b"), "\"a b\"");
        assert_eq!(quote_win_arg(""), "\"\"");
        assert_eq!(quote_win_arg("a&b"), "\"a&b\"");
    }

    #[test]
    fn base64_roundtrip_cases() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"hello world"), "aGVsbG8gd29ybGQ=");
    }

    #[test]
    fn ansi_strip() {
        assert_eq!(strip_ansi("\u{1b}[32mok\u{1b}[0m"), "ok");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn atomic_write_replaces_existing_and_tail_reads_limit() {
        let dir = std::env::temp_dir().join(format!("lx2v-util-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        write_atomic(&path, b"first").unwrap();
        write_atomic(&path, b"second-longer").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second-longer");
        assert_eq!(read_file_tail(&path, 6), "longer");
        assert_eq!(read_file_tail(&path, 4096), "second-longer");
        // 损坏文件备份后原文件被移走，备份内容保持不变
        let corrupt = dir.join("bad.json");
        fs::write(&corrupt, b"{oops").unwrap();
        let backup = backup_corrupt_file(&corrupt).expect("backup path");
        assert!(!corrupt.exists());
        assert_eq!(fs::read(&backup).unwrap(), b"{oops");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn task_helpers() {
        assert!(is_image_task("t2i"));
        assert!(is_image_task("i2i"));
        assert!(!is_image_task("t2v"));
        assert!(task_uses_image("i2v"));
        assert!(!task_uses_image("t2v"));
        assert!(task_uses_last_frame("flf2v"));
        assert!(task_uses_audio("s2v"));
        // MiniMax-H3 音视频任务
        assert!(is_h3_task("t2av"));
        assert!(is_h3_task("ref2av"));
        assert!(!is_h3_task("t2v"));
        assert!(is_video_task("t2av"));
        assert!(task_uses_image("i2av"));
        assert!(task_uses_image("fl2av"));
        assert!(task_uses_last_frame("l2av"));
        assert!(task_uses_last_frame("fl2av"));
        assert!(!task_uses_image("l2av"));
        assert!(!task_uses_last_frame("i2av"));
        assert!(!task_uses_image("t2av"));
    }
}