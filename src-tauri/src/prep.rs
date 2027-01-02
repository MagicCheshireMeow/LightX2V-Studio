//! MiniMax-H3 Singularity V3 一键准备：状态检测 + 转换/AdaLN 缓存任务计划。
//!
//! 真实的重活由内嵌的 `singularity_prep.py` 在引擎 Python 环境中执行：
//!   1) 纯标准库流式转换 ComfyUI 单文件 BF16 → LightX2V 原生 diffusers 格式；
//!   2) 调用 LightX2V `tools/cache_minimax_h3_adaln/cache_minimax_h3_adaln.py` 生成 AdaLN 缓存。
//! 本模块只负责路径约定、文件头/metadata 校验、缓存 manifest 校验以及 UI 状态汇总。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

pub const SOURCE_NAME: &str = "Minimax-h3_Singularity_ref2va_v3_bf16.safetensors";
pub const CONVERTED_REL: &str = "editing/singularity_v3_bf16.safetensors";
pub const CONFIG_REL: &str = crate::catalog::SINGULARITY_PRESET_TARGET;
pub const CACHE_SCRIPT_REL: &str = "tools/cache_minimax_h3_adaln/cache_minimax_h3_adaln.py";
pub const LEGACY_DIR_NAME: &str = "MiniMax-H3-Singularity-V3";
pub const H3_DIR_NAME: &str = "MiniMax-H3";
pub const H3_STEPS: i64 = 29;
pub const H3_VIDEO_SHIFT: f64 = 12.0;
pub const H3_AUDIO_SHIFT: f64 = 3.0;
pub const H3_LAYERS: i64 = 50;
pub const CONVERTED_TENSOR_COUNT: usize = 638;

const PREP_SCRIPT: &str = include_str!("../scripts/singularity_prep.py");

pub const NATIVE_REQUIRED_KEYS: &[&str] = &[
    "proj_in.weight",
    "proj_in.bias",
    "audio_proj_in.weight",
    "audio_proj_in.bias",
    "context_embedder.weight",
    "context_embedder.bias",
    "time_embedder.linear_1.weight",
    "time_embedder.linear_1.bias",
    "time_embedder.linear_2.weight",
    "time_embedder.linear_2.bias",
    "norm_out.norm.weight",
    "norm_out.linear.weight",
    "norm_out.linear.bias",
    "proj_out.weight",
    "proj_out.bias",
    "audio_proj_out.weight",
    "audio_proj_out.bias",
    "token_refiner.final_norm.weight",
    "token_refiner.refiner_blocks.0.attn.to_q.weight",
    "token_refiner.refiner_blocks.1.attn.to_q.weight",
    "transformer_blocks.0.attn.to_q.weight",
    "transformer_blocks.0.attn.to_k.weight",
    "transformer_blocks.0.attn.to_v.weight",
    "transformer_blocks.0.attn.to_out.0.weight",
    "transformer_blocks.0.attn.norm_q.weight",
    "transformer_blocks.0.attn.norm_k.weight",
    "transformer_blocks.0.ff.net.0.proj.weight",
    "transformer_blocks.0.ff.net.2.weight",
    "transformer_blocks.0.adaln_proj.linear.weight",
    "transformer_blocks.0.adaln_proj.linear.bias",
    "transformer_blocks.49.attn.to_q.weight",
    "transformer_blocks.49.attn.to_v.weight",
    "transformer_blocks.49.ff.net.0.proj.weight",
];

#[derive(Clone, Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SingularityStatus {
    pub models_dir: String,
    pub h3_root: String,
    pub download_dir: String,
    pub base_ready: bool,
    pub base_missing: Vec<String>,
    pub source_path: String,
    pub source_exists: bool,
    pub source_bytes: u64,
    pub converted_path: String,
    pub converted_exists: bool,
    pub converted_valid: bool,
    pub converted_bytes: u64,
    pub converted_error: String,
    pub cache_ready: bool,
    pub cache_dir: String,
    pub config_available: bool,
    pub cache_script_available: bool,
    pub lightx2v_dir: String,
    /// not_downloaded | downloaded | converted | cache_ready_base_missing | ready
    /// | converted_invalid | invalid_need_source
    pub state: String,
    pub can_convert: bool,
    pub can_cache_only: bool,
    pub can_go: bool,
    pub message: String,
    pub warning: String,
}

#[derive(Debug, Clone)]
pub struct PrepPlan {
    pub h3_root: PathBuf,
    pub source_path: PathBuf,
    pub converted_path: PathBuf,
    pub config_path: PathBuf,
    pub lightx2v_dir: PathBuf,
    pub skip_convert: bool,
    pub force_convert: bool,
}

pub fn h3_root(models_dir: &str) -> PathBuf {
    PathBuf::from(models_dir.trim()).join(H3_DIR_NAME)
}

pub fn download_dir(models_dir: &str) -> PathBuf {
    h3_root(models_dir).join("editing")
}

pub fn source_candidates(models_dir: &str) -> Vec<PathBuf> {
    let base = PathBuf::from(models_dir.trim());
    let h3 = base.join(H3_DIR_NAME);
    vec![
        h3.join("editing").join(SOURCE_NAME),
        base.join(LEGACY_DIR_NAME).join("editing").join(SOURCE_NAME),
        base.join(LEGACY_DIR_NAME).join(SOURCE_NAME),
    ]
}

