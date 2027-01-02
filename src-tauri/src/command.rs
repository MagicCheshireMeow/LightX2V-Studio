use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::backend;
use crate::config::LoraConfig;
use crate::engine;
use crate::util::{self, quote_win_arg, split_args};

/// 一次生成任务的完整参数快照（入队后不可变；包含环境快照）。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct GenerationRequest {
    pub model_cls: String,
    pub task: String,
    pub model_path: String,
    pub config_json: String,
    pub prompt: String,
    pub negative_prompt: String,
    pub image_path: String,
    pub last_frame_path: String,
    pub audio_path: String,
    /// 2.4.0：单个输入视频（超分 sr / LTX-2 v2av）。
    pub video_path: String,
    /// MiniMax-H3 ref2av 的参考素材（可多选）。
    pub ref_image_paths: Vec<String>,
    pub ref_video_paths: Vec<String>,
    pub ref_audio_paths: Vec<String>,
    pub width: i64,
    pub height: i64,
    pub num_frames: i64,
    pub seed: i64,
    pub infer_steps: i64,
    pub aspect_ratio: String,
    /// 2.4.0 上游新增请求参数（字符串原样透传，空串表示不传）。
    pub seconds: String,
    pub fps: String,
    pub resolution: String,
    pub progressive_resolution: bool,
    pub reference_groups: String,
    pub image_quality: String,
    pub sr_ratio: String,
    pub output_dir: String,
    pub output_name: String,
    pub use_prompt_enhancer: bool,
    pub model_variant: String,
    pub extra_args: String,
    /// LoRA 列表与模式（写入配置覆盖副本的 lora_configs / lora_mode）。
    pub loras: Vec<LoraConfig>,
    pub lora_mode: String,
    /// 环境快照
    pub lightx2v_dir: String,
    pub python_exe: String,
    pub cuda_devices: String,
    /// 实际生效的计算后端：cuda | xpu | rocm | other | cpu；空/auto 时兼容旧任务按 cuda 处理。
    pub device_backend: String,
    pub extra_env: String,
    pub cli_mode: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct EnvVar {
    pub key: String,
    pub value: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BuildResult {
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
    pub program: String,
    pub args: Vec<String>,
    pub display: String,
    pub cwd: String,
    pub env_vars: Vec<EnvVar>,
    pub output_path: String,
    pub effective_config: String,
    pub cli_mode: String,
    pub output_name: String,
}

#[derive(Clone, Debug)]
struct ResolvedLora {
    path: PathBuf,
    strength: f64,
    alpha: Option<i64>,
}

fn set_env(list: &mut Vec<EnvVar>, key: &str, value: String) {
    if let Some(item) = list.iter_mut().find(|v| v.key.eq_ignore_ascii_case(key)) {
        item.value = value;
    } else {
        list.push(EnvVar {
            key: key.to_string(),
            value,
        });
    }
}

fn valid_output_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("输出文件名不能为空".to_string());
    }
    if name.len() > 180 {
        return Err("输出文件名过长（最多 180 个字符）".to_string());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("输出文件名不能以空格或点结尾".to_string());
    }
    for ch in name.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            return Err(format!("输出文件名包含非法字符：{}", ch));
        }
    }
    let stem = name.split('.').next().unwrap_or(name).trim().to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9"];
    if reserved.contains(&stem.as_str()) {
        return Err(format!("输出文件名是 Windows 保留名：{}", stem));
    }
    Ok(())
}