fn find_source(models_dir: &str) -> Option<PathBuf> {
    source_candidates(models_dir)
        .into_iter()
        .find(|p| p.is_file())
}

fn file_len(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn file_mtime_ns(path: &Path) -> Option<i64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(dur.as_nanos() as i64)
}

fn norm_key_path(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy().to_string();
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    raw.replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn dir_has_safetensors(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return false };
    for entry in rd.flatten() {
        let p = entry.path();
        let is_st = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("safetensors"))
            .unwrap_or(false);
        if is_st && file_len(&p) > 0 {
            return true;
        }
    }
    false
}

fn dir_has_json(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else { return false };
    rd.flatten().any(|e| {
        e.path()
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("json"))
            .unwrap_or(false)
    })
}

fn base_missing_components(root: &Path) -> Vec<String> {
    let mut missing = Vec::new();
    if !(root.join("transformer_ref").join("config.json").is_file()
        && dir_has_safetensors(&root.join("transformer_ref")))
    {
        missing.push("transformer_ref（Ref2AV 原生 DiT）".to_string());
    }
    if !(root.join("text_encoder").join("config.json").is_file()
        && dir_has_safetensors(&root.join("text_encoder")))
    {
        missing.push("text_encoder（Qwen3-VL 文本编码器）".to_string());
    }
    if !root.join("tokenizer").join("tokenizer.json").is_file() {
        missing.push("tokenizer".to_string());
    }
    if !dir_has_json(&root.join("processor")) {
        missing.push("processor".to_string());
    }
    if !(root.join("vae").join("config.json").is_file() && dir_has_safetensors(&root.join("vae"))) {
        missing.push("vae（视频 VAE）".to_string());
    }
    if !(root.join("audio_vae").join("config.json").is_file()
        && dir_has_safetensors(&root.join("audio_vae")))
    {
        missing.push("audio_vae（音频 VAE）".to_string());
    }
    missing
}