fn resolve_input(lx_dir: &str, raw: &str) -> PathBuf {
    let p = Path::new(raw.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else if !lx_dir.is_empty() {
        Path::new(lx_dir).join(p)
    } else {
        p.to_path_buf()
    }
}

fn short_hash(text: &str) -> String {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// 根据 CLI 风格与界面参数计算实际使用的 config_json 路径。
///
/// * 经典 CLI（旧版 infer.py）不接受 `--size/--num_frames`：若配置文件包含
///   `target_width / target_height / target_video_length / num_frames` 字段，则将界面参数写入
///   数据目录下的覆盖副本（不改动原始 config_json）。
/// * 任何模式下 `infer_steps > 0` 都会按同样方式覆盖 `infer_steps`（若配置中存在该字段）；
///   新版 CLI 模型（如 magi2 / magi2-preview）的步数默认值在 `request_defaults.infer_steps`，
///   顶层写同名键会被上游 `merge_config` 判为非法，因此改为覆盖 `request_defaults.infer_steps`。
/// * 任何模式下只要添加了 LoRA（或指定了 lora_mode），就写入覆盖副本的
///   `lora_configs[]` / `lora_mode`（新版 CLI 不接受 `--lora_path`，统一走配置）。
/// * MiniMax-H3 的尺寸 / 帧数在新版 CLI 中由 `--size / --num_frames` 传递，不做经典覆盖。
#[allow(clippy::too_many_arguments)]
fn prepare_effective_config(
    req: &GenerationRequest,
    cfg_path: &Path,
    cli_mode: &str,
    task: &str,
    h3: bool,
    loras: &[ResolvedLora],
    lora_mode: &str,
    data_dir: &Path,
    notes: &mut Vec<String>,
    warnings: &mut Vec<String>,
    errors: &mut Vec<String>,
) -> PathBuf {
    let text = match fs::read_to_string(cfg_path) {
        Ok(t) => t,
        Err(err) => {
            errors.push(format!("无法读取配置文件 {}：{}", cfg_path.display(), err));
            return cfg_path.to_path_buf();
        }
    };
    let mut value: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(err) => {
            errors.push(format!("config_json 不是有效的 JSON（{}）：{}", cfg_path.display(), err));
            return cfg_path.to_path_buf();
        }
    };
    let Some(obj) = value.as_object_mut() else {
        errors.push(format!("config_json 顶层必须是 JSON 对象：{}", cfg_path.display()));
        return cfg_path.to_path_buf();
    };

    let is_video = util::is_video_task(task);
    let mut changes: Vec<String> = Vec::new();
    let mut touched_size_keys = 0usize;

    if cli_mode == "classic" && !h3 && !util::is_sr_task(task) && !util::is_magi2_model(&req.model_cls) {
        if is_video {
            let pairs: [(&str, i64); 4] = [
                ("target_height", req.height),
                ("target_width", req.width),
                ("target_video_length", req.num_frames),
                ("num_frames", req.num_frames),
            ];
            for (key, val) in pairs {
                if obj.contains_key(key) {
                    obj.insert(key.to_string(), Value::from(val));
                    changes.push(format!("{}={}", key, val));
                    if key != "num_frames" {
                        touched_size_keys += 1;
                    }
                }
            }
            if touched_size_keys == 0 && !obj.contains_key("num_frames") {
                warnings.push(format!(
                    "当前配置不含 target_width / target_height / target_video_length 字段：尺寸与帧数将沿用配置文件内的设置（界面上的尺寸 / 帧数不会生效）"
                ));
            }
        } else {
            let ratio = req.aspect_ratio.trim();
            if !ratio.is_empty() {
                if obj.contains_key("aspect_ratio") {
                    obj.insert("aspect_ratio".to_string(), Value::from(ratio));
                    changes.push(format!("aspect_ratio={}", ratio));
                } else {
                    warnings.push("当前配置不含 aspect_ratio 字段：画幅比例将沿用配置文件内的设置".to_string());
                }
            }
        }
        if touched_size_keys == 0 && changes.is_empty() && req.infer_steps <= 0 {
            // 无需写入覆盖文件（warnings 已给出）
        }
    }

    if req.infer_steps > 0 {
        if obj.contains_key("infer_steps") {
            obj.insert("infer_steps".to_string(), Value::from(req.infer_steps));
            changes.push(format!("infer_steps={}", req.infer_steps));
        } else if let Some(defaults) = obj.get_mut("request_defaults").and_then(|v| v.as_object_mut()) {
            // 新版 CLI 模型（registry / request_spec）的请求默认值在 request_defaults；
            // 顶层写 infer_steps 会被上游 merge_config 判为 "Configure request fields under request_defaults"。
            if defaults.contains_key("infer_steps") {
                defaults.insert("infer_steps".to_string(), Value::from(req.infer_steps));
                changes.push(format!("request_defaults.infer_steps={}", req.infer_steps));
            } else {
                warnings.push("当前配置不含 infer_steps 字段：无法覆盖推理步数".to_string());
            }
        } else {
            warnings.push("当前配置不含 infer_steps 字段：无法覆盖推理步数".to_string());
        }
    }

    // LoRA：写入 lora_configs（doc 约定：多项 LoRA 用配置文件的 lora_configs 列表；新版 CLI 无 --lora_path）
    if !loras.is_empty() {
        let items: Vec<Value> = loras
            .iter()
            .map(|l| {
                let mut m = serde_json::Map::new();
                m.insert("path".to_string(), Value::from(l.path.to_string_lossy().to_string()));
                m.insert("strength".to_string(), Value::from(l.strength));
                if let Some(alpha) = l.alpha {
                    m.insert("alpha".to_string(), Value::from(alpha));
                }
                Value::Object(m)
            })
            .collect();
        obj.insert("lora_configs".to_string(), Value::Array(items));
        let mut change = format!("lora_configs={} 个", loras.len());
        if !lora_mode.is_empty() {
            obj.insert("lora_mode".to_string(), Value::from(lora_mode));
            change.push_str(&format!("，lora_mode={}", lora_mode));
        }
        changes.push(change);
    } else if !lora_mode.is_empty() {
        warnings.push("未添加 LoRA：lora_mode 不会生效，已忽略".to_string());
    }

    if changes.is_empty() {
        return cfg_path.to_path_buf();
    }

    let Ok(pretty) = serde_json::to_string_pretty(&value) else {
        errors.push("生成配置覆盖文件失败：序列化 JSON 出错".to_string());
        return cfg_path.to_path_buf();
    };
    let dir = data_dir.join("configs");
    if let Err(err) = fs::create_dir_all(&dir) {
        errors.push(format!("无法创建配置覆盖目录 {}：{}", dir.display(), err));
        return cfg_path.to_path_buf();
    }
    let file = dir.join(format!("override-{}.json", short_hash(&pretty)));
    if let Err(err) = fs::write(&file, pretty.as_bytes()) {
        errors.push(format!("写入配置覆盖文件失败 {}：{}", file.display(), err));
        return cfg_path.to_path_buf();
    }
    notes.push(format!(
        "已生成配置覆盖：{}（{}；原始 config_json 不会被修改）",
        file.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default(),
        changes.join("，")
    ));
    file
}

/// 校验参数并构建 `python -m lightx2v.infer` 调用。
pub fn build(req: &GenerationRequest, data_dir: &Path) -> BuildResult {
    let mut r = BuildResult::default();
    let lx = req.lightx2v_dir.trim().to_string();
    let lx_path = Path::new(&lx);
    let lx_ok = !lx.is_empty() && lx_path.is_dir();
    if lx.is_empty() {
        r.errors.push("未设置 LightX2V 项目目录：请在「环境与设置」中配置，或在「引擎与运行环境」中一键安装".to_string());
    } else if !lx_ok {
        r.errors.push(format!("LightX2V 项目目录不存在：{}", lx));
    }

    let py = req.python_exe.trim().to_string();
    if py.is_empty() {
        r.errors.push("未找到 Python 解释器：请在「环境与设置」中指定 LightX2V 环境的 python.exe".to_string());
    } else {
        let p = Path::new(&py);
        let looks_like_path = p.is_absolute() || py.contains('\\') || py.contains('/');
        if looks_like_path && !p.is_file() {
            r.errors.push(format!("Python 解释器不存在：{}", py));
        }
    }

    let model_cls = req.model_cls.trim().to_string();
    let task = req.task.trim().to_string();
    if model_cls.is_empty() {
        r.errors.push("模型实现 model_cls 不能为空".to_string());
    }
    if task.is_empty() {
        r.errors.push("任务类型 task 不能为空".to_string());
    }

    let cli_mode = engine::resolve_cli_mode(&req.cli_mode, lx_path).to_string();
    r.cli_mode = cli_mode.clone();
    r.cwd = if lx_ok { lx.clone() } else { String::new() };

    let model_lc = model_cls.trim().to_ascii_lowercase();
    let h3_task = util::is_h3_task(&task);
    let h3_model = util::is_h3_video_model(&model_lc);
    let h3_edit_model = util::is_h3_edit_model(&model_lc);
    // H3 的界面语义（隐藏 negative_prompt / 32 对齐 / model-variant）必须按 model_cls 判定：
    // 2.4.0 起 i2av / t2av 也属于 MAGI-2 / LTX-2，不能仅凭任务名误判为 MiniMax-H3。
    let h3 = if !model_lc.is_empty() { h3_model } else { h3_task };
    let magi2_model = util::is_magi2_model(&model_lc);
    // 官方 magi2（--seconds 等预设）与 magi2-preview（--size 高 宽 + 预览/精修参数）的请求规格不同
    let magi2_preview = util::is_magi2_preview_model(&model_lc);
    let magi2_official = magi2_model && !magi2_preview;
    let h3_causal_model = model_lc == "minimax_h3_causal";
    let h3_image_model = model_lc == "minimax_h3_image";
    let sr_task = util::is_sr_task(&task);
    let image_task = util::is_image_task(&task);
    let video_task = util::is_video_task(&task);

    if h3_edit_model && !task.is_empty() && task != "ref2av" {
        r.errors.push(format!(
            "{} 仅支持 ref2av 任务（驱动视频 + 参考图），当前 task={}",
            model_cls, task
        ));
    } else if model_lc == "minimax_h3" && !h3_task && !task.is_empty() {
        r.warnings.push(format!(
            "minimax_h3 支持的任务为 t2av / i2av / l2av / fl2av / ref2av；当前 task={} 可能不被支持",
            task
        ));
    }
    if h3_causal_model && !task.is_empty() && !matches!(task.as_str(), "refa2v" | "refa2av") {
        r.errors.push(format!(
            "minimax_h3_causal（SenseNova-Realita）仅支持 refa2v / refa2av 任务，当前 task={}",
            task
        ));
    }
    if magi2_model && !task.is_empty() && !matches!(task.as_str(), "t2av" | "i2av") {
        r.errors.push(format!("{} 仅支持 t2av / i2av 任务，当前 task={}", model_cls, task));
    }
    if h3 && cli_mode == "classic" {
        r.warnings.push(
            "MiniMax-H3 需要新版 CLI（lightx2v/utils/cli.py）：当前为经典 CLI 模式，不会传递 --size / --num_frames，--model-variant 也可能不被识别。请把 CLI 风格设为「自动/新版」或更新 LightX2V。".to_string(),
        );
    }
    let needs_modern_cli = magi2_model
        || h3_causal_model
        || h3_image_model
        || model_lc == "moss_image"
        || model_lc == "ideogram"
        || model_lc == "hunyuan_image3"
        || model_lc == "qwen_image_21"
        || model_lc == "ltx2_5"
        || model_lc == "flux2"
        || model_lc == "z_image"
        || model_lc == "longcat_image"
        || sr_task;
    if needs_modern_cli && cli_mode == "classic" {
        r.warnings.push(format!(
            "{} 是 2.4.0 新版 CLI（registry/request_spec）模型：当前为经典 CLI 模式，--size / --seconds / --resolution 等参数不会被传递，请把 CLI 风格设为「自动/新版」或更新 LightX2V。",
            model_cls
        ));
    }

    // 模型目录
    let model_raw = req.model_path.trim();
    let model_abs = if model_raw.is_empty() {
        r.errors.push("未设置模型目录 model_path".to_string());
        PathBuf::new()
    } else {
        let p = engine::resolve_model_path(lx_path, "", model_raw);
        if !p.is_dir() {
            r.errors.push(format!("模型目录不存在：{}", p.display()));
        }
        p
    };

    // 配置文件
    let config_raw = req.config_json.trim();
    let mut effective_config: PathBuf = PathBuf::new();
    let mut config_ok = false;
    if config_raw.is_empty() {
        r.errors.push("未选择 config_json 配置文件".to_string());
    } else {
        let p = engine::resolve_config_path(lx_path, config_raw);
        if !p.is_file() {
            r.errors.push(format!("配置文件不存在：{}", p.display()));
        } else {
            config_ok = true;
            effective_config = p;
        }
    }
    // H3 视频编辑模式通常需要自备 configs/minimax_h3/<model_cls>.json（内部 model_cls 一致）
    if h3_edit_model && config_ok {
        let normalized_cfg = config_raw.replace('\\', "/").to_ascii_lowercase();
        if normalized_cfg.ends_with("configs/minimax_h3/minimax_h3.json") || normalized_cfg == "minimax_h3.json" {
            r.warnings.push(format!(
                "{} 是 H3 视频编辑模式：上游建议自备 configs/minimax_h3/{}.json（其中 model_cls 需与 --model_cls 一致）；当前使用基础 minimax_h3.json 可能被引擎拒绝",
                model_cls, model_lc
            ));
        }
    }

    // 输入素材
    let is_image = image_task;
    let is_video = video_task;
    let uses_image = util::task_uses_image(&task);
    let uses_last = util::task_uses_last_frame(&task);
    let uses_audio = util::task_uses_audio(&task);
    let is_ref2av = task == "ref2av";
    let is_multi_image_edit = task == "i2i" || task == "ti2i";

    // i2i / ti2i 的主图可留空，由参考图片列表满足；其余使用 image_path 的任务仍要求主图非空。
    let main_image_required = uses_image && !is_multi_image_edit && task != "sr";
    let has_ref_images = req.ref_image_paths.iter().any(|s| !s.trim().is_empty());

    let mut image_abs: Option<PathBuf> = None;
    let mut last_abs: Option<PathBuf> = None;
    let mut audio_abs: Option<PathBuf> = None;
    let mut video_abs: Option<PathBuf> = None;

    for (label, raw, required, target_abs) in [
        ("输入图片 image_path", req.image_path.trim(), main_image_required, &mut image_abs),
        ("尾帧图片 last_frame_path", req.last_frame_path.trim(), uses_last, &mut last_abs),
        ("音频 audio_path", req.audio_path.trim(), uses_audio, &mut audio_abs),
        ("输入视频 video_path", req.video_path.trim(), task == "v2av", &mut video_abs),
    ] {
        if raw.is_empty() {
            if required {
                r.errors.push(format!("{} 不能为空（当前任务需要该输入）", label));
            }
            continue;
        }
        let abs = resolve_input(&lx, raw);
        if !abs.is_file() {
            r.errors.push(format!("{} 文件不存在：{}", label, abs.display()));
        } else {
            *target_abs = Some(abs);
        }
    }
    if is_multi_image_edit && image_abs.is_none() && !has_ref_images {
        r.errors.push("i2i / ti2i 至少需要一张输入图片（image_path，或在参考图片列表提供）".to_string());
    }
    if sr_task && video_abs.is_none() && image_abs.is_none() {
        r.errors.push("sr（超分辨率）需要输入视频 video_path 或输入图片 image_path（至少一个）".to_string());
    }

    // 参考素材（多选）：MiniMax-H3 ref2av 的图 / 视频 / 音频；i2i / ti2i 的额外参考图片。
    let collect_refs = |raw: &[String], label: &str, errors: &mut Vec<String>| -> Vec<PathBuf> {
        let mut out = Vec::new();
        for item in raw {
            let raw = item.trim();
            if raw.is_empty() {
                continue;
            }
            let abs = resolve_input(&lx, raw);
            if !abs.is_file() {
                errors.push(format!("参考素材 {} 文件不存在：{}", label, abs.display()));
            } else {
                out.push(abs);
            }
        }
        out
    };
    let mut ref_img_abs: Vec<PathBuf> = Vec::new();
    let mut ref_vid_abs: Vec<PathBuf> = Vec::new();
    let mut ref_aud_abs: Vec<PathBuf> = Vec::new();
    if is_ref2av || is_multi_image_edit {
        ref_img_abs = collect_refs(&req.ref_image_paths, "参考图片", &mut r.errors);
    }
    if is_ref2av {
        ref_vid_abs = collect_refs(&req.ref_video_paths, "参考视频", &mut r.errors);
        ref_aud_abs = collect_refs(&req.ref_audio_paths, "参考音频", &mut r.errors);
        if h3_edit_model {
            if ref_img_abs.is_empty() {
                r.errors.push(format!("{}（H3 视频编辑）至少需要一张参考图片（ref_image_paths）", model_cls));
            }
            if ref_vid_abs.is_empty() {
                r.errors.push(format!("{}（H3 视频编辑）需要一段驱动视频 video_path（ref_video_paths）", model_cls));
            }
        } else {
            let total_in = req.ref_image_paths.iter().filter(|s| !s.trim().is_empty()).count()
                + req.ref_video_paths.iter().filter(|s| !s.trim().is_empty()).count()
                + req.ref_audio_paths.iter().filter(|s| !s.trim().is_empty()).count();
            if total_in == 0 {
                r.errors.push("ref2av（参考生音视频）至少需要一张参考图片、一段参考视频或一段参考音频".to_string());
            }
        }
    }

    // i2i / ti2i 参考图合并为主图在前 + 额外参考图在后；非多图模型只保留第一张并给出警告。
    let mut edit_images: Vec<PathBuf> = Vec::new();
    if is_multi_image_edit {
        if let Some(main) = &image_abs {
            edit_images.push(main.clone());
        }
        for p in &ref_img_abs {
            if !edit_images.contains(p) {
                edit_images.push(p.clone());
            }
        }
        if edit_images.len() > 1 && !util::image_model_multi_ref(&model_lc) {
            r.warnings.push(format!(
                "{} 的 i2i 规格仅接受单张 image_path：已忽略其余 {} 张参考图（仅使用第一张）",
                model_cls,
                edit_images.len() - 1
            ));
            edit_images.truncate(1);
        }
    }

    // 提示词
    let prompt = req.prompt.trim().to_string();
    let negative = req.negative_prompt.trim().to_string();
    if prompt.is_empty() && !sr_task {
        if matches!(task.as_str(), "t2v" | "t2i" | "i2i" | "ti2i") || matches!(task.as_str(), "t2av" | "i2av" | "l2av" | "fl2av" | "ref2av") && h3 {
            r.errors.push("提示词 prompt 不能为空".to_string());
        } else if uses_image || uses_audio {
            r.warnings.push("提示词为空：将按纯图片 / 音频条件生成，可能影响画面与提示词的贴合度".to_string());
        }
    }
    if sr_task && (!prompt.is_empty() || !negative.is_empty()) {
        r.warnings.push("超分辨率任务（sr）不接受 prompt / negative_prompt，已忽略".to_string());
    }

    // 尺寸 / 帧数 / 2.4.0 新模型请求参数校验
    if is_video {
        if magi2_official {
            // MAGI-2 的时长 / 分辨率 / 帧率 / 画幅为独立请求参数（不经 --size / --num_frames）
            let sec = req.seconds.trim();
            if !sec.is_empty() {
                match sec.parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0.0 && v <= 3600.0 => {}
                    Ok(_) => r.errors.push(format!("MAGI-2 时长 seconds={} 非法：需大于 0 且不超过 3600 秒", sec)),
                    Err(_) => r.errors.push(format!("MAGI-2 时长 seconds={} 不是有效数字", sec)),
                }
            }
            let fps = req.fps.trim();
            if !fps.is_empty() && !matches!(fps, "25" | "25.0" | "12.5") {
                r.errors.push(format!("MAGI-2 帧率 fps={} 非法：仅支持 25 或 12.5", fps));
            }
            let res = req.resolution.trim();
            if !res.is_empty() && !matches!(res, "540p" | "720p") {
                r.errors.push(format!("MAGI-2 分辨率 resolution={} 非法：仅支持 540p / 720p", res));
            }
            let ratio = req.aspect_ratio.trim();
            if !ratio.is_empty() && !matches!(ratio, "16:9" | "9:16" | "4:3" | "3:4" | "1:1" | "21:9") {
                r.errors.push(format!(
                    "MAGI-2 aspect_ratio={} 非法：仅支持 16:9 / 9:16 / 4:3 / 3:4 / 1:1 / 21:9",
                    ratio
                ));
            }
            let rg = req.reference_groups.trim();
            if !rg.is_empty() && (rg.starts_with('[') || rg.starts_with('{')) {
                if let Err(err) = serde_json::from_str::<Value>(rg) {
                    r.errors.push(format!("MAGI-2 reference_groups 不是有效 JSON：{}", err));
                }
            }
        } else {
            let dim_step: i64 = if h3 { 32 } else { 16 };
            if req.width < 16 || req.width > 4096 || req.width % dim_step != 0 {
                if h3 {
                    r.errors.push(format!("宽度 width={} 非法：MiniMax-H3 需为 32 的倍数且在 16~4096 之间", req.width));
                } else if magi2_preview {
                    r.errors.push(format!("宽度 width={} 非法：MAGI-2-preview 输出尺寸需为 16 的倍数且在 16~4096 之间", req.width));
                } else {
                    r.errors.push(format!("宽度 width={} 非法：需为 16 的倍数且在 16~4096 之间", req.width));
                }
            }
            if req.height < 16 || req.height > 4096 || req.height % dim_step != 0 {
                if h3 {
                    r.errors.push(format!("高度 height={} 非法：MiniMax-H3 需为 32 的倍数且在 16~4096 之间", req.height));
                } else if magi2_preview {
                    r.errors.push(format!("高度 height={} 非法：MAGI-2-preview 输出尺寸需为 16 的倍数且在 16~4096 之间", req.height));
                } else {
                    r.errors.push(format!("高度 height={} 非法：需为 16 的倍数且在 16~4096 之间", req.height));
                }
            }
            if magi2_preview {
                // MAGI-2-preview 片段时长固定（约 10 秒，帧数由模型决定），不接受 --num_frames：不校验帧数
            } else if h3 && !h3_edit_model {
                if req.num_frames < 22 || req.num_frames > 362 {
                    r.errors.push(format!("帧数 num_frames={} 非法：MiniMax-H3 需在 22~362 之间（17n+5，如 124 / 141）", req.num_frames));
                } else if (req.num_frames - 5) % 17 != 0 {
                    let aligned = ((req.num_frames - 5) / 17 + 1) * 17 + 5;
                    r.warnings.push(format!(
                        "帧数 {} 不是 17n+5 形式：MiniMax-H3 会向上对齐到 {} 帧",
                        req.num_frames, aligned
                    ));
                }
            } else if req.num_frames < 1 || req.num_frames > 2000 {
                r.errors.push(format!("帧数 num_frames={} 非法：需在 1~2000 之间", req.num_frames));
            } else if !h3 && (req.num_frames - 1) % 4 != 0 {
                r.warnings.push(format!(
                    "帧数 {} 不是 4n+1 形式：常见模型（Wan / HunyuanVideo 等）要求 4n+1，如 49 / 81 / 121",
                    req.num_frames
                ));
            }
        }
    } else if is_image {
        if util::image_model_size_only(&model_lc) {
            // 上游 IDEogram 文档：每边 256~8192；MOSS-Image / HunyuanImage3 仅要求 16 的正整数倍
            let min_side = if model_lc == "ideogram" { 256 } else { 16 };
            let max_side = 8192;
            if req.width < min_side || req.width > max_side || req.width % 16 != 0 {
                r.errors.push(format!(
                    "宽度 width={} 非法：{} 需为 16 的倍数且在 {}~{} 之间",
                    req.width, model_cls, min_side, max_side
                ));
            }
            if req.height < min_side || req.height > max_side || req.height % 16 != 0 {
                r.errors.push(format!(
                    "高度 height={} 非法：{} 需为 16 的倍数且在 {}~{} 之间",
                    req.height, model_cls, min_side, max_side
                ));
            }
            if model_lc == "ideogram" && req.width.saturating_mul(req.height) > 4096 * 4096 {
                r.errors.push(format!(
                    "Ideogram 输出总像素 {} 超过上限 4096×4096（16777216）",
                    req.width.saturating_mul(req.height)
                ));
            }
        } else {
            let ratio = req.aspect_ratio.trim();
            if !ratio.is_empty() {
                let valid_ratio = ratio
                    .split_once(':')
                    .map(|(a, b)| {
                        a.trim().parse::<f64>().map(|x| x > 0.0).unwrap_or(false)
                            && b.trim().parse::<f64>().map(|y| y > 0.0).unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !valid_ratio {
                    r.errors.push(format!("画幅比例 aspect_ratio={} 非法：应为 宽:高（如 16:9 / 9:16 / 1:1）", ratio));
                }
            }
        }
        if model_lc == "minimax_h3_image" {
            let q = req.image_quality.trim();
            if !q.is_empty() {
                match q.parse::<i64>() {
                    Ok(v) if (0..=100).contains(&v) => {}
                    _ => r.errors.push(format!("MiniMax-H3-Image 输出质量 quality={} 非法：需为 0–100 的整数", q)),
                }
            }
        }
        if model_lc == "qwen_image_21" {
            let res = req.resolution.trim();
            if !res.is_empty() && !matches!(res.parse::<i64>(), Ok(v) if v > 0) {
                r.errors.push(format!("Qwen-Image-2.1 resolution={} 非法：需为正整数（如 1024 / 2048）", res));
            }
        }
    }
    if sr_task {
        let sr = req.sr_ratio.trim();
        if !sr.is_empty() {
            match sr.parse::<f64>() {
                Ok(v) if v.is_finite() && v > 0.0 && v <= 16.0 => {}
                _ => r.errors.push(format!("超分倍率 sr_ratio={} 非法：需为大于 0 且不超过 16 的数字", sr)),
            }
        }
    }
    if !req.reference_groups.trim().is_empty() && !magi2_official {
        r.warnings.push("reference_groups 仅 MAGI-2（magi2）使用，当前模型可能忽略该参数".to_string());
    }
    if req.progressive_resolution && !magi2_official {
        r.warnings.push("progressive_resolution（变分辨率）仅 MAGI-2（magi2）使用，当前模型已忽略".to_string());
    }
    if !req.image_quality.trim().is_empty() && model_lc != "minimax_h3_image" {
        r.warnings.push("输出质量 quality 仅 MiniMax-H3-Image 使用，当前模型已忽略".to_string());
    }
    if req.seed < 0 {
        r.errors.push("种子 seed 不能为负数".to_string());
    }
    if req.infer_steps < 0 || req.infer_steps > 1000 {
        r.errors.push("推理步数 infer_steps 需在 0~1000 之间（0 表示使用配置文件）".to_string());
    }

    // 负向提示词支持情况（上游 pydantic 请求模型 extra=forbid，不支持时必须不传）
    let supports_negative = !(h3
        || magi2_official
        || h3_causal_model
        || model_lc == "ideogram"
        || model_lc == "hunyuan_image3"
        || model_lc == "flux2"
        || model_lc == "ltx2_5"
        || sr_task);
    if !negative.is_empty() && !supports_negative && !h3 && !sr_task {
        r.warnings.push(format!("{} / {} 不接受 --negative_prompt，已忽略该输入", model_cls, task));
    }

    // MiniMax-H3 model-variant 解析与校验
    let mut variant = req.model_variant.trim().to_string();
    if h3_model && h3_task {
        if variant.is_empty() {
            variant = if is_ref2av { "ref2av".to_string() } else { "fl2av".to_string() };
        }
        if is_ref2av && variant != "ref2av" {
            r.errors.push(format!(
                "MiniMax-H3 的 ref2av 任务需要 model-variant=ref2av（当前为 {}）",
                variant
            ));
        }
        if !is_ref2av && variant == "ref2av" {
            r.errors.push("model-variant=ref2av 仅用于 ref2av 任务；t2av / i2av / l2av / fl2av 请使用 fl2av".to_string());
        }
    }

    // LoRA 列表校验
    let lora_mode = req.lora_mode.trim().to_lowercase();
    if !matches!(lora_mode.as_str(), "" | "merge" | "separate" | "consumer") {
        r.errors.push("LoRA 模式仅支持 merge / separate / consumer（或留空跟随配置文件）".to_string());
    }
    if !lora_mode.is_empty() && req.loras.is_empty() {
        r.warnings.push("未添加 LoRA：lora_mode 不会生效".to_string());
    }
    let mut resolved_loras: Vec<ResolvedLora> = Vec::new();
    let mut lora_count = 0usize;
    for (idx, l) in req.loras.iter().enumerate() {
        let raw = l.path.trim();
        if raw.is_empty() {
            continue;
        }
        lora_count += 1;
        let label = format!("LoRA #{}", lora_count);
        let abs = resolve_input(&lx, raw);
        if !abs.is_file() {
            r.errors.push(format!("{} 文件不存在：{}", label, abs.display()));
        }
        let ext = abs
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(ext.as_str(), "safetensors" | "pt" | "bin" | "ckpt") {
            r.warnings.push(format!(
                "{} 不是常见的 LoRA 权重扩展名（.safetensors / .pt / .bin / .ckpt）：{}",
                label,
                abs.display()
            ));
        }
        if !l.strength.is_finite() || !(0.0..=2.0).contains(&l.strength) {
            r.errors.push(format!("{} 强度需在 0–2 之间（当前 {}）", label, l.strength));
        } else if l.strength == 0.0 {
            r.warnings.push(format!("{} 强度为 0，不会生效", label));
        }
        if let Some(alpha) = l.alpha {
            if !(1..=8192).contains(&alpha) {
                r.errors.push(format!("{} alpha 需为 1–8192 的正整数（或留空）", label));
            }
        }
        let _ = idx;
        resolved_loras.push(ResolvedLora {
            path: abs,
            strength: l.strength,
            alpha: l.alpha,
        });
    }

    // 输出路径
    let out_dir_raw = req.output_dir.trim().to_string();
    let mut output_path = PathBuf::new();
    let mut output_name = req.output_name.trim().to_string();
    if out_dir_raw.is_empty() {
        r.errors.push("未设置输出目录".to_string());
    } else {
        let out_dir = PathBuf::from(&out_dir_raw);
        match fs::create_dir_all(&out_dir) {
            Ok(()) => {}
            Err(err) => r.errors.push(format!("无法创建输出目录 {}：{}", out_dir.display(), err)),
        }
        if output_name.is_empty() {
            r.errors.push("输出文件名不能为空".to_string());
        } else {
            if valid_output_name(&output_name).is_ok() && !output_name.contains('.') {
                let is_sr_image = sr_task && video_abs.is_none() && image_abs.is_some();
                output_name.push_str(if is_image || is_sr_image { ".png" } else { ".mp4" });
            }
            if let Err(err) = valid_output_name(&output_name) {
                r.errors.push(err);
            } else {
                output_path = out_dir.join(&output_name);
            }
        }
    }
    r.output_name = output_name.clone();
    r.output_path = output_path.to_string_lossy().to_string();
    r.program = py.clone();

    // 覆盖配置（仅当配置可读时）
    if config_ok {
        effective_config = prepare_effective_config(
            req,
            &effective_config,
            &cli_mode,
            &task,
            h3,
            &resolved_loras,
            &lora_mode,
            data_dir,
            &mut r.notes,
            &mut r.warnings,
            &mut r.errors,
        );
    }
    r.effective_config = effective_config.to_string_lossy().to_string();

    // 组装 CLI 参数
    let mut args: Vec<String> = Vec::new();
    args.push("-m".to_string());
    args.push("lightx2v.infer".to_string());
    fn push_opt(args: &mut Vec<String>, name: &str, value: String) {
        args.push(name.to_string());
        args.push(value);
    }
    fn push_list(args: &mut Vec<String>, name: &str, values: &[PathBuf]) {
        args.push(name.to_string());
        for v in values {
            args.push(v.to_string_lossy().to_string());
        }
    }
    if !model_cls.is_empty() {
        push_opt(&mut args, "--model_cls", model_cls.clone());
    }
    if !task.is_empty() {
        push_opt(&mut args, "--task", task.clone());
    }
    if !model_abs.as_os_str().is_empty() {
        push_opt(&mut args, "--model_path", model_abs.to_string_lossy().to_string());
    }
    if !r.effective_config.is_empty() {
        push_opt(&mut args, "--config_json", r.effective_config.clone());
    }
    if !prompt.is_empty() && !sr_task {
        push_opt(&mut args, "--prompt", prompt.clone());
    }
    // 负向提示词：上游新版 request_spec 使用 pydantic extra=forbid，不支持该字段的模型必须不传
    if !negative.is_empty() && supports_negative {
        push_opt(&mut args, "--negative_prompt", negative.clone());
    }
    if is_multi_image_edit {
        if !edit_images.is_empty() {
            if cli_mode == "modern" {
                // 新版 CLI 中支持多图参考的模型 image_path 为 list[str]（nargs="+"）
                push_list(&mut args, "--image_path", &edit_images);
            } else if let Some(first) = edit_images.first() {
                push_opt(&mut args, "--image_path", first.to_string_lossy().to_string());
            }
        }
    } else if let Some(p) = &image_abs {
        if uses_image || sr_task {
            push_opt(&mut args, "--image_path", p.to_string_lossy().to_string());
        }
    }
    if let Some(p) = &video_abs {
        if sr_task || task == "v2av" {
            push_opt(&mut args, "--video_path", p.to_string_lossy().to_string());
        }
    }
    if let Some(p) = &last_abs {
        if uses_last {
            push_opt(&mut args, "--last_frame_path", p.to_string_lossy().to_string());
        }
    }
    if let Some(p) = &audio_abs {
        if uses_audio {
            push_opt(&mut args, "--audio_path", p.to_string_lossy().to_string());
        }
    }
    if is_ref2av {
        // 新版 CLI 中 image_path / video_path / audio_path 为 list[str]（nargs="+"）：一个 flag 后跟多个值
        if !ref_img_abs.is_empty() {
            push_list(&mut args, "--image_path", &ref_img_abs);
        }
        if !ref_vid_abs.is_empty() {
            push_list(&mut args, "--video_path", &ref_vid_abs);
        }
        if !ref_aud_abs.is_empty() {
            push_list(&mut args, "--audio_path", &ref_aud_abs);
        }
    }
    push_opt(&mut args, "--seed", req.seed.to_string());

    if cli_mode == "modern" {
        if sr_task {
            // 超分辨率：默认按模型自动给 2x / 4x；单独传 size 的任务留给「附加 CLI 参数」
            let sr_ratio = if req.sr_ratio.trim().is_empty() {
                match model_lc.as_str() {
                    "relayvsr_x4" => "4.0".to_string(),
                    "relayvsr_x2" | "swiftvr" | "seedvr2" => "2.0".to_string(),
                    _ => String::new(),
                }
            } else {
                // 把 2 / 4 规范成 2.0 / 4.0，便于阅读且与上游默认值的浮点格式一致
                match req.sr_ratio.trim().parse::<f64>() {
                    Ok(v) if v.fract() == 0.0 => format!("{:.1}", v),
                    Ok(v) => v.to_string(),
                    Err(_) => req.sr_ratio.trim().to_string(),
                }
            };
            if !sr_ratio.is_empty() {
                push_opt(&mut args, "--sr_ratio", sr_ratio);
            }
        } else if is_video {
            if magi2_official {
                // MAGI-2 使用独立的时长 / 画幅 / 分辨率预设 / 帧率参数，不传 --size / --num_frames
                if !req.seconds.trim().is_empty() {
                    push_opt(&mut args, "--seconds", req.seconds.trim().to_string());
                }
                let ratio = req.aspect_ratio.trim();
                if !ratio.is_empty() {
                    push_opt(&mut args, "--aspect_ratio", ratio.to_string());
                }
                if !req.resolution.trim().is_empty() {
                    push_opt(&mut args, "--resolution", req.resolution.trim().to_string());
                }
                if !req.fps.trim().is_empty() {
                    push_opt(&mut args, "--fps", req.fps.trim().to_string());
                }
                if req.progressive_resolution {
                    args.push("--progressive_resolution".to_string());
                }
                if !req.reference_groups.trim().is_empty() {
                    push_opt(&mut args, "--reference_groups", req.reference_groups.trim().to_string());
                }
            } else if magi2_preview {
                // MAGI-2-preview：输出尺寸走 --size 高 宽；片段时长固定约 10 秒，不传 --num_frames / --seconds 等预设参数
                if req.height >= 16 && req.width >= 16 && req.height <= u32::MAX as i64 && req.width <= u32::MAX as i64 {
                    args.push("--size".to_string());
                    args.push(req.height.to_string());
                    args.push(req.width.to_string());
                }
            } else {
                if req.height >= 0 && req.width >= 0 && req.height <= u32::MAX as i64 && req.width <= u32::MAX as i64 {
                    args.push("--size".to_string());
                    args.push(req.height.to_string());
                    args.push(req.width.to_string());
                }
                if req.num_frames >= 0 && req.num_frames <= u32::MAX as i64 {
                    push_opt(&mut args, "--num_frames", req.num_frames.to_string());
                }
            }
        } else {
            let ratio = req.aspect_ratio.trim();
            let image_no_aspect = (model_lc == "longcat_image" || model_lc == "flux2") && (task == "i2i" || task == "ti2i");
            if util::image_model_size_only(&model_lc) {
                // 2.4.0：MOSS-Image / Ideogram / HunyuanImage3 以 --size 高 宽 为准，不接受 --aspect_ratio
                if req.height >= 0 && req.width >= 0 && req.height <= u32::MAX as i64 && req.width <= u32::MAX as i64 {
                    args.push("--size".to_string());
                    args.push(req.height.to_string());
                    args.push(req.width.to_string());
                }
            } else if !image_no_aspect && !ratio.is_empty() {
                // LongCat-Image / FLUX.2 的 i2i 规格只有 prompt + image_path（既无 aspect_ratio 也无 size）
                push_opt(&mut args, "--aspect_ratio", ratio.to_string());
            }
            if model_lc == "qwen_image_21" && !req.resolution.trim().is_empty() {
                push_opt(&mut args, "--resolution", req.resolution.trim().to_string());
            }
            if model_lc == "minimax_h3_image" && !req.image_quality.trim().is_empty() {
                push_opt(&mut args, "--quality", req.image_quality.trim().to_string());
            }
        }
        if req.use_prompt_enhancer && !h3 {
            r.warnings.push("新版 CLI 不支持 --use_prompt_enhancer，已忽略该选项（可在「附加 CLI 参数」中手动指定）".to_string());
        }
        if !variant.is_empty() {
            push_opt(&mut args, "--model-variant", variant.clone());
        }
    } else {
        if req.use_prompt_enhancer {
            args.push("--use_prompt_enhancer".to_string());
        }
        if !variant.is_empty() && !h3 {
            r.warnings.push("经典 CLI 不支持 --model-variant，已忽略（可改用附加 CLI 参数）".to_string());
        }
    }

    if !output_path.as_os_str().is_empty() {
        push_opt(&mut args, "--save_result_path", output_path.to_string_lossy().to_string());
    }

    // 附加参数
    let extra = split_args(&req.extra_args);
    if req.extra_args.trim().contains('"') || req.extra_args.trim().contains('\'') {
        // 引号未闭合只提示，不阻止运行
        let mut count = 0usize;
        let mut chars = req.extra_args.trim().chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                let _ = chars.next();
            } else if c == '"' || c == '\'' {
                count += 1;
            }
        }
        if count % 2 != 0 {
            r.warnings.push("附加 CLI 参数中的引号未配对，请检查".to_string());
        }
    }
    args.extend(extra);

    // 环境变量
    let mut envs: Vec<EnvVar> = Vec::new();
    if lx_ok {
        let mut parts = vec![lx.clone()];
        if let Ok(existing) = std::env::var("PYTHONPATH") {
            if !existing.trim().is_empty() {
                parts.push(existing);
            }
        }
        set_env(&mut envs, "PYTHONPATH", parts.join(";"));
    }
    let raw_backend = req.device_backend.trim();
    // 旧任务 / 旧配置没有该字段：保持 cuda 行为以兼容；前端会传入已解析的实际后端。
    let device_backend = if raw_backend.is_empty() || raw_backend.eq_ignore_ascii_case("auto") {
        backend::CUDA.to_string()
    } else {
        backend::normalize_device_backend(raw_backend)
    };
    for (key, value) in backend::device_env_vars(&device_backend, &req.cuda_devices) {
        set_env(&mut envs, key, value);
    }
    for (key, value) in backend::alloc_env_vars(&device_backend) {
        set_env(&mut envs, key, value.to_string());
    }
    set_env(&mut envs, "TOKENIZERS_PARALLELISM", "false".to_string());
    set_env(&mut envs, "PYTHONUNBUFFERED", "1".to_string());
    set_env(&mut envs, "PYTHONIOENCODING", "utf-8".to_string());
    set_env(&mut envs, "PYTHONUTF8", "1".to_string());
    if device_backend == backend::XPU {
        let selector = envs
            .iter()
            .find(|e| e.key == "ONEAPI_DEVICE_SELECTOR")
            .map(|e| e.value.clone())
            .unwrap_or_default();
        r.notes.push(format!(
            "计算后端：Intel XPU{}",
            if selector.is_empty() { String::new() } else { format!("（ONEAPI_DEVICE_SELECTOR={}）", selector) }
        ));
    } else if device_backend == backend::ROCM {
        r.notes.push("计算后端：AMD ROCm（HIP_VISIBLE_DEVICES 选择设备）".to_string());
    } else if device_backend == backend::CPU {
        r.notes.push("计算后端：CPU（不注入 GPU 设备环境变量）".to_string());
    }
    for (idx, raw_line) in req.extra_env.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match line.split_once('=') {
            Some((key, value)) if !key.trim().is_empty() => {
                set_env(&mut envs, key.trim(), value.trim().to_string());
            }
            _ => r.warnings.push(format!("额外环境变量第 {} 行格式无效（应为 KEY=VALUE）：{}", idx + 1, line)),
        }
    }
    r.env_vars = envs;

    if cli_mode == "modern" && is_video && !magi2_model && !sr_task && req.infer_steps == 0 {
        r.notes.push("新版 CLI：尺寸与帧数通过 --size / --num_frames 传给推理进程".to_string());
    }
    if cli_mode == "modern" && is_video && magi2_official {
        r.notes.push(format!(
            "MAGI-2：时长 {} 秒 / 画幅 {} / 分辨率 {} / 帧率 {}（--seconds / --aspect_ratio / --resolution / --fps，不使用 --size / --num_frames）",
            if req.seconds.trim().is_empty() { "默认" } else { req.seconds.trim() },
            if req.aspect_ratio.trim().is_empty() { "默认" } else { req.aspect_ratio.trim() },
            if req.resolution.trim().is_empty() { "默认 720p" } else { req.resolution.trim() },
            if req.fps.trim().is_empty() { "默认 25" } else { req.fps.trim() },
        ));
    }
    if cli_mode == "modern" && is_video && magi2_preview {
        r.notes.push(format!(
            "MAGI-2-preview：输出尺寸 {}×{}（--size {} {}，单位像素：高 宽，配置默认高 1088 × 宽 1920）；片段固定约 10 秒并同步生成音频，Preview 100 步 + Refiner 5 步（可用附加 CLI 参数 --refiner_steps / --preview_size / --guidance_scale / --enable_refiner 覆盖）",
            req.width, req.height, req.height, req.width
        ));
    }
    if cli_mode == "modern" && is_image && util::image_model_size_only(&model_lc) {
        r.notes.push(format!(
            "{}：图像任务以 --size {} {} 传输出尺寸（不使用 --aspect_ratio）",
            model_cls, req.height, req.width
        ));
    }
    if cli_mode == "modern" && is_image && is_multi_image_edit && edit_images.len() > 1 {
        r.notes.push(format!("{}：多图编辑以列表传给 --image_path（共 {} 张）", model_cls, edit_images.len()));
    }
    if cli_mode == "modern" && sr_task {
        r.notes.push(format!("{}：超分辨率任务 sr，输出为输入分辨率 × sr_ratio", model_cls));
    }
    if cli_mode == "modern" && h3_causal_model {
        r.notes.push(format!(
            "SenseNova-Realita（minimax_h3_causal）：{}，参考图经 --image_path、音频经 --audio_path 传入",
            task
        ));
    }
    if cli_mode == "modern" && h3_image_model {
        r.notes.push("MiniMax-H3-Image：t2i 文生图 / i2i 单图或多图参考编辑；首次运行前需生成 AdaLN 缓存".to_string());
    }
    if cli_mode == "modern" && h3 && h3_model && h3_task && !variant.is_empty() {
        let mut note = format!("MiniMax-H3：model-variant={}，输出为 24fps 带立体声的 MP4", variant);
        if is_ref2av {
            note.push_str("；参考素材以列表传给 --image_path / --video_path / --audio_path");
        }
        if h3_edit_model {
            note.push_str("（H3 视频编辑模式，需使用自备编辑配置 configs/minimax_h3/<model_cls>.json）");
        }
        r.notes.push(note);
    }
    if lora_count > 0 && !r.warnings.iter().any(|w| w.contains("LoRA 模式仅支持")) && lora_mode.is_empty() && !req.loras.is_empty() {
        r.notes.push(format!(
            "LoRA：{} 个，已写入配置覆盖的 lora_configs（新版 CLI 不支持 --lora_path，统一走配置）",
            lora_count
        ));
    }

    // 展示命令
    let display_program = if r.program.is_empty() { "python".to_string() } else { r.program.clone() };
    let display_args: Vec<String> = args.iter().map(|a| quote_win_arg(a)).collect();
    r.display = format!("{} {}", quote_win_arg(&display_program), display_args.join(" "));
    r.args = args;
    r.ok = r.errors.is_empty();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_fixture() -> (PathBuf, GenerationRequest) {
        let root = std::env::temp_dir().join(format!("lx2v-cmd-test-{}", uuid::Uuid::new_v4()));
        let lx = root.join("LightX2V");
        fs::create_dir_all(lx.join("configs").join("wan")).unwrap();
        fs::create_dir_all(lx.join("configs").join("minimax_h3")).unwrap();
        fs::create_dir_all(lx.join("lightx2v").join("utils")).unwrap();
        fs::write(lx.join("lightx2v").join("utils").join("cli.py"), "# new cli").unwrap();
        fs::write(
            lx.join("configs").join("wan").join("wan_t2v.json"),
            r#"{"infer_steps":4,"target_video_length":81,"target_height":480,"target_width":832,"sample_shift":5}"#,
        )
        .unwrap();
        fs::write(
            lx.join("configs").join("minimax_h3").join("minimax_h3.json"),
            r#"{"infer_steps":29,"fps":24,"video_flow_shift":12.0,"audio_flow_shift":3.0,"request_defaults":{"num_frames":124,"size":[544,960]}}"#,
        )
        .unwrap();
        let model = root.join("models").join("Wan2.1");
        fs::create_dir_all(&model).unwrap();
        let out = root.join("out");
        let py = root.join("python.exe");
        fs::write(&py, b"stub").unwrap();
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();

        let mut req = GenerationRequest::default();
        req.model_cls = "wan2.1".into();
        req.task = "t2v".into();
        req.model_path = model.to_string_lossy().to_string();
        req.config_json = "configs/wan/wan_t2v.json".into();
        req.prompt = "一只橘猫在窗台晒太阳".into();
        req.negative_prompt = "模糊".into();
        req.width = 1280;
        req.height = 720;
        req.num_frames = 121;
        req.seed = 7;
        req.output_dir = out.to_string_lossy().to_string();
        req.output_name = "cat".into();
        req.lightx2v_dir = lx.to_string_lossy().to_string();
        req.python_exe = py.to_string_lossy().to_string();
        req.cuda_devices = "0".into();
        (root, req)
    }

    fn make_h3(root: &Path, req: &mut GenerationRequest, task: &str) {
        let model = root.join("models").join("MiniMax-H3");
        fs::create_dir_all(&model).unwrap();
        req.model_cls = "minimax_h3".into();
        req.task = task.into();
        req.model_path = model.to_string_lossy().to_string();
        req.config_json = "configs/minimax_h3/minimax_h3.json".into();
        req.model_variant = String::new();
        req.width = 960;
        req.height = 544;
        req.num_frames = 124;
        req.prompt = "A fox in snow. overall_soundscape: wind.".into();
        req.output_name = "h3-out.mp4".into();
    }

    #[test]
    fn modern_mode_passes_size_and_frames() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert_eq!(res.cli_mode, "modern");
        assert_eq!(res.output_name, "cat.mp4");
        let joined = res.args.join(" ");
        assert!(joined.contains("--size 720 1280"), "{}", joined);
        assert!(joined.contains("--num_frames 121"), "{}", joined);
        assert!(joined.contains("--model_cls wan2.1"));
        assert!(joined.contains("--seed 7"));
        assert!(!joined.contains("--use_prompt_enhancer"));
        // 未覆盖配置文件：effective config 仍是原 config
        assert!(res.effective_config.ends_with("wan_t2v.json"));
        assert!(Path::new(&res.effective_config).is_file());
        assert_eq!(res.display.contains("--size 720 1280"), true);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn classic_mode_generates_override_config() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "classic".into();
        req.infer_steps = 6;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert_eq!(res.cli_mode, "classic");
        let joined = res.args.join(" ");
        assert!(!joined.contains("--size"), "{}", joined);
        assert!(!joined.contains("--num_frames"), "{}", joined);
        assert!(res.effective_config.contains("override-"), "{}", res.effective_config);
        let patched: Value = serde_json::from_str(&fs::read_to_string(&res.effective_config).unwrap()).unwrap();
        assert_eq!(patched["target_width"], 1280);
        assert_eq!(patched["target_height"], 720);
        assert_eq!(patched["target_video_length"], 121);
        assert_eq!(patched["infer_steps"], 6);
        assert_eq!(patched["sample_shift"], 5);
        // 原始配置不被改动
        let original: Value = serde_json::from_str(&fs::read_to_string(root.join("LightX2V/configs/wan/wan_t2v.json")).unwrap()).unwrap();
        assert_eq!(original["target_width"], 832);
        assert_eq!(original["infer_steps"], 4);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn classic_mode_warns_when_no_size_keys() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "classic".into();
        fs::write(root.join("LightX2V/configs/hunyuan.json"), r#"{"infer_steps":50,"aspect_ratio":"16:9"}"#).unwrap();
        req.config_json = "configs/hunyuan.json".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("target_width")));
        assert!(res.effective_config.ends_with("hunyuan.json"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn image_task_uses_aspect_ratio() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.model_cls = "qwen_image".into();
        req.task = "t2i".into();
        req.aspect_ratio = "9:16".into();
        req.output_name = "poster".into();
        fs::write(root.join("LightX2V/configs/qwen.json"), r#"{"infer_steps":50,"aspect_ratio":"16:9"}"#).unwrap();
        req.config_json = "configs/qwen.json".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.args.join(" ").contains("--aspect_ratio 9:16"));
        assert!(res.output_name.ends_with(".png"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn modern_frame_alignment_warning() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.num_frames = 80;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("4n+1")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extra_args_and_env() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.extra_args = "--attn_type sage_attn2 --foo \"a b\"".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join("\n");
        assert!(joined.contains("--attn_type\nsage_attn2"), "{}", joined);
        assert!(joined.ends_with("--foo\na b"), "{}", joined);
        assert!(res.env_vars.iter().any(|e| e.key == "PLATFORM" && e.value == "cuda"));
        assert!(res.env_vars.iter().any(|e| e.key == "CUDA_VISIBLE_DEVICES" && e.value == "0"));
        assert!(res.env_vars.iter().any(|e| e.key == "PYTHONPATH"));
        assert!(res.env_vars.iter().any(|e| e.key == "PYTORCH_CUDA_ALLOC_CONF"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn xpu_backend_uses_oneapi_selector_without_cuda_vars() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.device_backend = "xpu".into();
        req.cuda_devices = "0,1".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.env_vars.iter().any(|e| e.key == "PLATFORM" && e.value == "intel_xpu"), "{:?}", res.env_vars);
        assert!(res.env_vars.iter().any(|e| e.key == "ONEAPI_DEVICE_SELECTOR" && e.value == "level_zero:0,1"), "{:?}", res.env_vars);
        assert!(!res.env_vars.iter().any(|e| e.key == "CUDA_VISIBLE_DEVICES"), "{:?}", res.env_vars);
        assert!(!res.env_vars.iter().any(|e| e.key == "PYTORCH_CUDA_ALLOC_CONF"), "{:?}", res.env_vars);
        assert!(res.notes.iter().any(|n| n.contains("Intel XPU") && n.contains("ONEAPI_DEVICE_SELECTOR=level_zero:0,1")), "{:?}", res.notes);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rocm_and_cpu_backends_do_not_leak_cuda_env() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.device_backend = "rocm".into();
        req.cuda_devices = "1".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.env_vars.iter().any(|e| e.key == "PLATFORM" && e.value == "amd_rocm"));
        assert!(res.env_vars.iter().any(|e| e.key == "HIP_VISIBLE_DEVICES" && e.value == "1"));
        assert!(!res.env_vars.iter().any(|e| e.key == "CUDA_VISIBLE_DEVICES"));
        assert!(!res.env_vars.iter().any(|e| e.key == "ONEAPI_DEVICE_SELECTOR"));
        req.device_backend = "cpu".into();
        let res_cpu = build(&req, &root.join("data"));
        assert!(res_cpu.ok, "errors: {:?}", res_cpu.errors);
        assert!(!res_cpu.env_vars.iter().any(|e| e.key == "PLATFORM"));
        assert!(!res_cpu.env_vars.iter().any(|e| e.key == "CUDA_VISIBLE_DEVICES"));
        assert!(!res_cpu.env_vars.iter().any(|e| e.key == "HIP_VISIBLE_DEVICES"));
        assert!(!res_cpu.env_vars.iter().any(|e| e.key == "ONEAPI_DEVICE_SELECTOR"));
        assert!(!res_cpu.env_vars.iter().any(|e| e.key == "PYTORCH_CUDA_ALLOC_CONF"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn classic_prompt_enhancer_flag() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "classic".into();
        req.use_prompt_enhancer = true;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.args.iter().any(|a| a == "--use_prompt_enhancer"), "{:?}", res.args);
        let _ = fs::remove_dir_all(&root);
    }

    // ------------------------- MiniMax-H3 -------------------------

    #[test]
    fn h3_t2av_builds_modern_command_without_negative_prompt() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "auto".into();
        make_h3(&root, &mut req, "t2av");
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert_eq!(res.cli_mode, "modern");
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--model_cls minimax_h3"), "{}", joined);
        assert!(joined.contains("--task t2av"), "{}", joined);
        assert!(joined.contains("--model-variant fl2av"), "{}", joined);
        assert!(joined.contains("--size 544 960"), "{}", joined);
        assert!(joined.contains("--num_frames 124"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        // 配置无需覆盖：仍指向原 minimax_h3.json
        assert!(res.effective_config.ends_with("minimax_h3.json"), "{}", res.effective_config);
        // --model-variant 的值紧跟 flag
        let vi = args.iter().position(|a| a == "--model-variant").unwrap();
        assert_eq!(args[vi + 1], "fl2av");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_i2av_l2av_fl2av_inputs() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "i2av");
        let img = root.join("in.png");
        fs::write(&img, b"png").unwrap();
        req.image_path = img.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.args.join(" ").contains("--image_path"), "{:?}", res.args);
        assert!(!res.args.join(" ").contains("--last_frame_path"));

        req.task = "l2av".into();
        req.image_path = String::new();
        req.last_frame_path = img.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--last_frame_path"), "{}", joined);
        assert!(!joined.contains("--image_path"), "{}", joined);

        req.task = "fl2av".into();
        req.image_path = img.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--image_path") && joined.contains("--last_frame_path"), "{}", joined);
        assert!(joined.contains("--model-variant fl2av"), "{}", joined);

        // 缺少必填图片时给出错误
        req.image_path = String::new();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("image_path")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_ref2av_passes_reference_lists() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "ref2av");
        req.model_variant = "ref2av".into();
        let a = root.join("ref1.png");
        let b = root.join("ref2.jpg");
        let v = root.join("ref.mp4");
        let au = root.join("ref.wav");
        for p in [&a, &b, &v, &au] {
            fs::write(p, b"x").unwrap();
        }
        req.ref_image_paths = vec![a.to_string_lossy().to_string(), b.to_string_lossy().to_string()];
        req.ref_video_paths = vec![v.to_string_lossy().to_string()];
        req.ref_audio_paths = vec![au.to_string_lossy().to_string()];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--task ref2av"), "{}", joined);
        assert!(joined.contains("--model-variant ref2av"), "{}", joined);
        // 一个 flag 后跟多个路径
        let img_i = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[img_i + 1].ends_with("ref1.png") && args[img_i + 2].ends_with("ref2.jpg"), "{:?}", args);
        let vid_i = args.iter().position(|x| x == "--video_path").unwrap();
        assert!(args[vid_i + 1].ends_with("ref.mp4"));
        let aud_i = args.iter().position(|x| x == "--audio_path").unwrap();
        assert!(args[aud_i + 1].ends_with("ref.wav"));
        assert!(!joined.contains("--last_frame_path"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_variant_and_ref_validation() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "ref2av");
        req.model_variant = "fl2av".into(); // ref2av 任务却给 fl2av
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("model-variant=ref2av")), "{:?}", res.errors);
        assert!(res.errors.iter().any(|e| e.contains("至少需要一张参考图片")), "{:?}", res.errors);

        // t2av + ref2av variant → 错误
        req.task = "t2av".into();
        req.model_variant = "ref2av".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("仅用于 ref2av")), "{:?}", res.errors);

        // 缺省 variant 时自动推断为 fl2av
        req.model_variant = String::new();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.args.join(" ").contains("--model-variant fl2av"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_dimension_and_frame_rules() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "t2av");
        // 宽不是 32 的倍数
        req.width = 840;
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("32 的倍数")), "{:?}", res.errors);
        req.width = 960;
        // 帧数不是 17n+5 → 仅警告（125 向上对齐到 141，与官方文档示例一致）
        req.num_frames = 125;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("17n+5") && w.contains("141")), "{:?}", res.warnings);
        // 帧数越界 → 错误
        req.num_frames = 20;
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("22~362")), "{:?}", res.errors);
        // 空提示词 → 错误
        req.num_frames = 124;
        req.prompt = "  ".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("提示词")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_classic_mode_warns() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "classic".into();
        make_h3(&root, &mut req, "t2av");
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("需要新版 CLI")), "{:?}", res.warnings);
        let joined = res.args.join(" ");
        assert!(!joined.contains("--size"), "{}", joined);
        assert!(!joined.contains("--model-variant"), "{}", joined);
        let _ = fs::remove_dir_all(&root);
    }

    // ------------------------- LoRA -------------------------

    #[test]
    fn lora_written_to_override_config() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        let lora1 = root.join("loras").join("speed.safetensors");
        let lora2 = root.join("loras").join("style.safetensors");
        fs::create_dir_all(lora1.parent().unwrap()).unwrap();
        fs::write(&lora1, b"l1").unwrap();
        fs::write(&lora2, b"l2").unwrap();
        req.loras = vec![
            LoraConfig { path: lora1.to_string_lossy().to_string(), strength: 0.8, alpha: Some(128) },
            LoraConfig { path: lora2.to_string_lossy().to_string(), strength: 0.5, alpha: None },
        ];
        req.lora_mode = "consumer".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--size 720 1280"), "{}", joined);
        assert!(!joined.contains("--lora_path"), "{}", joined);
        assert!(res.effective_config.contains("override-"), "{}", res.effective_config);
        let patched: Value = serde_json::from_str(&fs::read_to_string(&res.effective_config).unwrap()).unwrap();
        let arr = patched["lora_configs"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["path"], lora1.to_string_lossy().to_string());
        assert_eq!(arr[0]["strength"], 0.8);
        assert_eq!(arr[0]["alpha"], 128);
        assert_eq!(arr[1]["strength"], 0.5);
        assert!(arr[1].get("alpha").is_none(), "alpha 为空时不应写入：{}", arr[1]);
        assert_eq!(patched["lora_mode"], "consumer");
        assert!(Path::new(&res.effective_config).is_file());
        // 原始配置不含 lora_configs
        let original: Value = serde_json::from_str(&fs::read_to_string(root.join("LightX2V/configs/wan/wan_t2v.json")).unwrap()).unwrap();
        assert!(original.get("lora_configs").is_none());
        // 带有 LoRA 说明
        assert!(res.notes.iter().any(|n| n.contains("lora_configs=2 个")), "{:?}", res.notes);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lora_validation_errors() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.loras = vec![
            LoraConfig { path: root.join("missing.safetensors").to_string_lossy().to_string(), strength: 3.5, alpha: Some(0) },
        ];
        req.lora_mode = "invalid".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        let all = res.errors.join(" | ");
        assert!(all.contains("LoRA #1 文件不存在"), "{}", all);
        assert!(all.contains("强度需在 0–2 之间"), "{}", all);
        assert!(all.contains("alpha 需为 1–8192"), "{}", all);
        assert!(all.contains("LoRA 模式仅支持"), "{}", all);

        // lora_mode 非空但没有 LoRA → 警告（不阻止）
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        req.lora_mode = "merge".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("lora_mode 不会生效")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    // ------------------------- 2.4.0 上游新模型 / 新参数 -------------------------

    fn use_model(root: &Path, req: &mut GenerationRequest, cls: &str, task: &str, cfg_rel: &str, cfg_json: &str) {
        let model = root.join("models").join(cls);
        fs::create_dir_all(&model).unwrap();
        let cfg_path = root.join("LightX2V").join(cfg_rel);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        fs::write(&cfg_path, cfg_json).unwrap();
        req.model_cls = cls.into();
        req.task = task.into();
        req.model_path = model.to_string_lossy().to_string();
        req.config_json = cfg_rel.into();
        req.model_variant.clear();
        req.negative_prompt.clear();
    }

    #[test]
    fn magi2_uses_seconds_resolution_fps_and_skips_size_frames_negative() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "magi2", "t2av", "configs/magi2/magi2.json", r#"{"infer_steps":16}"#);
        req.prompt = "A golden retriever runs along the beach at sunset.".into();
        req.negative_prompt = "blurry".into();
        req.seconds = "10.0".into();
        req.aspect_ratio = "16:9".into();
        req.resolution = "720p".into();
        req.fps = "25".into();
        req.progressive_resolution = true;
        req.reference_groups = r#"[{"image_path":"a.png"}]"#.into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--model_cls magi2"), "{}", joined);
        assert!(joined.contains("--seconds 10.0"), "{}", joined);
        assert!(joined.contains("--aspect_ratio 16:9"), "{}", joined);
        assert!(joined.contains("--resolution 720p"), "{}", joined);
        assert!(joined.contains("--fps 25"), "{}", joined);
        assert!(args.iter().any(|a| a == "--progressive_resolution"), "{:?}", args);
        assert!(joined.contains("--reference_groups [{\"image_path\":\"a.png\"}]"), "{}", joined);
        assert!(!joined.contains("--size"), "{}", joined);
        assert!(!joined.contains("--num_frames"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(!joined.contains("--model-variant"), "{}", joined);
        // 不应把 magi2 的 t2av 误判为 MiniMax-H3（无 32 对齐、无 H3 提示）
        assert!(!res.warnings.iter().any(|w| w.contains("MiniMax-H3")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn magi2_i2av_is_not_mistaken_for_minimax_h3() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "magi2", "i2av", "configs/magi2/magi2.json", r#"{"infer_steps":16}"#);
        req.prompt = "Wave.".into();
        req.width = 900; // 不是 32 的倍数；MAGI-2 不用 --size，不应报错
        req.height = 500;
        req.seconds = "5.0".into();
        req.aspect_ratio = "9:16".into();
        req.resolution = "540p".into();
        req.fps = "12.5".into();
        let img = root.join("first.png");
        fs::write(&img, b"png").unwrap();
        req.image_path = img.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--image_path") && joined.contains("--seconds 5.0"), "{}", joined);
        assert!(!joined.contains("--size") && !joined.contains("--model-variant"), "{}", joined);
        assert!(!res.errors.iter().any(|e| e.contains("32 的倍数")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn magi2_rejects_invalid_presets() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "magi2", "t2av", "configs/magi2/magi2.json", r#"{"infer_steps":16}"#);
        req.prompt = "test".into();
        req.seconds = "0".into();
        req.fps = "30".into();
        req.resolution = "1080p".into();
        req.aspect_ratio = "2:1".into();
        req.reference_groups = "[not-json".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        let all = res.errors.join(" | ");
        assert!(all.contains("seconds"), "{}", all);
        assert!(all.contains("fps"), "{}", all);
        assert!(all.contains("resolution"), "{}", all);
        assert!(all.contains("aspect_ratio"), "{}", all);
        assert!(all.contains("reference_groups"), "{}", all);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn magi2_preview_uses_size_and_negative_without_seconds_or_frames() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(
            &root,
            &mut req,
            "magi2-preview",
            "t2av",
            "configs/magi2_preview/magi2_preview_8gpu_cfg2_sp4_ep4.json",
            r#"{"request_defaults":{"infer_steps":100,"refiner_steps":5}}"#,
        );
        req.prompt = "A cat plays the piano on a rainy night.".into();
        req.negative_prompt = "blurry".into();
        req.width = 1920;
        req.height = 1088;
        req.num_frames = 13; // Preview 不接受 --num_frames：不校验、不警告
        // 官方 magi2 的预设参数对 Preview 无效：不应传递，只给出忽略警告
        req.seconds = "10.0".into();
        req.aspect_ratio = "16:9".into();
        req.resolution = "720p".into();
        req.fps = "25".into();
        req.progressive_resolution = true;
        req.reference_groups = r#"[{"image_path":"a.png"}]"#.into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--model_cls magi2-preview"), "{}", joined);
        assert!(joined.contains("--size 1088 1920"), "{}", joined);
        assert!(joined.contains("--negative_prompt blurry"), "{}", joined);
        assert!(!joined.contains("--num_frames"), "{}", joined);
        assert!(!joined.contains("--seconds"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        assert!(!joined.contains("--resolution"), "{}", joined);
        assert!(!joined.contains("--fps"), "{}", joined);
        assert!(!args.iter().any(|a| a == "--progressive_resolution"), "{:?}", args);
        assert!(!joined.contains("--reference_groups"), "{}", joined);
        assert!(!joined.contains("--model-variant"), "{}", joined);
        assert!(res.warnings.iter().any(|w| w.contains("reference_groups")), "{:?}", res.warnings);
        assert!(res.warnings.iter().any(|w| w.contains("progressive_resolution")), "{:?}", res.warnings);
        assert!(!res.warnings.iter().any(|w| w.contains("negative_prompt")), "{:?}", res.warnings);
        assert!(!res.warnings.iter().any(|w| w.contains("4n+1")), "{:?}", res.warnings);
        assert!(res.notes.iter().any(|n| n.contains("MAGI-2-preview") && n.contains("--size 1088 1920")), "{:?}", res.notes);

        // 输出尺寸仍需为 16 的倍数且在 16~4096 之间
        req.width = 900;
        let bad = build(&req, &root.join("data"));
        assert!(!bad.ok);
        assert!(bad.errors.iter().any(|e| e.contains("MAGI-2-preview 输出尺寸")), "{:?}", bad.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn magi2_preview_i2av_passes_first_frame_image() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(
            &root,
            &mut req,
            "magi2-preview",
            "i2av",
            "configs/magi2_preview/magi2_preview_8gpu_cfg2_sp4_ep4.json",
            r#"{"request_defaults":{"infer_steps":100}}"#,
        );
        req.prompt = "She turns toward the camera.".into();
        req.width = 896;
        req.height = 512;
        let img = root.join("first.png");
        fs::write(&img, b"png").unwrap();
        req.image_path = img.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--task i2av"), "{}", joined);
        assert!(joined.contains("--image_path"), "{}", joined);
        assert!(joined.contains("--size 512 896"), "{}", joined);
        assert!(!joined.contains("--num_frames") && !joined.contains("--model-variant"), "{}", joined);
        assert!(!res.warnings.iter().any(|w| w.contains("MiniMax-H3")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn magi2_preview_infer_steps_overrides_request_defaults() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(
            &root,
            &mut req,
            "magi2-preview",
            "t2av",
            "configs/magi2_preview/magi2_preview_8gpu_cfg2_sp4_ep4.json",
            r#"{"request_defaults":{"infer_steps":100,"refiner_steps":5}}"#,
        );
        req.prompt = "test".into();
        req.infer_steps = 8;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.notes.iter().any(|n| n.contains("request_defaults.infer_steps=8")), "{:?}", res.notes);
        assert!(!res.warnings.iter().any(|w| w.contains("无法覆盖推理步数")), "{:?}", res.warnings);
        let idx = res.args.iter().position(|a| a == "--config_json").expect("--config_json");
        let cfg = Path::new(&res.args[idx + 1]);
        assert_ne!(cfg.to_path_buf(), root.join("LightX2V").join("configs/magi2_preview/magi2_preview_8gpu_cfg2_sp4_ep4.json"));
        let text = fs::read_to_string(cfg).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["request_defaults"]["infer_steps"], 8, "{}", text);
        assert_eq!(v["request_defaults"]["refiner_steps"], 5, "{}", text);
        assert!(v.get("infer_steps").is_none(), "{}", text);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn moss_image_and_ideogram_use_size_not_aspect_ratio() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "moss_image", "t2i", "configs/moss_image/moss_image.json", r#"{"infer_steps":50}"#);
        req.prompt = "a cat".into();
        req.aspect_ratio = "16:9".into(); // moss_image 不接受 aspect_ratio，不应传递
        req.width = 1536;
        req.height = 864;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--size 864 1536"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        // MOSS-Image 只要求 16 的正整数倍，允许小尺寸
        req.width = 32;
        req.height = 48;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.args.join(" ").contains("--size 48 32"));

        use_model(&root, &mut req, "ideogram", "t2i", "configs/ideogram46/ideogram46_dev.json", r#"{"infer_steps":12}"#);
        req.prompt = "poster".into();
        req.negative_prompt = "bad".into();
        req.width = 1024;
        req.height = 1024;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--size 1024 1024"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(res.warnings.iter().any(|w| w.contains("negative_prompt")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ideogram_size_bounds_are_validated() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "ideogram", "t2i", "configs/ideogram46/ideogram46_dev.json", r#"{"infer_steps":12}"#);
        req.prompt = "poster".into();
        req.width = 100;
        req.height = 9000;
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("256~8192")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ideogram_i2i_passes_multiple_reference_images() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "ideogram", "i2i", "configs/ideogram46/ideogram46_dev.json", r#"{"infer_steps":12}"#);
        req.prompt = "put the first cat into second scene".into();
        let a = root.join("ref1.jpg");
        let b = root.join("ref2.jpg");
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"y").unwrap();
        req.image_path = a.to_string_lossy().to_string();
        req.ref_image_paths = vec![b.to_string_lossy().to_string()];
        req.width = 1024;
        req.height = 1024;
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let idx = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[idx + 1].ends_with("ref1.jpg") && args[idx + 2].ends_with("ref2.jpg"), "{:?}", args);
        assert!(res.args.join(" ").contains("--size 1024 1024"));
        assert!(res.notes.iter().any(|n| n.contains("多图编辑") && n.contains("2 张")), "{:?}", res.notes);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn single_ref_i2i_model_keeps_first_image_and_warns() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "longcat_image", "i2i", "configs/longcat_image/longcat_image_i2i.json", r#"{"infer_steps":20}"#);
        req.prompt = "edit".into();
        let a = root.join("a.png");
        let b = root.join("b.png");
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"y").unwrap();
        req.image_path = a.to_string_lossy().to_string();
        req.ref_image_paths = vec![b.to_string_lossy().to_string()];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let idx = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[idx + 1].ends_with("a.png"));
        assert!(!args.iter().any(|x| x.ends_with("b.png")));
        assert!(res.warnings.iter().any(|w| w.contains("仅接受单张")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn minimax_h3_image_uses_aspect_ratio_and_quality() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "minimax_h3_image", "i2i", "configs/minimax_h3_image/minimax_h3_image.json", r#"{"infer_steps":6}"#);
        req.prompt = "turn into oil painting".into();
        req.negative_prompt = "lowres".into();
        req.aspect_ratio = "4:3".into();
        req.image_quality = "85".into();
        let a = root.join("a.png");
        let b = root.join("b.png");
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"y").unwrap();
        req.image_path = a.to_string_lossy().to_string();
        req.ref_image_paths = vec![b.to_string_lossy().to_string()];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--aspect_ratio 4:3"), "{}", joined);
        assert!(joined.contains("--quality 85"), "{}", joined);
        assert!(joined.contains("--negative_prompt lowres"), "{}", joined);
        assert!(!joined.contains("--size"), "{}", joined);
        let idx = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[idx + 1].ends_with("a.png") && args[idx + 2].ends_with("b.png"), "{:?}", args);
        req.image_quality = "150".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("quality")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn minimax_h3_causal_requires_image_and_audio_lists() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "minimax_h3_causal", "refa2av", "configs/minimax_h3_causal/5090/refa2av_fp8_1gpu.json", r#"{"infer_steps":6}"#);
        req.prompt = "say hello".into();
        req.negative_prompt = "no".into();
        let img = root.join("ref.png");
        let aud = root.join("voice.wav");
        fs::write(&img, b"x").unwrap();
        fs::write(&aud, b"y").unwrap();
        req.image_path = img.to_string_lossy().to_string();
        req.audio_path = aud.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--task refa2av"), "{}", joined);
        assert!(joined.contains("--image_path"), "{}", joined);
        assert!(joined.contains("--audio_path"), "{}", joined);
        assert!(joined.contains("--size 720 1280"), "{}", joined);
        assert!(joined.contains("--num_frames 121"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        // 非 refa2v/refa2av 任务直接报错
        req.task = "t2v".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("refa2v / refa2av")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_subject_replace_and_remake_need_video_and_images() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "ref2av");
        req.model_cls = "minimax_h3_subject_replace".into();
        req.prompt = "Replace the handbag with <Picture 1>.".into();
        req.num_frames = 100; // 编辑模式不要求 17n+5
        let img = root.join("product.png");
        let vid = root.join("clip.mp4");
        fs::write(&img, b"x").unwrap();
        fs::write(&vid, b"y").unwrap();
        // 缺素材报错
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        let all = res.errors.join(" | ");
        assert!(all.contains("至少需要一张参考图片"), "{}", all);
        assert!(all.contains("需要一段驱动视频"), "{}", all);

        req.ref_image_paths = vec![img.to_string_lossy().to_string()];
        req.ref_video_paths = vec![vid.to_string_lossy().to_string()];
        req.extra_args = "--guide_scale 1.0 --edit_range 0 48".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(joined.contains("--model_cls minimax_h3_subject_replace"), "{}", joined);
        assert!(joined.contains("--task ref2av"), "{}", joined);
        assert!(joined.contains("--model-variant ref2av"), "{}", joined);
        assert!(joined.contains("--num_frames 100"), "{}", joined);
        assert!(!res.warnings.iter().any(|w| w.contains("17n+5")), "{:?}", res.warnings);
        let vi = args.iter().position(|x| x == "--video_path").unwrap();
        assert!(args[vi + 1].ends_with("clip.mp4"));
        let ii = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[ii + 1].ends_with("product.png"));
        assert!(joined.contains("--guide_scale 1.0 --edit_range 0 48"), "{}", joined);

        // 仅支持 ref2av
        req.task = "t2av".into();
        req.ref_image_paths.clear();
        req.ref_video_paths.clear();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("仅支持 ref2av 任务")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sr_models_build_sr_command_without_prompt_or_size() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "relayvsr_x4", "sr", "configs/relayvsr/relayvsr_x4.json", r#"{"infer_steps":1}"#);
        req.prompt = "should be ignored".into();
        req.negative_prompt = "ignored".into();
        req.width = 900; // sr 不做尺寸校验
        req.height = 500;
        let vid = root.join("low.mp4");
        fs::write(&vid, b"v").unwrap();
        req.video_path = vid.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--task sr"), "{}", joined);
        assert!(joined.contains("--video_path"), "{}", joined);
        assert!(joined.contains("--sr_ratio 4.0"), "{}", joined);
        assert!(!joined.contains("--prompt"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(!joined.contains("--size"), "{}", joined);
        assert!(!joined.contains("--num_frames"), "{}", joined);
        assert!(res.warnings.iter().any(|w| w.contains("超分辨率任务")), "{:?}", res.warnings);

        // 缺少输入时报错
        req.video_path.clear();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("需要输入视频")), "{:?}", res.errors);

        // 显式 sr_ratio 校验并覆盖默认
        let img = root.join("low.png");
        fs::write(&img, b"i").unwrap();
        req.image_path = img.to_string_lossy().to_string();
        req.sr_ratio = "3".into();
        req.output_name = "up".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--sr_ratio 3.0"), "{}", joined);
        assert!(joined.contains("--image_path"), "{}", joined);
        assert_eq!(res.output_name, "up.png");
        req.sr_ratio = "abc".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("sr_ratio")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn qwen_image_21_passes_resolution_and_rejects_non_integer() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "qwen_image_21", "t2i", "configs/qwen_image_21/qwen_image_21.json", r#"{"infer_steps":40}"#);
        req.prompt = "a cup of tea".into();
        req.aspect_ratio = "3:4".into();
        req.resolution = "2048".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--aspect_ratio 3:4"), "{}", joined);
        assert!(joined.contains("--resolution 2048"), "{}", joined);
        req.resolution = "2K".into();
        let res = build(&req, &root.join("data"));
        assert!(!res.ok);
        assert!(res.errors.iter().any(|e| e.contains("resolution")), "{:?}", res.errors);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ltx2_5_skips_negative_prompt() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "ltx2_5", "t2av", "configs/ltx2/ltx2_5_distilled.json", r#"{"infer_steps":8}"#);
        req.prompt = "a train in snow".into();
        req.negative_prompt = "blurry".into();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--size 720 1280"), "{}", joined);
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(res.warnings.iter().any(|w| w.contains("negative_prompt")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn flux2_i2i_skips_negative_and_aspect_ratio() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "flux2", "i2i", "configs/flux2/flux2_klein_i2i_edit.json", r#"{"infer_steps":8}"#);
        req.prompt = "combine both cats".into();
        req.negative_prompt = "blurry".into();
        req.aspect_ratio = "16:9".into();
        let a = root.join("f1.png");
        let b = root.join("f2.png");
        fs::write(&a, b"x").unwrap();
        fs::write(&b, b"y").unwrap();
        req.image_path = a.to_string_lossy().to_string();
        req.ref_image_paths = vec![b.to_string_lossy().to_string()];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let args = res.args.clone();
        let joined = args.join(" ");
        assert!(!joined.contains("--negative_prompt"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        assert!(!joined.contains("--size"), "{}", joined);
        let idx = args.iter().position(|x| x == "--image_path").unwrap();
        assert!(args[idx + 1].ends_with("f1.png") && args[idx + 2].ends_with("f2.png"), "{:?}", args);
        assert!(res.warnings.iter().any(|w| w.contains("negative_prompt")), "{:?}", res.warnings);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn longcat_image_i2i_passes_no_aspect_ratio_or_size() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        use_model(&root, &mut req, "longcat_image", "i2i", "configs/longcat_image/longcat_image_i2i.json", r#"{"infer_steps":20}"#);
        req.prompt = "make it watercolor".into();
        req.aspect_ratio = "3:4".into();
        let a = root.join("l1.png");
        fs::write(&a, b"x").unwrap();
        req.image_path = a.to_string_lossy().to_string();
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let joined = res.args.join(" ");
        assert!(joined.contains("--model_cls longcat_image") && joined.contains("--task i2i"), "{}", joined);
        assert!(joined.contains("--prompt make it watercolor"), "{}", joined);
        assert!(!joined.contains("--aspect_ratio"), "{}", joined);
        assert!(!joined.contains("--size"), "{}", joined);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn h3_remake_warns_when_using_base_config() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "modern".into();
        make_h3(&root, &mut req, "ref2av");
        req.model_cls = "minimax_h3_remake".into();
        req.model_variant = "ref2av".into();
        req.prompt = "Remake the scene with <Picture 1> in the style of <Video 1>.".into();
        let img = root.join("look.png");
        let vid = root.join("story.mp4");
        fs::write(&img, b"x").unwrap();
        fs::write(&vid, b"y").unwrap();
        req.ref_image_paths = vec![img.to_string_lossy().to_string()];
        req.ref_video_paths = vec![vid.to_string_lossy().to_string()];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        assert!(res.warnings.iter().any(|w| w.contains("自备 configs/minimax_h3/minimax_h3_remake.json")), "{:?}", res.warnings);
        let joined = res.args.join(" ");
        assert!(joined.contains("--model_cls minimax_h3_remake") && joined.contains("--model-variant ref2av"), "{}", joined);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lora_with_classic_mode_and_infer_steps_in_one_override() {
        let (root, mut req) = setup_fixture();
        req.cli_mode = "classic".into();
        req.infer_steps = 4;
        let lora1 = root.join("speed.safetensors");
        fs::write(&lora1, b"l1").unwrap();
        req.loras = vec![LoraConfig { path: lora1.to_string_lossy().to_string(), strength: 1.0, alpha: None }];
        let res = build(&req, &root.join("data"));
        assert!(res.ok, "errors: {:?}", res.errors);
        let patched: Value = serde_json::from_str(&fs::read_to_string(&res.effective_config).unwrap()).unwrap();
        assert_eq!(patched["target_width"], 1280);
        assert_eq!(patched["infer_steps"], 4);
        assert_eq!(patched["lora_configs"].as_array().unwrap().len(), 1);
        let joined = res.args.join(" ");
        assert!(!joined.contains("--lora_path"));
        assert!(!joined.contains("--size"));
        let _ = fs::remove_dir_all(&root);
    }
}