/// 读取转换后的 safetensors 头并校验 LightX2V prepared weights 所需的 metadata / 键。
pub fn validate_converted(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("转换后的权重文件不存在".to_string());
    }
    let file_size = file_len(path);
    if file_size < 10 {
        return Err("转换后的权重文件过小（不是有效 safetensors）".to_string());
    }
    let mut file = File::open(path).map_err(|e| format!("打开转换后的权重失败：{}", e))?;
    let mut len_buf = [0u8; 8];
    file.read_exact(&mut len_buf)
        .map_err(|e| format!("读取 safetensors 头长度失败：{}", e))?;
    let header_len = u64::from_le_bytes(len_buf);
    if header_len == 0 || header_len > 128 * 1024 * 1024 || 8 + header_len > file_size {
        return Err(format!(
            "safetensors 头长度异常（{} 字节，文件 {} 字节）",
            header_len, file_size
        ));
    }
    file.seek(SeekFrom::Start(8)).map_err(|e| e.to_string())?;
    let mut raw = vec![0u8; header_len as usize];
    file.read_exact(&mut raw)
        .map_err(|e| format!("读取 safetensors 头失败：{}", e))?;
    let header: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| format!("safetensors 头不是有效 JSON：{}", e))?;
    let obj = header
        .as_object()
        .ok_or_else(|| "safetensors 头格式异常".to_string())?;
    let meta = obj.get("__metadata__").and_then(|v| v.as_object());
    let original = meta
        .and_then(|m| m.get("original"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let lora = meta
        .and_then(|m| m.get("lora"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if original != SOURCE_NAME {
        return Err(format!(
            "metadata.original 不匹配：期望 {}，实际 {}",
            SOURCE_NAME,
            if original.is_empty() { "（空）" } else { &original }
        ));
    }
    if lora != "[]" {
        return Err(format!(
            "metadata.lora 不匹配：期望 []，实际 {}",
            if lora.is_empty() { "（空）" } else { &lora }
        ));
    }
    for key in NATIVE_REQUIRED_KEYS {
        if !obj.contains_key(*key) {
            return Err(format!("缺少原生键：{}", key));
        }
    }
    let tensor_count = obj.len().saturating_sub(1);
    if tensor_count != CONVERTED_TENSOR_COUNT {
        return Err(format!(
            "张量数量不匹配：期望 {}，实际 {}",
            CONVERTED_TENSOR_COUNT, tensor_count
        ));
    }
    if obj.keys().any(|k| k.starts_with("model.diffusion_model.")) {
        return Err("仍包含 ComfyUI 前缀 model.diffusion_model.".to_string());
    }
    if obj
        .keys()
        .any(|k| k.ends_with(".qkv_proj.weight") || k.contains(".mlp.fc"))
    {
        return Err("仍包含未拆分的 ComfyUI 张量（qkv_proj / mlp.fc*）".to_string());
    }
    let data_start = 8u64 + header_len;
    let mut max_end = 0u64;
    for (key, value) in obj {
        if key == "__metadata__" {
            continue;
        }
        let offsets = value
            .get("data_offsets")
            .and_then(|v| v.as_array())
            .ok_or_else(|| format!("张量 {} 缺少 data_offsets", key))?;
        if offsets.len() != 2 {
            return Err(format!("张量 {} 的 data_offsets 格式异常", key));
        }
        let end = offsets[1].as_u64().unwrap_or(0);
        let begin = offsets[0].as_u64().unwrap_or(0);
        if end < begin {
            return Err(format!("张量 {} 的 data_offsets 非法", key));
        }
        max_end = max_end.max(end);
    }
    if data_start.saturating_add(max_end) > file_size {
        return Err(format!(
            "转换后的权重文件被截断（声明数据到 {} 字节，实际 {} 字节）",
            data_start.saturating_add(max_end),
            file_size
        ));
    }
    Ok(())
}

fn manifest_number(spec: &serde_json::Value, key: &str) -> Option<f64> {
    spec.get(key).and_then(|v| v.as_f64())
}

/// 在 `<h3_root>/adaln/minimax_h3` 下查找与转换权重身份匹配的 29 步 ref2av AdaLN 缓存。
pub fn find_ready_cache(h3_root: &Path, converted_path: &Path) -> Option<PathBuf> {
    let size = file_len(converted_path);
    let mtime_ns = file_mtime_ns(converted_path)?;
    let target = norm_key_path(converted_path);
    let root = h3_root.join("adaln").join("minimax_h3");
    let rd = fs::read_dir(&root).ok()?;
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("ref2av_29steps_shift_12.0_3.0_") {
            continue;
        }
        let manifest_path = dir.join("manifest.json");
        let Ok(text) = fs::read_to_string(&manifest_path) else { continue };
        let Ok(spec) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
        if manifest_number(&spec, "infer_steps").map(|v| v as i64) != Some(H3_STEPS) {
            continue;
        }
        if (manifest_number(&spec, "video_flow_shift").unwrap_or(-1.0) - H3_VIDEO_SHIFT).abs() > 1e-6 {
            continue;
        }
        if (manifest_number(&spec, "audio_flow_shift").unwrap_or(-1.0) - H3_AUDIO_SHIFT).abs() > 1e-6 {
            continue;
        }
        if manifest_number(&spec, "num_layers").map(|v| v as i64) != Some(H3_LAYERS) {
            continue;
        }
        if let Some(loras) = spec.get("lora_configs").and_then(|v| v.as_array()) {
            if !loras.is_empty() {
                continue;
            }
        }
        let checkpoints = spec.get("checkpoint").and_then(|v| v.as_array());
        let Some(checkpoints) = checkpoints else { continue };
        if checkpoints.len() != 1 {
            continue;
        }
        let ckpt = &checkpoints[0];
        let ckpt_path = ckpt.get("path").and_then(|v| v.as_str()).unwrap_or("");
        if norm_key_path(Path::new(ckpt_path)) != target {
            continue;
        }
        if ckpt.get("size").and_then(|v| v.as_u64()) != Some(size) {
            continue;
        }
        if ckpt.get("mtime_ns").and_then(|v| v.as_i64()) != Some(mtime_ns) {
            continue;
        }
        let cache_file = dir.join("adaln_cache.safetensors");
        if cache_file.is_file() && file_len(&cache_file) > 0 {
            return Some(dir);
        }
    }
    None
}

fn preset_text_is_valid(text: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    let expected_hybrid = format!("editing/{}", SOURCE_NAME);
    v.get("model_cls").and_then(|x| x.as_str()) == Some("minimax_h3")
        && v.get("model_variant").and_then(|x| x.as_str()) == Some("ref2av")
        && v.get("hybrid_checkpoint").and_then(|x| x.as_str()) == Some(expected_hybrid.as_str())
        && v.get("dit_original_ckpt").and_then(|x| x.as_str()) == Some(CONVERTED_REL)
        && v.get("use_adaln_cache").and_then(|x| x.as_bool()) == Some(true)
        && v.get("premerged_loras")
            .and_then(|x| x.as_array())
            .is_some_and(|a| a.is_empty())
}

fn engine_dir_accepts_preset(lx: &Path) -> bool {
    lx.is_dir() && (lx.join("lightx2v").is_dir() || lx.join("configs").is_dir())
}

/// 把在线下载到本地缓存的 Singularity V3 预设写入引擎目录（仅缺失或内容不一致时写入）。
/// 预设内容不再内置进程序，而是启动时从仓库在线获取（GitHub 优先、CNB 托底）。
/// 若本次尚未获取到缓存但引擎目录里已有合法预设，仍保持可用（离线兼容）。
/// 返回预设文件最终是否可用。
pub fn ensure_config(lx: &Path) -> bool {
    if !engine_dir_accepts_preset(lx) {
        return false;
    }
    let _ = crate::catalog::install_cached_presets_into_default(lx);
    let path = lx.join(CONFIG_REL);
    match fs::read_to_string(&path) {
        Ok(existing) => preset_text_is_valid(&existing),
        Err(_) => false,
    }
}

pub fn status(models_dir: &str, lightx2v_dir: &str) -> SingularityStatus {
    let models_dir_trim = models_dir.trim().to_string();
    let lx_dir_trim = lightx2v_dir.trim().to_string();
    let mut out = SingularityStatus {
        models_dir: models_dir_trim.clone(),
        h3_root: String::new(),
        download_dir: String::new(),
        base_ready: false,
        base_missing: Vec::new(),
        source_path: String::new(),
        source_exists: false,
        source_bytes: 0,
        converted_path: String::new(),
        converted_exists: false,
        converted_valid: false,
        converted_bytes: 0,
        converted_error: String::new(),
        cache_ready: false,
        cache_dir: String::new(),
        config_available: false,
        cache_script_available: false,
        lightx2v_dir: lx_dir_trim.clone(),
        state: "not_downloaded".to_string(),
        can_convert: false,
        can_cache_only: false,
        can_go: false,
        message: String::new(),
        warning: String::new(),
    };
    if models_dir_trim.is_empty() {
        out.state = "no_models_dir".to_string();
        out.message = "尚未设置模型根目录，请先到「环境与设置」填写模型根目录。".to_string();
        return out;
    }

    let h3 = h3_root(&models_dir_trim);
    let down = h3.join("editing");
    out.h3_root = h3.to_string_lossy().to_string();
    out.download_dir = down.to_string_lossy().to_string();

    let missing = base_missing_components(&h3);
    out.base_ready = missing.is_empty();
    out.base_missing = missing;

    let source = find_source(&models_dir_trim);
    match &source {
        Some(p) => {
            out.source_exists = true;
            out.source_bytes = file_len(p);
            out.source_path = p.to_string_lossy().to_string();
        }
        None => {
            out.source_path = down.join(SOURCE_NAME).to_string_lossy().to_string();
        }
    }

    let converted = h3.join(CONVERTED_REL);
    out.converted_path = converted.to_string_lossy().to_string();
    out.converted_exists = converted.is_file();
    if out.converted_exists {
        out.converted_bytes = file_len(&converted);
        match validate_converted(&converted) {
            Ok(_) => out.converted_valid = true,
            Err(err) => out.converted_error = err,
        }
    }

    if out.converted_valid {
        if let Some(cache_dir) = find_ready_cache(&h3, &converted) {
            out.cache_ready = true;
            out.cache_dir = cache_dir.to_string_lossy().to_string();
        }
    }

    if !lx_dir_trim.is_empty() {
        let lx = PathBuf::from(&lx_dir_trim);
        out.config_available = ensure_config(&lx);
        out.cache_script_available = lx.join(CACHE_SCRIPT_REL).is_file();
    }

    out.can_convert = out.source_exists;
    out.can_cache_only = out.converted_valid && !out.cache_ready;
    out.can_go = out.converted_valid && out.cache_ready && out.base_ready;

    // 引擎/预设提示（不阻止转换，但会阻止一键流程进入缓存阶段）。
    let mut engine_warn = String::new();
    if out.lightx2v_dir.is_empty() {
        engine_warn = "未配置 LightX2V 目录：转换后无法自动生成 AdaLN 缓存。".to_string();
    } else if !out.config_available {
        if !crate::catalog::singularity_preset_cached_default() {
            engine_warn = "尚未从仓库在线获取 Singularity V3 预设（GitHub 优先、CNB 托底）：请检查网络后点击「刷新清单」或重新检测。".to_string();
        } else {
            engine_warn = format!(
                "当前 LightX2V 目录缺少 Singularity V3 预设且自动写入失败（{}）：请确认引擎目录完整且可写。",
                CONFIG_REL
            );
        }
    } else if !out.cache_script_available {
        engine_warn = format!(
            "当前 LightX2V 缺少 AdaLN 缓存工具（{}）：请更新 LightX2V 引擎。",
            CACHE_SCRIPT_REL
        );
    }
    if !out.base_ready && out.converted_valid && out.cache_ready {
        engine_warn.clear();
    }
    if !out.base_ready && !out.converted_valid {
        // 尚未转换时，缺失基础组件只作为提示保留在 warning 中。
    }

    if out.converted_exists && !out.converted_valid {
        out.state = if out.source_exists {
            "converted_invalid".to_string()
        } else {
            "invalid_need_source".to_string()
        };
    } else if out.converted_valid && out.cache_ready && out.base_ready {
        out.state = "ready".to_string();
    } else if out.converted_valid && out.cache_ready && !out.base_ready {
        out.state = "cache_ready_base_missing".to_string();
    } else if out.converted_valid {
        out.state = "converted".to_string();
    } else if out.source_exists {
        out.state = "downloaded".to_string();
    } else {
        out.state = "not_downloaded".to_string();
    }

    out.warning = if out.converted_valid && out.cache_ready && !out.base_ready {
        format!(
            "还缺少 MiniMax-H3 基础模型组件：{}。请先在模型库下载基础模型 MiniMax-H3（MiniMaxAI/MiniMax-H3）。",
            out.base_missing.join("、")
        )
    } else {
        engine_warn
    };

    out.message = match out.state.as_str() {
        "downloaded" => format!(
            "已下载 Singularity V3 BF16（{:.1} GB），尚未转换为 LightX2V 原生格式。点击「转换并生成缓存」将自动完成转换、AdaLN 缓存生成与生成页预设配置。",
            out.source_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
        ),
        "converted" => "已转换出原生格式权重（638 个张量，metadata 校验通过），还缺少配套 AdaLN 缓存。点击「生成 AdaLN 缓存」即可继续。".to_string(),
        "cache_ready_base_missing" => "原生权重与 AdaLN 缓存均已就绪，但当前 MiniMax-H3 目录还缺少基础模型组件；下载基础模型后即可直接生成。".to_string(),
        "ready" => "已就绪：原生权重 + AdaLN 缓存 + 基础模型齐备，可直接使用 ref2av 29 步预设生成。".to_string(),
        "converted_invalid" => format!(
            "已找到转换文件但校验未通过：{}。请点击「重新转换」。",
            if out.converted_error.is_empty() { "未知错误" } else { &out.converted_error }
        ),
        "invalid_need_source" => format!(
            "已找到转换文件但校验未通过：{}；同时未找到可重新转换的 BF16 源权重。请先重新下载源权重。",
            if out.converted_error.is_empty() { "未知错误" } else { &out.converted_error }
        ),
        "not_downloaded" => {
            "尚未下载 Singularity V3 BF16 权重。请在下方模型目录点击「MiniMax-H3 Singularity V3 (Ref2AV)」的「开始下载」，下载完成后这里会变为可转换。".to_string()
        }
        "no_models_dir" => out.message.clone(),
        _ => out.message.clone(),
    };
    out
}

pub fn ensure_script(data_dir: &Path) -> Result<PathBuf, String> {
    let dir = data_dir.join("tools");
    fs::create_dir_all(&dir).map_err(|e| format!("创建工具目录失败：{}", e))?;
    let path = dir.join("singularity_prep.py");
    let need_write = match fs::read_to_string(&path) {
        Ok(existing) => existing != PREP_SCRIPT,
        Err(_) => true,
    };
    if need_write {
        fs::write(&path, PREP_SCRIPT).map_err(|e| format!("写入准备脚本失败：{}", e))?;
    }
    Ok(path)
}

/// 旧版下载位置（MiniMax-H3-Singularity-V3\editing）到标准位置的无损硬链接；
/// 仅用于让预设里的 hybrid_checkpoint 路径也真实存在，失败不影响转换。
pub fn ensure_canonical_source(plan: &PrepPlan) -> Option<String> {
    let canonical = plan.h3_root.join("editing").join(SOURCE_NAME);
    if canonical.is_file() || !plan.source_path.is_file() {
        return None;
    }
    if norm_key_path(&canonical) == norm_key_path(&plan.source_path) {
        return None;
    }
    if let Some(parent) = canonical.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::hard_link(&plan.source_path, &canonical) {
        Ok(()) => Some(format!(
            "已把旧位置源权重硬链接到标准位置：{}",
            canonical.to_string_lossy()
        )),
        Err(_) => None,
    }
}

pub fn plan_prep(models_dir: &str, lightx2v_dir: &str, force: bool) -> Result<PrepPlan, String> {
    let models_dir_trim = models_dir.trim();
    if models_dir_trim.is_empty() {
        return Err("请先在「环境与设置」填写模型根目录".to_string());
    }
    let lx_trim = lightx2v_dir.trim();
    if lx_trim.is_empty() {
        return Err("未配置 LightX2V 目录：请先在「引擎与运行环境」安装或配置引擎".to_string());
    }
    let lx_path = PathBuf::from(lx_trim);
    if !lx_path.is_dir() {
        return Err(format!("LightX2V 目录不存在：{}。请在「引擎与运行环境」安装/更新引擎。", lx_trim));
    }
    let config_path = lx_path.join(CONFIG_REL);
    if !ensure_config(&lx_path) {
        if !crate::catalog::singularity_preset_cached_default() {
            return Err(format!(
                "尚未从仓库在线获取 Singularity V3 预设（GitHub 优先、CNB 托底），无法写入：{}。请检查网络后点击「刷新清单」或重新检测。",
                config_path.to_string_lossy()
            ));
        }
        return Err(format!(
            "当前 LightX2V 引擎缺少 Singularity V3 预设且无法自动写入：{}。请确认引擎目录完整且可写。",
            config_path.to_string_lossy()
        ));
    }
    let cache_script_path = lx_path.join(CACHE_SCRIPT_REL);
    if !cache_script_path.is_file() {
        return Err(format!(
            "当前 LightX2V 引擎缺少 AdaLN 缓存工具：{}。请更新 LightX2V 引擎。",
            cache_script_path.to_string_lossy()
        ));
    }

    let st = status(models_dir_trim, lx_trim);
    if st.converted_valid && st.cache_ready && !force {
        return Err("Singularity V3 已就绪（原生权重与 AdaLN 缓存均已生成），无需重复转换。如需重做请使用「重新转换」。".to_string());
    }
    let skip_convert = st.converted_valid && !force;
    let h3 = h3_root(models_dir_trim);
    let converted_path = h3.join(CONVERTED_REL);
    let source_path = if skip_convert {
        if !st.source_exists {
            // 缓存重建/跳过转换阶段其实不需要源文件，但脚本参数仍要求路径存在；用标准路径占位即可。
            h3.join("editing").join(SOURCE_NAME)
        } else {
            PathBuf::from(&st.source_path)
        }
    } else {
        if !st.source_exists {
            let canonical = download_dir(models_dir_trim).join(SOURCE_NAME);
            let mut msg = format!(
                "未找到 Singularity V3 BF16 源权重：{}。请先在模型库点击「MiniMax-H3 Singularity V3 (Ref2AV)」的「开始下载」（仅下载 BF16，约 66.3 GB）。",
                canonical.to_string_lossy()
            );
            if !st.converted_error.is_empty() {
                msg.push_str(&format!(" 另外，现有转换文件无效：{}。", st.converted_error));
            }
            return Err(msg);
        }
        PathBuf::from(&st.source_path)
    };
    if !skip_convert {
        let src = PathBuf::from(&st.source_path);
        if !src.is_file() {
            return Err(format!("源权重文件不可读：{}", src.to_string_lossy()));
        }
    }
    Ok(PrepPlan {
        h3_root: h3,
        source_path,
        converted_path,
        config_path,
        lightx2v_dir: lx_path,
        skip_convert,
        force_convert: force && !skip_convert,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lxstudio-prep-{}-{}", tag, uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_header(path: &Path, header: &serde_json::Value, payload_len: usize) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let raw = serde_json::to_vec(header).unwrap();
        let mut f = File::create(path).unwrap();
        f.write_all(&(raw.len() as u64).to_le_bytes()).unwrap();
        f.write_all(&raw).unwrap();
        f.write_all(&vec![0u8; payload_len]).unwrap();
    }

    fn fake_converted_header(original: &str, lora: &str) -> serde_json::Value {
        let mut map = serde_json::Map::new();
        let mut meta = serde_json::Map::new();
        meta.insert("original".into(), serde_json::Value::String(original.into()));
        meta.insert("lora".into(), serde_json::Value::String(lora.into()));
        map.insert("__metadata__".into(), serde_json::Value::Object(meta));
        let mut names: Vec<String> = NATIVE_REQUIRED_KEYS.iter().map(|k| (*k).to_string()).collect();
        let mut extra = 0;
        while names.len() < CONVERTED_TENSOR_COUNT {
            names.push(format!("transformer_blocks.1.dummy_{}", extra));
            extra += 1;
        }
        for name in names {
            let mut t = serde_json::Map::new();
            t.insert("dtype".into(), serde_json::Value::String("BF16".into()));
            t.insert("shape".into(), serde_json::json!([4, 4]));
            t.insert("data_offsets".into(), serde_json::json!([0, 2]));
            map.insert(name, serde_json::Value::Object(t));
        }
        serde_json::Value::Object(map)
    }

    fn write_fake_converted(path: &Path, original: &str, lora: &str) {
        let header = fake_converted_header(original, lora);
        write_header(path, &header, 2);
    }

    fn write_cache_manifest(h3: &Path, converted: &Path, dir_name: &str, mtime_override: Option<i64>) -> PathBuf {
        let cache_dir = h3.join("adaln").join("minimax_h3").join(dir_name);
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(cache_dir.join("adaln_cache.safetensors"), b"cache").unwrap();
        let mtime = mtime_override.unwrap_or_else(|| file_mtime_ns(converted).unwrap());
        let spec = serde_json::json!({
            "infer_steps": 29,
            "video_flow_shift": 12.0,
            "audio_flow_shift": 3.0,
            "num_layers": 50,
            "hidden_size": 5376,
            "freq_dim": 256,
            "entries": [],
            "checkpoint": [{
                "path": converted.to_string_lossy().replace('/', "\\"),
                "size": file_len(converted),
                "mtime_ns": mtime
            }],
            "lora_configs": []
        });
        fs::write(cache_dir.join("manifest.json"), serde_json::to_string_pretty(&spec).unwrap()).unwrap();
        cache_dir
    }

    fn write_base_components(h3: &Path) {
        for dir in ["transformer_ref", "text_encoder", "vae", "audio_vae"] {
            let d = h3.join(dir);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("config.json"), b"{}").unwrap();
            fs::write(d.join("model.safetensors"), b"x").unwrap();
        }
        fs::create_dir_all(h3.join("tokenizer")).unwrap();
        fs::write(h3.join("tokenizer").join("tokenizer.json"), b"{}").unwrap();
        fs::create_dir_all(h3.join("processor")).unwrap();
        fs::write(h3.join("processor").join("preprocessor_config.json"), b"{}").unwrap();
    }

    fn fake_lx(tag: &str) -> PathBuf {
        let lx = temp_root(&format!("{}-lx", tag));
        fs::create_dir_all(lx.join("configs").join("minimax_h3")).unwrap();
        fs::write(lx.join(CONFIG_REL), b"{}").unwrap();
        fs::create_dir_all(lx.join("tools").join("cache_minimax_h3_adaln")).unwrap();
        fs::write(lx.join(CACHE_SCRIPT_REL), b"# fake").unwrap();
        lx
    }

    #[test]
    fn status_progresses_from_download_to_ready() {
        crate::catalog::use_repo_cache_for_tests();
        let models = temp_root("models");
        let lx = fake_lx("ready");
        let h3 = h3_root(&models.to_string_lossy());

        let s0 = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(s0.state, "not_downloaded");
        assert!(!s0.can_convert);

        let src = download_dir(&models.to_string_lossy()).join(SOURCE_NAME);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, b"fake-source").unwrap();

        let s1 = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(s1.state, "downloaded");
        assert!(s1.can_convert);
        assert_eq!(s1.source_bytes, 11);

        let converted = h3.join(CONVERTED_REL);
        write_fake_converted(&converted, SOURCE_NAME, "[]");
        let s2 = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(s2.state, "converted");
        assert!(s2.converted_valid, "{}", s2.converted_error);
        assert!(s2.can_cache_only);
        assert!(!s2.cache_ready);

        write_cache_manifest(&h3, &converted, "ref2av_29steps_shift_12.0_3.0_0123456789abcdef", None);
        let s3 = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(s3.state, "cache_ready_base_missing");
        assert!(s3.cache_ready);
        assert!(!s3.base_ready);
        assert!(s3.warning.contains("transformer_ref"));

        write_base_components(&h3);
        let s4 = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(s4.state, "ready");
        assert!(s4.base_ready);
        assert!(s4.can_go);
        assert!(s4.message.contains("已就绪"));
        let _ = fs::remove_dir_all(&models);
        let _ = fs::remove_dir_all(&lx);
    }

    #[test]
    fn converted_validation_rejects_bad_metadata_or_truncation() {
        let dir = temp_root("validate");
        let p = dir.join("bad.safetensors");
        write_fake_converted(&p, SOURCE_NAME, "[('lora.safetensors', 1.0)]");
        assert!(validate_converted(&p).unwrap_err().contains("metadata.lora"));

        write_fake_converted(&p, SOURCE_NAME, "[]");
        assert!(validate_converted(&p).is_ok());

        let mut bytes = fs::read(&p).unwrap();
        bytes.truncate(bytes.len() - 1);
        fs::write(&p, &bytes).unwrap();
        assert!(validate_converted(&p).is_err());

        let mut header = fake_converted_header(SOURCE_NAME, "[]");
        header.as_object_mut().unwrap().remove("proj_in.weight");
        write_header(&p, &header, 2);
        assert!(validate_converted(&p).unwrap_err().contains("缺少原生键"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_manifest_requires_same_checkpoint_identity() {
        let models = temp_root("cache-models");
        let h3 = models.join(H3_DIR_NAME);
        let converted = h3.join(CONVERTED_REL);
        write_fake_converted(&converted, SOURCE_NAME, "[]");
        write_cache_manifest(&h3, &converted, "ref2av_29steps_shift_12.0_3.0_aaaaaaaaaaaaaaaa", Some(12345));
        assert!(find_ready_cache(&h3, &converted).is_none());
        write_cache_manifest(&h3, &converted, "ref2av_29steps_shift_12.0_3.0_bbbbbbbbbbbbbbbb", None);
        let hit = find_ready_cache(&h3, &converted).expect("cache should match");
        assert!(hit.ends_with("ref2av_29steps_shift_12.0_3.0_bbbbbbbbbbbbbbbb"));
        let _ = fs::remove_dir_all(&models);
    }

    #[test]
    fn legacy_source_is_detected_and_linked_canonically() {
        crate::catalog::use_repo_cache_for_tests();
        let models = temp_root("legacy");
        let lx = fake_lx("legacy");
        let legacy = models.join(LEGACY_DIR_NAME).join("editing").join(SOURCE_NAME);
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, b"legacy-source").unwrap();
        let st = status(&models.to_string_lossy(), &lx.to_string_lossy());
        assert_eq!(st.state, "downloaded");
        assert_eq!(PathBuf::from(&st.source_path), legacy);
        let plan = plan_prep(&models.to_string_lossy(), &lx.to_string_lossy(), false).unwrap();
        assert!(ensure_canonical_source(&plan).is_some());
        let canonical = h3_root(&models.to_string_lossy()).join("editing").join(SOURCE_NAME);
        assert!(canonical.is_file());
        assert_eq!(file_len(&canonical), 13);
        let _ = fs::remove_dir_all(&models);
        let _ = fs::remove_dir_all(&lx);
    }

    #[test]
    fn plan_prep_requires_source_and_supports_cache_only_and_force() {
        crate::catalog::use_repo_cache_for_tests();
        let models = temp_root("plan");
        let lx = fake_lx("plan");
        let ms = models.to_string_lossy().to_string();
        let ls = lx.to_string_lossy().to_string();
        assert!(plan_prep(&ms, &ls, false).unwrap_err().contains("未找到 Singularity V3 BF16 源权重"));

        let src = download_dir(&ms).join(SOURCE_NAME);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, b"source").unwrap();
        let p1 = plan_prep(&ms, &ls, false).unwrap();
        assert!(!p1.skip_convert);
        assert_eq!(p1.source_path, src);

        let converted = p1.converted_path.clone();
        write_fake_converted(&converted, SOURCE_NAME, "[]");
        let p2 = plan_prep(&ms, &ls, false).unwrap();
        assert!(p2.skip_convert, "valid converted file should run cache stage only");
        let p3 = plan_prep(&ms, &ls, true).unwrap();
        assert!(!p3.skip_convert && p3.force_convert);

        // ready state refuses normal prep but still allows force.
        let h3 = h3_root(&ms);
        write_base_components(&h3);
        write_cache_manifest(&h3, &converted, "ref2av_29steps_shift_12.0_3.0_cccccccccccccccc", None);
        let err = plan_prep(&ms, &ls, false).unwrap_err();
        assert!(err.contains("已就绪"));
        assert!(plan_prep(&ms, &ls, true).is_ok());
        let _ = fs::remove_dir_all(&models);
        let _ = fs::remove_dir_all(&lx);
    }

    #[test]
    fn missing_engine_prerequisites_are_reported() {
        crate::catalog::use_repo_cache_for_tests();
        let models = temp_root("engine");
        let src = download_dir(&models.to_string_lossy()).join(SOURCE_NAME);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, b"source").unwrap();
        let empty_lx = temp_root("empty-lx");
        let ms = models.to_string_lossy().to_string();
        let err = plan_prep(&ms, &empty_lx.to_string_lossy(), false).unwrap_err();
        assert!(err.contains("缺少 Singularity V3 预设"), "{}", err);
        let _ = fs::remove_dir_all(&models);
        let _ = fs::remove_dir_all(&empty_lx);
    }

    #[test]
    fn cached_repo_preset_is_valid_and_installed_into_engine() {
        crate::catalog::use_repo_cache_for_tests();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let preset_text = fs::read_to_string(
            repo.join("presets").join("minimax_h3_singularity_v3.json"),
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&preset_text).unwrap();
        assert_eq!(v["model_cls"], "minimax_h3");
        assert_eq!(v["model_variant"], "ref2av");
        assert_eq!(v["hybrid_checkpoint"], format!("editing/{}", SOURCE_NAME));
        assert_eq!(v["dit_original_ckpt"], CONVERTED_REL);
        assert_eq!(v["premerged_loras"], serde_json::json!([]));
        assert_eq!(v["infer_steps"], H3_STEPS);
        assert_eq!(v["fps"], 24);
        assert_eq!(v["use_adaln_cache"], true);
        assert_eq!(v["adaln_cache_dir"], "adaln");
        assert_eq!(v["video_flow_shift"], H3_VIDEO_SHIFT);
        assert_eq!(v["audio_flow_shift"], H3_AUDIO_SHIFT);

        let lx = temp_root("preset-engine");
        fs::create_dir_all(lx.join("lightx2v")).unwrap();
        fs::create_dir_all(lx.join("tools").join("cache_minimax_h3_adaln")).unwrap();
        fs::write(lx.join(CACHE_SCRIPT_REL), b"# fake").unwrap();
        let path = lx.join(CONFIG_REL);
        assert!(!path.is_file());
        assert!(ensure_config(&lx));
        assert_eq!(fs::read_to_string(&path).unwrap(), preset_text);
        // 内容不完整的旧预设会被已下载的仓库版本修复。
        fs::write(&path, "{}").unwrap();
        assert!(ensure_config(&lx));
        assert_eq!(fs::read_to_string(&path).unwrap(), preset_text);
        // 合法预设即使没有任何缓存也应保持可用（离线兼容）。
        let lx2 = temp_root("preset-engine-offline");
        fs::create_dir_all(lx2.join("configs")).unwrap();
        fs::create_dir_all(path.parent().and_then(|p| p.parent()).unwrap()).ok();
        let offline_path = lx2.join(CONFIG_REL);
        fs::create_dir_all(offline_path.parent().unwrap()).unwrap();
        fs::write(&offline_path, &preset_text).unwrap();
        assert!(preset_text_is_valid(
            &fs::read_to_string(&offline_path).unwrap()
        ));
        let _ = fs::remove_dir_all(&lx);
        let _ = fs::remove_dir_all(&lx2);
    }

    #[test]
    fn status_and_plan_auto_repair_missing_preset_in_engine_layout() {
        crate::catalog::use_repo_cache_for_tests();
        let models = temp_root("auto-preset-models");
        let lx = temp_root("auto-preset-lx");
        fs::create_dir_all(lx.join("lightx2v")).unwrap();
        fs::create_dir_all(lx.join("tools").join("cache_minimax_h3_adaln")).unwrap();
        fs::write(lx.join(CACHE_SCRIPT_REL), b"# fake").unwrap();
        let ms = models.to_string_lossy().to_string();
        let ls = lx.to_string_lossy().to_string();
        assert!(!lx.join(CONFIG_REL).is_file());
        let st = status(&ms, &ls);
        assert!(st.config_available, "warning: {}", st.warning);
        assert!(st.warning.is_empty(), "warning: {}", st.warning);
        let expected = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("presets")
                .join("minimax_h3_singularity_v3.json"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(lx.join(CONFIG_REL)).unwrap(), expected);

        // plan_prep 也会在写盘前自动补齐（模拟预设被删除后直接点击转换）。
        fs::remove_file(lx.join(CONFIG_REL)).unwrap();
        let src = download_dir(&ms).join(SOURCE_NAME);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, b"source").unwrap();
        let plan = plan_prep(&ms, &ls, false).unwrap();
        assert!(plan.config_path.is_file());
        assert_eq!(fs::read_to_string(&plan.config_path).unwrap(), expected);
        let _ = fs::remove_dir_all(&models);
        let _ = fs::remove_dir_all(&lx);
    }

    #[test]
    fn embedded_script_is_non_empty_and_has_conversion_map() {
        assert!(PREP_SCRIPT.contains("PREP_PROGRESS"));
        assert!(PREP_SCRIPT.contains("mlp.fc1.weight"));
        assert!(PREP_SCRIPT.contains("attn.qkv_proj.weight"));
        assert!(PREP_SCRIPT.contains("time_embedder.linear_1.weight"));
        assert!(PREP_SCRIPT.contains("build_persistent_adaln_cache") || PREP_SCRIPT.contains("cache_minimax_h3_adaln.py"));
    }
}