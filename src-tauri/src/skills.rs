//! 技能（Skills）：本地可复用的生成配方。
//!
//! 每个技能是一个目录：`SKILL.md`（YAML 风格 frontmatter + 说明正文）+ 可选 `skill.json`（配方：任务 / 模型 /
//! config_json / LoRA / 提示词模板 / 参数）。技能存放在 `<数据目录>\skills`（可写，内置示例首次运行自动生成）
//! 与 `<LightX2V 项目目录>\skills`（可选，只读，方便随项目共享）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::config::LoraConfig;
use crate::constants;

fn is_none<T>(v: &Option<T>) -> bool {
    v.is_none()
}

/// 技能配方：每个字段都是可选 —— 缺省表示「套用时不修改当前表单里的该字段」。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillRecipe {
    #[serde(skip_serializing_if = "is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub model_cls: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub model_path: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub config_json: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub model_variant: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub negative_prompt: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub width: Option<i64>,
    #[serde(skip_serializing_if = "is_none")]
    pub height: Option<i64>,
    #[serde(skip_serializing_if = "is_none")]
    pub num_frames: Option<i64>,
    #[serde(skip_serializing_if = "is_none")]
    pub seed: Option<i64>,
    #[serde(skip_serializing_if = "is_none")]
    pub infer_steps: Option<i64>,
    #[serde(skip_serializing_if = "is_none")]
    pub aspect_ratio: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub output_name: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub extra_args: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub use_prompt_enhancer: Option<bool>,
    #[serde(skip_serializing_if = "is_none")]
    pub loras: Option<Vec<LoraConfig>>,
    #[serde(skip_serializing_if = "is_none")]
    pub lora_mode: Option<String>,
    #[serde(skip_serializing_if = "is_none")]
    pub ref_image_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "is_none")]
    pub ref_video_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "is_none")]
    pub ref_audio_paths: Option<Vec<String>>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SkillInfo {
    /// 目录名（稳定标识）
    pub id: String,
    /// frontmatter 的 name（技能标识符）
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub tags: Vec<String>,
    pub dir: String,
    /// user（数据目录）| project（LightX2V 项目目录）
    pub source: String,
    pub has_recipe: bool,
    pub recipe: Option<SkillRecipe>,
    pub body: String,
    pub updated_ms: i64,
    pub error: String,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SkillCreatePayload {
    pub id: String,
    pub name: String,
    pub title: String,
    pub description: String,
    pub version: String,
    pub author: String,
    pub tags: Vec<String>,
    pub body: String,
    pub recipe: Option<SkillRecipe>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub imported: Vec<String>,
    pub skipped: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct ExportBundle {
    kind: String,
    format_version: u32,
    skill_md: String,
    recipe: Option<SkillRecipe>,
}

// ============================ 解析 / 生成 ============================

/// 解析带简单 YAML frontmatter 的 SKILL.md：返回 (frontmatter 键值, 正文)。
pub fn parse_skill_md(text: &str) -> (HashMap<String, String>, String) {
    let mut map = HashMap::new();
    let normalized = text.replace("\r\n", "\n");
    let trimmed = normalized.trim_start_matches('\u{feff}');
    if let Some(rest) = trimmed.strip_prefix("---\n") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            for line in fm.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim().to_lowercase();
                    let mut val = v.trim().to_string();
                    if val.len() >= 2 && ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\''))) {
                        val = val[1..val.len() - 1].to_string();
                    }
                    map.insert(key, val);
                }
            }
            let after = &rest[end + 4..];
            let body = after.trim_start_matches('-').trim_start_matches('\n').trim().to_string();
            return (map, body);
        }
    }
    (map, trimmed.trim().to_string())
}

fn yaml_scalar(v: &str) -> String {
    let needs_quote = v.contains(':') || v.contains('#') || v.starts_with(' ') || v.ends_with(' ');
    if needs_quote {
        format!("\"{}\"", v.replace('"', "'"))
    } else {
        v.to_string()
    }
}

/// 生成 SKILL.md 文本（frontmatter + 正文）。
pub fn render_skill_md(name: &str, title: &str, description: &str, version: &str, author: &str, tags: &[String], body: &str) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("name: {}\n", yaml_scalar(name)));
    if !title.trim().is_empty() {
        out.push_str(&format!("title: {}\n", yaml_scalar(title.trim())));
    }
    out.push_str(&format!("description: {}\n", yaml_scalar(description.trim())));
    if !version.trim().is_empty() {
        out.push_str(&format!("version: {}\n", yaml_scalar(version.trim())));
    }
    if !author.trim().is_empty() {
        out.push_str(&format!("author: {}\n", yaml_scalar(author.trim())));
    }
    if !tags.is_empty() {
        out.push_str(&format!("tags: {}\n", tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ")));
    }
    out.push_str("---\n\n");
    out.push_str(body.trim());
    out.push('\n');
    out
}

fn split_tags(raw: &str) -> Vec<String> {
    let mut r = raw.trim();
    if r.starts_with('[') && r.ends_with(']') {
        r = &r[1..r.len() - 1];
    }
    r.split(|c| c == ',' || c == '，' || c == ';' || c == '；')
        .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把任意名称转为合法技能 ID（仅小写字母 / 数字 / - / _）。
pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if (ch == '-' || ch == '_' || ch == ' ' || ch == '·') && !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

pub fn valid_skill_id(id: &str) -> bool {
    let len = id.len();
    if !(2..=48).contains(&len) {
        return false;
    }
    id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

fn dir_mtime_ms(dir: &Path) -> i64 {
    fs::metadata(dir)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn read_skill_dir(dir: &Path, source: &str) -> Option<SkillInfo> {
    let md_path = dir.join("SKILL.md");
    if !md_path.is_file() {
        return None;
    }
    let id = dir.file_name()?.to_string_lossy().to_string();
    let text = fs::read_to_string(&md_path).unwrap_or_default();
    let (fm, body) = parse_skill_md(&text);
    let mut info = SkillInfo::default();
    info.id = id;
    info.name = fm.get("name").cloned().unwrap_or_default();
    info.title = fm.get("title").cloned().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| {
        if info.name.is_empty() {
            info.id.clone()
        } else {
            info.name.clone()
        }
    });
    info.description = fm.get("description").cloned().unwrap_or_default();
    info.version = fm.get("version").cloned().unwrap_or_default();
    info.author = fm.get("author").cloned().unwrap_or_default();
    info.tags = split_tags(fm.get("tags").map(|s| s.as_str()).unwrap_or(""));
    info.dir = dir.to_string_lossy().to_string();
    info.source = source.to_string();
    info.body = body;
    info.updated_ms = dir_mtime_ms(dir);
    let recipe_path = dir.join("skill.json");
    if recipe_path.is_file() {
        match fs::read_to_string(&recipe_path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<SkillRecipe>(&t).map_err(|e| e.to_string())) {
            Ok(r) => {
                info.has_recipe = true;
                info.recipe = Some(r);
            }
            Err(err) => {
                info.error = format!("skill.json 解析失败：{}", err);
            }
        }
    }
    Some(info)
}

fn scan_root(root: &Path, source: &str, out: &mut Vec<SkillInfo>) {
    let Ok(rd) = fs::read_dir(root) else { return };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if let Some(info) = read_skill_dir(&entry.path(), source) {
            out.push(info);
        }
    }
}

// ============================ 内置示例技能 ============================

fn builtin_skills() -> Vec<SkillCreatePayload> {
    let body_common = "## 使用方式\n\n1. 在「技能」页点击「套用到生成页」，配方会自动填入任务、模型实现、config_json、提示词与参数。\n2. 在「生成工作台」确认模型目录（model_path）已选择，检查命令预览后点击「开始生成」。\n3. 想微调时直接改表单即可，不会影响技能本身；满意后可点「新建技能」把当前参数另存为新技能。\n";
    vec![
        SkillCreatePayload {
            id: "wan-t2v-quick".into(),
            name: "wan-t2v-quick".into(),
            title: "橘猫示例 · Wan 文生视频".into(),
            description: "Wan2.1 文生视频最小示例：832×480、81 帧，适合第一次跑通环境。".into(),
            version: "1.0.0".into(),
            author: "LightX2V Studio".into(),
            tags: vec!["文生视频".into(), "wan2.1".into(), "入门".into()],
            body: format!("# 橘猫示例 · Wan 文生视频\n\n用于验证 LightX2V 环境是否跑通的最小配方：任务 T2V、model_cls=wan2.1、832×480、81 帧（4n+1）、16:9。\n\n## 提示词建议\n\n- 主体 + 动作 + 环境 + 镜头/光线/色调，例如：`一只橘猫在阳光下的草地上打盹，电影感镜头，暖色调，浅景深`。\n- 负向提示词已填好通用质量词，可留空或按需精简。\n\n## 模型\n\n在「模型库」下载 `Wan2.1-T2V-1.3B`（轻量入门）或 `Wan2.1-T2V-14B`，下载后把它的目录选为 model_path。\n\n{}", body_common),
            recipe: Some(SkillRecipe {
                task: Some("t2v".into()),
                model_cls: Some("wan2.1".into()),
                config_json: Some("configs/wan/wan_t2v.json".into()),
                prompt: Some("一只橘猫在阳光下的草地上打盹，电影感镜头，暖色调，浅景深".into()),
                width: Some(832),
                height: Some(480),
                num_frames: Some(81),
                seed: Some(20261226),
                infer_steps: Some(0),
                aspect_ratio: Some("16:9".into()),
                output_name: Some("orange-cat-t2v.mp4".into()),
                use_prompt_enhancer: Some(false),
                ..Default::default()
            }),
        },
        SkillCreatePayload {
            id: "minimax-h3-t2av".into(),
            name: "minimax-h3-t2av".into(),
            title: "MiniMax-H3 文生音视频".into(),
            description: "MiniMax-H3（minimax_h3）文生音视频：24fps 带立体声，768P 横屏 960×544、124 帧。".into(),
            version: "1.0.0".into(),
            author: "LightX2V Studio".into(),
            tags: vec!["minimax-h3".into(), "t2av".into(), "音视频".into()],
            body: "# MiniMax-H3 文生音视频\n\nMiniMax-H3 是 33B 音视频生成模型：一次生成 24fps 视频 + 32kHz 立体声。本技能套用 `model_cls=minimax_h3`、`task=t2av`、`model-variant=fl2av`、`configs/minimax_h3/minimax_h3.json`、960×544、124 帧（17n+5）。\n\n## 提示词结构（官方示例格式）\n\n```\nintegrated_multimodal_description: [Shot 1] 画面描述（主体、动作、镜头、光线、风格）\noverall_soundscape: 环境声 / 动作声描述\nnon_diegetic_music: 配乐描述（没有就写 N/A）\n```\n\nMiniMax-H3 不支持 negative_prompt，界面已隐藏该输入框。\n\n## 参数与硬件\n\n- 分辨率需为 32 的倍数；帧数 22–362 且最好为 `17n+5`（124 / 141 …），超出会自动向上对齐。\n- 基础模型：在「模型库」下载 `MiniMax-H3`（HF: MiniMaxAI/MiniMax-H3，ModelScope: MiniMax/MiniMax-H3，体积很大，预留 ≥150 GB）。\n- 加速：下载 `MiniMax-H3 Turbo (LoRA)`（`lightx2v/Minimax-h3-Turbo`），把具体 `.safetensors` 添加到「LoRA 加速与风格」卡片，LoRA 模式选 merge / consumer，并把推理步数覆盖为 4 或 8（上游 2.4.0 起已把蒸馏配置合并为 LoRA 方式，统一使用 `configs/minimax_h3/minimax_h3.json` 基础配置）。\n- 首次运行前按官方文档生成 AdaLN cache（`tools/cache_minimax_h3_adaln/…`），否则会提示缺少缓存；显存建议 ≥ 24GB，或使用 block offload 配置。\n\n1. 在「技能」页点击「套用到生成页」，配方会自动填入任务、模型实现、config_json、提示词与参数。\n2. 在「生成工作台」把模型目录选为 MiniMax-H3 的目录，检查命令预览后点击「开始生成」。\n3. 若提示帧数对齐或缺少模型文件，按命令预览下方的提示修改即可。\n".to_string(),
            recipe: Some(SkillRecipe {
                task: Some("t2av".into()),
                model_cls: Some("minimax_h3".into()),
                model_variant: Some("fl2av".into()),
                config_json: Some("configs/minimax_h3/minimax_h3.json".into()),
                prompt: Some("integrated_multimodal_description: [Shot 1] A red fox trots through fresh snow at dawn, breath steaming in the cold air, cinematic tracking shot.\noverall_soundscape: Soft crunch of paws in snow, faint wind through bare branches.\nnon_diegetic_music: N/A".into()),
                width: Some(960),
                height: Some(544),
                num_frames: Some(124),
                seed: Some(42),
                aspect_ratio: Some("16:9".into()),
                output_name: Some("minimax-h3-t2av.mp4".into()),
                ..Default::default()
            }),
        },
        SkillCreatePayload {
            id: "minimax-h3-ref2av".into(),
            name: "minimax-h3-ref2av".into(),
            title: "MiniMax-H3 参考生音视频".into(),
            description: "用参考图片 / 视频 / 音频引导 MiniMax-H3（ref2av，model-variant=ref2av）生成带声音的视频。".into(),
            version: "1.0.0".into(),
            author: "LightX2V Studio".into(),
            tags: vec!["minimax-h3".into(), "ref2av".into(), "参考生成".into()],
            body: "# MiniMax-H3 参考生音视频\n\n使用 `task=ref2av`、`model-variant=ref2av`：参考线索（图片 / 视频 / 音频）由「输入素材」卡片传入，CLI 以列表形式传 `--image_path a b --video_path c --audio_path d`。\n\n## 使用步骤\n\n1. 套用本技能后，在「输入素材」的参考图片 / 参考视频 / 参考音频里每行填一个文件路径（可点「添加文件」多选，或直接拖入）。\n2. 至少提供一类参考素材；提示词里用 `<Picture 1>` 等指代参考图。\n3. ref2av 使用 `transformer_ref` 权重分区，config_json 与 LoRA 需与 ref2av 变体匹配：上游 2.4.0 已移除旧 distill 配置目录，统一使用 `configs/minimax_h3/minimax_h3.json`（可配合 `configs/minimax_h3/4090/minimax_h3_ref2av_4090d.json`），Turbo LoRA 在「LoRA 加速与风格」中添加并设置 lora_mode。\n\n1. 在「技能」页点击「套用到生成页」，配方会自动填入任务、模型实现、config_json、提示词与参数。\n2. 在「生成工作台」把模型目录选为 MiniMax-H3 的目录，填入参考素材，检查命令预览后点击「开始生成」。\n".to_string(),
            recipe: Some(SkillRecipe {
                task: Some("ref2av".into()),
                model_cls: Some("minimax_h3".into()),
                model_variant: Some("ref2av".into()),
                config_json: Some("configs/minimax_h3/minimax_h3.json".into()),
                prompt: Some("Animate the subject in <Picture 1>, preserving its appearance and setting. Natural motion and ambient sound, no music.".into()),
                width: Some(960),
                height: Some(544),
                num_frames: Some(124),
                seed: Some(42),
                aspect_ratio: Some("16:9".into()),
                output_name: Some("minimax-h3-ref2av.mp4".into()),
                ..Default::default()
            }),
        },
        SkillCreatePayload {
            id: "minimax-h3-singularity-v3".into(),
            name: "minimax-h3-singularity-v3".into(),
            title: "MiniMax-H3 Singularity V3（Ref2AV）".into(),
            description: "社区微调权重 DataifyResearch/Minimax-h3_Singularity_V3：仅 ref2av、29 步、无 LoRA；模型库下载 BF16 后可一键转换并生成 AdaLN 缓存。".into(),
            version: "1.1.2".into(),
            author: "LightX2V Studio".into(),
            tags: vec!["minimax-h3".into(), "singularity-v3".into(), "ref2av".into(), "社区权重".into()],
            body: "# MiniMax-H3 Singularity V3（Ref2AV）\n\nDataifyResearch 在 MiniMax-H3 基础上微调并融合 ref2va / fl2va 权重得到的社区模型（重点强化动作、电影感画质、多参考与音频参考），**只支持参考生音视频 `ref2av`**。软件启动时会从仓库在线获取对应的 29 步预设 `configs/minimax_h3/minimax_h3_singularity_v3.json`（`model_variant=ref2av`、`infer_steps=29`、`premerged_loras=[]`、`use_adaln_cache=true`），在线下载按 GitHub 优先、CNB 托底并校验 SHA-256，下载完成后自动写入引擎目录（上游 LightX2V `main` 尚未收录该文件，无需反复更新引擎）。\n\n## 文件怎么放（重要）\n\n1. **先准备原生 MiniMax-H3 目录**：模型库下载 `MiniMax-H3`（`MiniMaxAI/MiniMax-H3`），把它的目录（含 `transformer_ref/`、`vae`、文本编码器等）作为 `model_path`；Singularity V3 只替换 Ref2AV 的 DiT 权重，其余组件仍来自原生 H3 目录。\n2. **只下载 BF16 权重**：模型库点 `MiniMax-H3 Singularity V3 (Ref2AV)` 的「开始下载 / 复制命令」，命令已带 `--include \"Minimax-h3_Singularity_ref2va_v3_bf16.safetensors\"`，只把这一个 66.3 GB 文件下载到 `<原生 H3 目录>\\editing\\`（仓库里另有 int8 34 GB / pruned_int8 21 GB，是 ComfyUI 用的，LightX2V 预设不用；仓库总计约 121 GB，不要整仓拉取）。\n3. **一键转换并生成缓存（推荐，v1.2.0+）**：下载完成后回到「模型库」顶部「Singularity V3 一键准备」，点击「转换并生成缓存」。软件会自动把 BF16 转换为 LightX2V 原生格式（`editing/singularity_v3_bf16.safetensors`，metadata 带 `original=Minimax-h3_Singularity_ref2va_v3_bf16.safetensors` 与 `lora=[]`）、调用 `tools/cache_minimax_h3_adaln` 生成配套 AdaLN 缓存（`<原生 H3 目录>/adaln/`），完成后自动套用本技能预设，可直接生成；缓存按权重文件的绝对路径、大小、修改时间匹配，换权重后需重新转换。\n4. **手动方式（旧版/排障）**：`minimax_h3_singularity_v3.json` 由软件从在线预设清单下载并自动写入引擎目录；若提示尚未获取请检查网络后点击模型库「刷新清单」，若写入失败请确认 LightX2V 目录可写；缓存工具缺失时再在「引擎与运行环境」更新引擎。也可手动用 `configs/minimax_h3/minimax_h3_singularity_v3.json` 跑 `tools/cache_minimax_h3_adaln/run_cache_minimax_h3_adaln.sh`（直接从 HuggingFace 下的原始单文件不能直接当 `dit_original_ckpt` 用）。\n\n## 怎么跑\n\n1. 套用本技能：任务 `ref2av`、`model_cls=minimax_h3`、`model-variant=ref2av`、`config_json=configs/minimax_h3/minimax_h3_singularity_v3.json`、960×544、124 帧、29 步（由预设控制，界面「推理步数」保持 0 即不覆盖）。\n2. 把 `model_path` 选为**原生 MiniMax-H3 目录**（里面同时有 `editing/singularity_v3_bf16.safetensors` 与 `adaln/`）。\n3. 在「输入素材」填入参考图片 / 参考视频 / 参考音频（每行一个；提示词用 `<Picture 1>`、`<Video 1>`、`<Audio 1>` 指代），至少一类；提示词建议直写风格（写实 / 东亚写实 / 3D CG / 电影 CG），一镜到底写连续动作与运镜，多镜头按时间顺序分镜写。\n4. 检查命令预览后开始生成。无需、也不要再往「LoRA 加速与风格」加 LoRA（预设 `premerged_loras=[]`，加载 LoRA 会被 LightX2V 拒绝）。\n\n## 限制\n\n- 仅 `ref2av`（参考生音视频），t2av / i2av / l2av / fl2av 请换回 MiniMax-H3 原生权重与预设。\n- 需要新版 LightX2V（含 prepared weights 校验逻辑与 `tools/cache_minimax_h3_adaln` 缓存工具；预设文件由 LightX2V Studio 从仓库在线获取并自动写入），经典 CLI 不支持。\n- 权重许可：MiniMax-H3 社区许可协议（见原仓库 LICENSE / NOTICE），使用前请阅读；B站/YouTube 等展示请遵守作者说明。\n".to_string(),
            recipe: Some(SkillRecipe {
                task: Some("ref2av".into()),
                model_cls: Some("minimax_h3".into()),
                model_variant: Some("ref2av".into()),
                config_json: Some("configs/minimax_h3/minimax_h3_singularity_v3.json".into()),
                prompt: Some("A cinematic reference generation: <Subject 1> from <Picture 1> moves naturally in a realistic live-action style, with detailed motion, coherent lighting and matching ambient sound. No music.".into()),
                width: Some(960),
                height: Some(544),
                num_frames: Some(124),
                seed: Some(42),
                aspect_ratio: Some("16:9".into()),
                output_name: Some("singularity-v3-ref2av.mp4".into()),
                ..Default::default()
            }),
        },
        SkillCreatePayload {
            id: "qwen-image-poster".into(),
            name: "qwen-image-poster".into(),
            title: "Qwen-Image 竖版海报".into(),
            description: "Qwen-Image 文生图：9:16 竖版海报，输出 PNG。".into(),
            version: "1.0.0".into(),
            author: "LightX2V Studio".into(),
            tags: vec!["文生图".into(), "qwen-image".into(), "海报".into()],
            body: "# Qwen-Image 竖版海报\n\n任务 T2I、`model_cls=qwen_image`、9:16 竖版、输出 PNG。图像任务用画幅比例（aspect_ratio）而不是宽高像素，新版 CLI 传 `--aspect_ratio`，经典 CLI 写入覆盖配置。\n\n## 提示词建议\n\n- 先写用途与版式（「极简中国风茶饮海报」），再写主体、背景、留白与质感。\n- 需要文字时把文案放在中文引号里，例如：标题写「「山野一盏茶」」。\n\n1. 在「技能」页点击「套用到生成页」，配方会自动填入任务、模型实现、config_json、提示词与参数。\n2. 在「生成工作台」把模型目录选为 Qwen-Image 的目录，检查命令预览后点击「开始生成」。\n".to_string(),
            recipe: Some(SkillRecipe {
                task: Some("t2i".into()),
                model_cls: Some("qwen_image".into()),
                config_json: Some("configs/qwen_image/qwen_image_t2i_2512.json".into()),
                prompt: Some("一张极简风格的中国风茶饮海报，主体是一杯冒着热气的龙井茶，背景是淡雅的山水剪影，留白充足，排版干净，高级质感".into()),
                aspect_ratio: Some("9:16".into()),
                seed: Some(42),
                output_name: Some("tea-poster.png".into()),
                ..Default::default()
            }),
        },
    ]
}

fn write_skill_dir(dir: &Path, payload: &SkillCreatePayload) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let md = render_skill_md(
        &payload.name,
        &payload.title,
        &payload.description,
        if payload.version.trim().is_empty() { "1.0.0" } else { payload.version.trim() },
        if payload.author.trim().is_empty() { "u" } else { payload.author.trim() },
        &payload.tags,
        &payload.body,
    );
    fs::write(dir.join("SKILL.md"), md.as_bytes()).map_err(|e| format!("写入 SKILL.md 失败：{}", e))?;
    if let Some(recipe) = &payload.recipe {
        let json = serde_json::to_string_pretty(recipe).map_err(|e| format!("序列化 skill.json 失败：{}", e))?;
        fs::write(dir.join("skill.json"), json.as_bytes()).map_err(|e| format!("写入 skill.json 失败：{}", e))?;
    }
    Ok(())
}

fn version_parts(v: &str) -> Vec<u32> {
    v.trim().split('.').map(|s| s.trim().parse::<u32>().unwrap_or(0)).collect()
}

/// 仅当现有技能确认为 Studio 内置（author 匹配）且版本低于当前内置版本时视为旧内置技能。
fn builtin_skill_is_outdated(dir: &Path, payload: &SkillCreatePayload) -> bool {
    let Ok(text) = fs::read_to_string(dir.join("SKILL.md")) else {
        return false;
    };
    let (fm, _) = parse_skill_md(&text);
    let author = fm.get("author").map(|s| s.trim()).unwrap_or("");
    if author != payload.author.trim() {
        return false;
    }
    let current = fm.get("version").map(|s| s.trim()).unwrap_or("0.0.0");
    version_parts(current) < version_parts(&payload.version)
}

/// 把内置示例技能写入指定技能根目录：缺失则创建；旧版 Studio 内置技能自动升级；不覆盖用户修改的技能。
pub fn ensure_builtin_in(root: &Path) -> usize {
    let mut changed = 0usize;
    for payload in builtin_skills() {
        let dir = root.join(&payload.id);
        if dir.join("SKILL.md").is_file() {
            if builtin_skill_is_outdated(&dir, &payload) && write_skill_dir(&dir, &payload).is_ok() {
                changed += 1;
            }
            continue;
        }
        if write_skill_dir(&dir, &payload).is_ok() {
            changed += 1;
        }
    }
    changed
}

/// 首次运行把内置示例技能写入 `<数据目录>\skills`，并升级版本的 Studio 内置技能（不覆盖用户自建或修改过 author 的技能）。
pub fn ensure_builtin() -> usize {
    ensure_builtin_in(&constants::skills_dir())
}

// ============================ 对外操作 ============================

/// 列出所有技能：数据目录（user）+ LightX2V 项目目录\skills（project，可选）。
pub fn list_skills(lightx2v_dir: &str) -> Vec<SkillInfo> {
    ensure_builtin();
    let mut out: Vec<SkillInfo> = Vec::new();
    scan_root(&constants::skills_dir(), "user", &mut out);
    let lx = lightx2v_dir.trim();
    if !lx.is_empty() {
        let project_root = Path::new(lx).join("skills");
        if project_root.is_dir() {
            let mut proj = Vec::new();
            scan_root(&project_root, "project", &mut proj);
            for p in proj {
                if !out.iter().any(|s| s.id == p.id) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by(|a, b| {
        // 内置示例在前（按内置顺序），其余按标题
        let order = |id: &str| builtin_skills().iter().position(|b| b.id == id).map(|i| i as i64).unwrap_or(1000);
        order(&a.id).cmp(&order(&b.id)).then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    out
}

fn unique_id(root: &Path, base: &str) -> String {
    let mut candidate = base.to_string();
    let mut n = 2;
    while root.join(&candidate).exists() {
        candidate = format!("{}-{}", base, n);
        n += 1;
    }
    candidate
}

fn copy_skill_dir(src: &Path, dst: &Path, depth: usize) -> Result<(), String> {
    if depth > 4 {
        return Ok(());
    }
    fs::create_dir_all(dst).map_err(|e| format!("创建目录失败：{}", e))?;
    let rd = fs::read_dir(src).map_err(|e| format!("读取目录失败：{}", e))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            copy_skill_dir(&entry.path(), &dst.join(&name), depth + 1)?;
        } else if ft.is_file() {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if size > 8 * 1024 * 1024 {
                continue; // 技能目录不应带超大文件
            }
            fs::copy(entry.path(), dst.join(&name)).map_err(|e| format!("复制文件失败：{}", e))?;
        }
    }
    Ok(())
}

fn import_one_dir(src: &Path, root: &Path) -> Result<String, String> {
    let text = fs::read_to_string(src.join("SKILL.md")).map_err(|e| format!("读取 SKILL.md 失败：{}", e))?;
    let (fm, _) = parse_skill_md(&text);
    let folder = src.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let mut base = slugify(fm.get("name").map(|s| s.as_str()).unwrap_or(""));
    if base.is_empty() {
        base = slugify(&folder);
    }
    if !valid_skill_id(&base) {
        base = format!("skill-{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..6]);
    }
    let id = unique_id(root, &base);
    let dst = root.join(&id);
    copy_skill_dir(src, &dst, 0)?;
    Ok(id)
}

/// 导入技能：`path` 可以是一个技能目录（含 SKILL.md），也可以是其父目录（批量导入子目录）。
pub fn import_folder(path: &str) -> Result<ImportResult, String> {
    let root = constants::skills_dir();
    fs::create_dir_all(&root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let src = Path::new(path.trim());
    if !src.is_dir() {
        return Err(format!("目录不存在：{}", path));
    }
    let mut result = ImportResult::default();
    if src.join("SKILL.md").is_file() {
        match import_one_dir(src, &root) {
            Ok(id) => result.imported.push(id),
            Err(err) => result.skipped.push(format!("{}（{}）", src.display(), err)),
        }
        return Ok(result);
    }
    for entry in fs::read_dir(src).map_err(|e| format!("读取目录失败：{}", e))?.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let sub = entry.path();
        if !sub.join("SKILL.md").is_file() {
            continue;
        }
        match import_one_dir(&sub, &root) {
            Ok(id) => result.imported.push(id),
            Err(err) => result.skipped.push(format!("{}（{}）", sub.display(), err)),
        }
    }
    if result.imported.is_empty() && result.skipped.is_empty() {
        return Err("该目录下没有找到技能（需要包含 SKILL.md 的子目录）".to_string());
    }
    Ok(result)
}

/// 导入 `.skill.json` 导出包。
pub fn import_file(path: &str) -> Result<SkillInfo, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("读取文件失败：{}", e))?;
    let bundle: ExportBundle = serde_json::from_str(&text).map_err(|e| format!("不是有效的技能导出文件（.skill.json）：{}", e))?;
    if bundle.kind != "lightx2v-studio-skill" {
        return Err("不是 LightX2V Studio 技能导出文件（kind 字段不匹配）".to_string());
    }
    let (fm, body) = parse_skill_md(&bundle.skill_md);
    let root = constants::skills_dir();
    fs::create_dir_all(&root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let mut base = slugify(fm.get("name").map(|s| s.as_str()).unwrap_or(""));
    if base.is_empty() {
        base = "imported-skill".to_string();
    }
    let id = unique_id(&root, &base);
    let payload = SkillCreatePayload {
        id: id.clone(),
        name: if fm.get("name").map(|s| !s.trim().is_empty()).unwrap_or(false) { fm.get("name").cloned().unwrap_or_default() } else { id.clone() },
        title: fm.get("title").cloned().unwrap_or_default(),
        description: fm.get("description").cloned().unwrap_or_default(),
        version: fm.get("version").cloned().unwrap_or_else(|| "1.0.0".into()),
        author: fm.get("author").cloned().unwrap_or_default(),
        tags: split_tags(fm.get("tags").map(|s| s.as_str()).unwrap_or("")),
        body,
        recipe: bundle.recipe,
    };
    let dir = root.join(&id);
    write_skill_dir(&dir, &payload)?;
    read_skill_dir(&dir, "user").ok_or_else(|| "导入后读取技能失败".to_string())
}

/// 新建技能（写入 `<数据目录>\skills\<id>`）。
pub fn create_skill(payload: SkillCreatePayload) -> Result<SkillInfo, String> {
    let root = constants::skills_dir();
    fs::create_dir_all(&root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let id = payload.id.trim().to_lowercase();
    if !valid_skill_id(&id) {
        return Err("技能标识只能包含小写字母、数字、- 与 _，长度 2–48（例如 my-poster-skill）".to_string());
    }
    if payload.title.trim().is_empty() && payload.name.trim().is_empty() {
        return Err("请填写技能名称".to_string());
    }
    let dir = root.join(&id);
    if dir.exists() {
        return Err(format!("已存在同名技能：{}，请更换标识", id));
    }
    let mut p = payload;
    p.id = id.clone();
    if p.name.trim().is_empty() {
        p.name = id.clone();
    }
    if p.description.trim().is_empty() {
        return Err("请填写技能描述（用于卡片上的一句话说明）".to_string());
    }
    if p.body.trim().is_empty() {
        p.body = format!("# {}\n\n{}\n", if p.title.trim().is_empty() { &p.name } else { p.title.trim() }, p.description.trim());
    }
    write_skill_dir(&dir, &p)?;
    read_skill_dir(&dir, "user").ok_or_else(|| "创建后读取技能失败".to_string())
}

fn find_user_skill_dir(id: &str) -> Result<PathBuf, String> {
    if !valid_skill_id(id) {
        return Err("非法的技能标识".to_string());
    }
    let dir = constants::skills_dir().join(id);
    if dir.join("SKILL.md").is_file() {
        Ok(dir)
    } else {
        Err(format!("未在数据目录找到技能：{}（LightX2V 项目目录里的技能为只读）", id))
    }
}

/// 删除用户目录里的技能（内置示例也可删除，不会自动重建）。
pub fn delete_skill(id: &str) -> Result<(), String> {
    let dir = find_user_skill_dir(id)?;
    fs::remove_dir_all(&dir).map_err(|e| format!("删除技能失败：{}", e))
}

/// 导出技能为 `.skill.json` 单文件（含 SKILL.md 原文与配方）。
pub fn export_skill(id: &str, dest: &str, lightx2v_dir: &str) -> Result<(), String> {
    let list = list_skills(lightx2v_dir);
    let skill = list.into_iter().find(|s| s.id == id).ok_or_else(|| format!("技能不存在：{}", id))?;
    let md_path = Path::new(&skill.dir).join("SKILL.md");
    let skill_md = fs::read_to_string(&md_path).map_err(|e| format!("读取 SKILL.md 失败：{}", e))?;
    let bundle = ExportBundle {
        kind: "lightx2v-studio-skill".to_string(),
        format_version: 1,
        skill_md,
        recipe: skill.recipe.clone(),
    };
    let json = serde_json::to_string_pretty(&bundle).map_err(|e| format!("序列化失败：{}", e))?;
    let dest_path = Path::new(dest.trim());
    if dest.trim().is_empty() {
        return Err("导出路径为空".to_string());
    }
    if let Some(parent) = dest_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(dest_path, json.as_bytes()).map_err(|e| format!("写入导出文件失败：{}", e))?;
    Ok(())
}

/// 根据当前生成页参数生成一份技能说明正文草稿（新建技能时前端默认填入）。
pub fn draft_body(title: &str, description: &str, task: &str, model_cls: &str, config: &str) -> String {
    format!(
        "# {}\n\n{}\n\n## 配方要点\n\n- 任务：`{}`\n- 模型实现：`{}`\n- 配置文件：`{}`\n\n## 使用方式\n\n1. 在「技能」页点击「套用到生成页」。\n2. 在「生成工作台」确认模型目录与提示词，检查命令预览后点击「开始生成」。\n",
        title.trim(),
        description.trim(),
        task,
        model_cls,
        config
    )
}


// ============================ 2.5.3 从链接 / ZIP 安装技能 ============================

use std::io::Read;

const MAX_SKILL_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SKILL_ZIP_FILES: usize = 2000;
const MAX_SKILL_ZIP_BYTES: u64 = 96 * 1024 * 1024;
const MAX_SKILL_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;

fn is_junk_zip_entry(name: &str) -> bool {
    name.split('/').any(|c| c.is_empty() || c == "__MACOSX" || c.starts_with('.'))
}

/// 找出 ZIP 里的技能根目录：包含 SKILL.md 的目录；如果某个根目录已经包含另一个 SKILL.md（作为资源子文件），只保留最外层。
pub fn find_skill_roots(names: &[String]) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    for n in names {
        let parts: Vec<&str> = n.split('/').collect();
        if parts.is_empty() || !parts.last().map(|x| x.eq_ignore_ascii_case("SKILL.md")).unwrap_or(false) {
            continue;
        }
        let root = parts[..parts.len() - 1].join("/");
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots.sort_by(|a, b| {
        let da = a.split('/').filter(|x| !x.is_empty()).count();
        let db = b.split('/').filter(|x| !x.is_empty()).count();
        da.cmp(&db).then_with(|| a.cmp(b))
    });
    let mut selected: Vec<String> = Vec::new();
    for r in roots {
        let nested = selected.iter().any(|s| s.is_empty() || r == *s || r.starts_with(&format!("{}/", s)));
        if !nested {
            selected.push(r);
        }
    }
    selected
}

fn safe_skill_rel_path(rel: &str) -> Option<Vec<String>> {
    let mut comps: Vec<String> = Vec::new();
    for c in rel.split('/') {
        if c.is_empty() || c == "." {
            continue;
        }
        if c == ".." || c.contains(':') || c.contains('\\') {
            return None;
        }
        comps.push(c.to_string());
        if comps.len() > 12 {
            return None;
        }
    }
    if comps.is_empty() { None } else { Some(comps) }
}

fn zip_id_base(md_text: &str, fallback_folder: &str) -> String {
    let (fm, _) = parse_skill_md(md_text);
    let mut base = slugify(fm.get("name").map(|s| s.as_str()).unwrap_or(""));
    if base.is_empty() {
        base = slugify(fallback_folder);
    }
    if !valid_skill_id(&base) {
        base = format!("skill-{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..6]);
    }
    base
}

fn write_zip_skill(
    archive: &mut zip::ZipArchive<fs::File>,
    entries: &[(String, usize)],
    root: &str,
    skills_root: &Path,
) -> Result<String, String> {
    let prefix = if root.is_empty() { String::new() } else { format!("{}/", root) };
    let md = entries
        .iter()
        .find(|(n, _)| {
            if let Some(rel) = n.strip_prefix(&prefix) {
                rel.eq_ignore_ascii_case("SKILL.md")
            } else {
                false
            }
        })
        .ok_or_else(|| "缺少 SKILL.md".to_string())?;
    let mut md_bytes: Vec<u8> = Vec::new();
    {
        let mut f = archive.by_index(md.1).map_err(|e| format!("读取 SKILL.md 失败：{}", e))?;
        f.read_to_end(&mut md_bytes).map_err(|e| format!("读取 SKILL.md 失败：{}", e))?;
    }
    let md_text = String::from_utf8_lossy(&md_bytes).to_string();
    if parse_skill_md(&md_text).0.is_empty() && parse_skill_md(&md_text).1.trim().is_empty() {
        return Err("SKILL.md 内容为空".to_string());
    }
    let fallback = root.rsplit('/').next().unwrap_or("").trim();
    let base = zip_id_base(&md_text, if root.is_empty() { "imported-skill" } else { fallback });
    let id = unique_id(skills_root, &base);
    let dst = skills_root.join(&id);
    let write_result = (|| -> Result<(), String> {
        fs::create_dir_all(&dst).map_err(|e| format!("创建技能目录失败：{}", e))?;
        for (name, idx) in entries {
            let Some(rel) = name.strip_prefix(&prefix) else { continue };
            let Some(parts) = safe_skill_rel_path(rel) else { continue };
            let mut data: Vec<u8> = Vec::new();
            {
                let mut f = archive.by_index(*idx).map_err(|e| format!("读取 ZIP 条目失败：{}", e))?;
                f.read_to_end(&mut data).map_err(|e| format!("读取 ZIP 条目失败：{}", e))?;
            }
            let mut dest = dst.clone();
            for part in &parts {
                dest.push(part);
            }
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{}", e))?;
            }
            fs::write(&dest, &data).map_err(|e| format!("写入技能文件失败：{}", e))?;
        }
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_dir_all(&dst);
        return Err(err);
    }
    Ok(id)
}

fn import_zip_to(path: &str, skills_root: &Path) -> Result<ImportResult, String> {
    let src = Path::new(path.trim());
    if !src.is_file() {
        return Err(format!("ZIP 文件不存在：{}", path));
    }
    fs::create_dir_all(skills_root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let file = fs::File::open(src).map_err(|e| format!("打开 ZIP 失败：{}", e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("不是有效的 ZIP 压缩包：{}", e))?;
    let mut entries: Vec<(String, usize)> = Vec::new();
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let f = archive.by_index(i).map_err(|e| format!("读取 ZIP 失败：{}", e))?;
        if f.is_dir() {
            continue;
        }
        let Some(enclosed) = f.enclosed_name() else { continue };
        let name = enclosed.to_string_lossy().replace('\\', "/");
        if is_junk_zip_entry(&name) {
            continue;
        }
        if f.size() > MAX_SKILL_FILE_BYTES {
            return Err(format!("ZIP 内单个文件超过 8MB，已拒绝导入：{}", name));
        }
        total += f.size();
        if entries.len() >= MAX_SKILL_ZIP_FILES || total > MAX_SKILL_ZIP_BYTES {
            return Err("ZIP 内容过多（超过 2000 个文件或解压后超过 96MB），已拒绝导入".to_string());
        }
        entries.push((name, i));
    }
    let names: Vec<String> = entries.iter().map(|(n, _)| n.clone()).collect();
    let roots = find_skill_roots(&names);
    if roots.is_empty() {
        return Err("ZIP 中没有找到技能：需要包含 SKILL.md（可位于压缩包根目录、技能文件夹内，或 skills/<名称>/SKILL.md）".to_string());
    }
    let mut result = ImportResult::default();
    for root in roots {
        match write_zip_skill(&mut archive, &entries, &root, skills_root) {
            Ok(id) => result.imported.push(id),
            Err(err) => {
                let label = if root.is_empty() { "压缩包根目录".to_string() } else { root };
                result.skipped.push(format!("{}（{}）", label, err));
            }
        }
    }
    if result.imported.is_empty() && result.skipped.is_empty() {
        return Err("ZIP 中没有可导入的技能".to_string());
    }
    Ok(result)
}

/// 从本地 ZIP 压缩包安装技能（支持根目录单技能、单个技能目录、或包含多个 SKILL.md 的集合包）。
pub fn import_zip(path: &str) -> Result<ImportResult, String> {
    import_zip_to(path, &constants::skills_dir())
}

fn install_markdown_to(text: &str, skills_root: &Path) -> Result<String, String> {
    let clean = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if clean.trim().is_empty() {
        return Err("SKILL.md 内容为空".to_string());
    }
    let (fm, body) = parse_skill_md(&clean);
    if fm.is_empty() && body.trim().is_empty() {
        return Err("SKILL.md 内容为空".to_string());
    }
    fs::create_dir_all(skills_root).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let mut base = slugify(fm.get("name").map(|s| s.as_str()).unwrap_or(""));
    if base.is_empty() || !valid_skill_id(&base) {
        base = format!("skill-{}", &uuid::Uuid::new_v4().to_string().replace('-', "")[..6]);
    }
    let id = unique_id(skills_root, &base);
    let dir = skills_root.join(&id);
    fs::create_dir_all(&dir).map_err(|e| format!("创建技能目录失败：{}", e))?;
    let full = if fm.is_empty() {
        format!("---\nname: {}\ndescription: 从链接安装的技能\n---\n\n{}\n", id, clean.trim())
    } else if clean.ends_with('\n') {
        clean.clone()
    } else {
        format!("{}\n", clean)
    };
    fs::write(dir.join("SKILL.md"), full.as_bytes()).map_err(|e| format!("写入 SKILL.md 失败：{}", e))?;
    Ok(id)
}

/// 规范化技能链接：GitHub 仓库根链接转 archive/HEAD.zip；blob 文件链接转 raw；其余 http(s) 原样使用。
pub fn normalize_skill_url(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("请输入技能链接".to_string());
    }
    let with_scheme = if raw.starts_with("github.com/") || raw.starts_with("www.github.com/") {
        format!("https://{}", raw)
    } else {
        raw.to_string()
    };
    let Some((scheme, rest)) = with_scheme.split_once("://") else {
        return Err("仅支持 http(s) 链接（例如 https://github.com/owner/repo 或 https://…/skill.zip）".to_string());
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err("仅支持 http(s) 链接（例如 https://github.com/owner/repo 或 https://…/skill.zip）".to_string());
    }
    let clean = rest.split('#').next().unwrap_or(rest);
    let clean_no_query = clean.split('?').next().unwrap_or(clean);
    let host = clean_no_query.split('/').next().unwrap_or("").to_lowercase();
    if host == "github.com" || host == "www.github.com" {
        let lower = clean_no_query.to_lowercase();
        if !lower.contains("/archive/") && !lower.contains("/releases/") && !lower.contains("/raw/") {
            let path = &clean_no_query[host.len()..];
            let segs: Vec<&str> = path.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() == 2 {
                let repo = segs[1].trim_end_matches(".git");
                if !repo.is_empty() {
                    return Ok(format!("https://github.com/{}/{}/archive/HEAD.zip", segs[0], repo));
                }
            } else if segs.len() >= 5 && segs[2].eq_ignore_ascii_case("blob") {
                return Ok(format!(
                    "https://raw.githubusercontent.com/{}/{}/{}",
                    segs[0], segs[1], segs[3..].join("/")
                ));
            }
        }
    }
    Ok(with_scheme)
}

/// 2.6.0：链接下载的稳定分片文件键（FNV-1a 64，跨进程稳定），用于失败 / 退出后断点续传。
pub(crate) fn url_download_key(url: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in url.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

/// 从 http(s) 链接安装技能：支持 GitHub 仓库链接、ZIP 压缩包直链、raw SKILL.md、.skill.json 导出文件直链。
/// 2.6.0：下载到 `<数据目录>/downloads/skills/<url-key>.part`，curl `-C -` 断点续传；
/// 网络中断或应用退出后，再次从同一链接安装会从已下载字节继续。
pub fn install_from_url(input: &str) -> Result<ImportResult, String> {
    let url = normalize_skill_url(input)?;
    let partial_dir = constants::data_dir().join("downloads").join("skills");
    let _ = fs::create_dir_all(&partial_dir);
    let part = partial_dir.join(format!("{}.part", url_download_key(&url)));
    let part_str = part.to_string_lossy().to_string();
    let tmp_dir = std::env::temp_dir().join(format!("lx2v-skill-dl-{}", uuid::Uuid::new_v4()));
    if let Err(e) = fs::create_dir_all(&tmp_dir) {
        return Err(format!("创建下载临时目录失败：{}", e));
    }
    let dest = tmp_dir.join("download.bin");
    let dest_str = dest.to_string_lossy().to_string();
    let result = (|| -> Result<ImportResult, String> {
        let out = std::process::Command::new("curl.exe")
            .args([
                "-L", "--fail", "--silent", "--show-error",
                "--retry", "3", "--retry-delay", "2",
                "--connect-timeout", "15", "--max-time", "600",
                "-C", "-",
                "-A", concat!("LightX2V-Studio/", env!("CARGO_PKG_VERSION")),
                "-o", &part_str, &url,
            ])
            .output()
            .map_err(|e| format!("无法运行 curl.exe 下载技能：{}", e))?;
        let code = out.status.code();
        let have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let complete_hint = (code == Some(22) || code == Some(33)) && have > 0;
        if !out.status.success() && !complete_hint {
            let err = String::from_utf8_lossy(&out.stderr).trim().chars().take(300).collect::<String>();
            let why = if err.is_empty() { format!("curl 退出码 {:?}", code) } else { err };
            return Err(format!(
                "下载技能失败：{}（已下载 {:.1} MB 已保留，再次点击「从链接安装」将从断点续传）",
                why,
                have as f64 / 1048576.0
            ));
        }
        if have == 0 {
            return Err("下载内容为空".to_string());
        }
        if have > MAX_SKILL_DOWNLOAD_BYTES {
            let _ = fs::remove_file(&part);
            return Err("下载文件超过 64MB，已拒绝安装技能".to_string());
        }
        fs::copy(&part, &dest).map_err(|e| format!("读取下载文件失败：{}", e))?;
        let bytes = fs::read(&dest).map_err(|e| format!("读取下载文件失败：{}", e))?;
        if bytes.starts_with(&[0x50, 0x4b, 0x03, 0x04]) || bytes.starts_with(&[0x50, 0x4b, 0x05, 0x06]) {
            return import_zip_to(&dest_str, &constants::skills_dir());
        }
        let url_path = url.split('?').next().unwrap_or(&url).split('#').next().unwrap_or(&url).to_lowercase();
        if bytes.iter().take(64).any(|b| *b == b'{') {
            let text = String::from_utf8_lossy(&bytes);
            if text.contains("\"lightx2v-studio-skill\"") {
                let s = import_file(&dest_str)?;
                return Ok(ImportResult { imported: vec![s.id], skipped: Vec::new() });
            }
        }
        if url_path.ends_with(".md") || url_path.contains("skill.md") {
            let text = String::from_utf8(bytes).map_err(|_| "链接内容不是有效的 UTF-8 文本（SKILL.md）".to_string())?;
            let id = install_markdown_to(&text, &constants::skills_dir())?;
            return Ok(ImportResult { imported: vec![id], skipped: Vec::new() });
        }
        Err("无法识别链接内容：支持 GitHub 仓库链接、ZIP 压缩包直链、raw SKILL.md 或 .skill.json 导出文件".to_string())
    })();
    // 成功或内容本身不可识别：清理分片；仅网络失败保留分片供断点续传
    let keep_partial = match &result {
        Ok(_) => false,
        Err(e) => !(e.contains("无法识别") || e.contains("超过 64MB")),
    };
    if !keep_partial {
        let _ = fs::remove_file(&part);
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_and_id_rules() {
        assert_eq!(slugify("My Poster Skill!"), "my-poster-skill");
        assert_eq!(slugify("  wan2.2 turbo  "), "wan22-turbo");
        assert_eq!(slugify("中文名称"), "");
        assert!(valid_skill_id("wan-t2v-quick"));
        assert!(valid_skill_id("a1"));
        assert!(!valid_skill_id("A-Bad"));
        assert!(!valid_skill_id("../evil"));
        assert!(!valid_skill_id("x"));
        assert!(!valid_skill_id("has space"));
    }

    #[test]
    fn frontmatter_roundtrip() {
        let md = render_skill_md(
            "demo-skill",
            "演示技能：海报",
            "生成一张海报",
            "1.2.0",
            "tester",
            &["文生图".to_string(), "poster".to_string()],
            "# 正文\n\n步骤说明",
        );
        let (fm, body) = parse_skill_md(&md);
        assert_eq!(fm.get("name").unwrap(), "demo-skill");
        assert_eq!(fm.get("title").unwrap(), "演示技能：海报");
        assert_eq!(fm.get("description").unwrap(), "生成一张海报");
        assert_eq!(fm.get("version").unwrap(), "1.2.0");
        assert_eq!(fm.get("author").unwrap(), "tester");
        assert_eq!(split_tags(fm.get("tags").unwrap()), vec!["文生图".to_string(), "poster".to_string()]);
        // 常见 YAML 内联数组写法也能解析
        assert_eq!(split_tags("[\"导入\", \"测试\"]"), vec!["导入".to_string(), "测试".to_string()]);
        assert_eq!(split_tags("['a', 'b', c]"), vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        assert!(body.starts_with("# 正文"));
        assert!(body.contains("步骤说明"));
        // 无 frontmatter 的文本也能解析为纯正文
        let (fm2, body2) = parse_skill_md("# 只有正文\n内容");
        assert!(fm2.is_empty());
        assert!(body2.starts_with("# 只有正文"));
    }

    #[test]
    fn recipe_optional_fields_serialize() {
        let r = SkillRecipe {
            task: Some("t2av".into()),
            model_cls: Some("minimax_h3".into()),
            loras: Some(vec![LoraConfig { path: "D:/a.safetensors".into(), strength: 0.9, alpha: Some(128) }]),
            ..Default::default()
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"task\":\"t2av\""), "{}", json);
        assert!(json.contains("\"loras\""), "{}", json);
        assert!(!json.contains("negativePrompt"), "未设置的字段不应序列化：{}", json);
        let back: SkillRecipe = serde_json::from_str(&json).unwrap();
        assert_eq!(back.task.as_deref(), Some("t2av"));
        assert_eq!(back.loras.unwrap()[0].alpha, Some(128));
        assert!(back.prompt.is_none());
    }

    #[test]
    fn skill_dir_read_and_scan() {
        let root = std::env::temp_dir().join(format!("lx2v-skills-test-{}", uuid::Uuid::new_v4()));
        let dir = root.join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            "---\nname: demo\ntitle: 演示\ndescription: 一句话\ntags: a, b\n---\n\n# 正文",
        )
        .unwrap();
        fs::write(dir.join("skill.json"), r#"{"task":"t2v","width":832,"loraMode":"consumer"}"#).unwrap();
        // 无 SKILL.md 的目录被忽略
        fs::create_dir_all(root.join("not-a-skill")).unwrap();
        let mut out = Vec::new();
        scan_root(&root, "user", &mut out);
        assert_eq!(out.len(), 1);
        let s = &out[0];
        assert_eq!(s.id, "demo");
        assert_eq!(s.title, "演示");
        assert_eq!(s.description, "一句话");
        assert_eq!(s.tags, vec!["a".to_string(), "b".to_string()]);
        assert!(s.has_recipe);
        assert_eq!(s.recipe.as_ref().unwrap().width, Some(832));
        assert_eq!(s.recipe.as_ref().unwrap().lora_mode.as_deref(), Some("consumer"));
        assert!(s.body.contains("# 正文"));
        assert_eq!(s.source, "user");
        // 损坏的 skill.json 不致命，仅记录 error
        fs::write(dir.join("skill.json"), "{bad").unwrap();
        let mut out2 = Vec::new();
        scan_root(&root, "user", &mut out2);
        assert!(!out2[0].has_recipe);
        assert!(out2[0].error.contains("skill.json 解析失败"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_builtin_upgrades_old_builtin_and_keeps_user_skills() {
        let root = std::env::temp_dir().join(format!("lxv_skill_upgrade_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // 首次运行创建全部内置技能
        assert_eq!(ensure_builtin_in(&root), builtin_skills().len());
        let sv3_dir = root.join("minimax-h3-singularity-v3");
        // 模拟旧版 Studio 内置技能
        let old_md = render_skill_md("minimax-h3-singularity-v3", "旧标题", "旧描述", "1.1.0", "LightX2V Studio", &[], "OLD BODY");
        fs::write(sv3_dir.join("SKILL.md"), old_md.as_bytes()).unwrap();
        // 模拟用户自建同名技能（author 不同、版本更低）
        let custom_dir = root.join("minimax-h3-t2av");
        let custom_md = render_skill_md("minimax-h3-t2av", "我的自定义", "自定义描述", "0.1.0", "u", &[], "CUSTOM BODY");
        fs::write(custom_dir.join("SKILL.md"), custom_md.as_bytes()).unwrap();
        assert_eq!(ensure_builtin_in(&root), 1);
        let updated = fs::read_to_string(sv3_dir.join("SKILL.md")).unwrap();
        assert!(updated.contains("version: 1.1.2"));
        assert!(updated.contains("启动时会从仓库在线获取"));
        assert!(!updated.contains("OLD BODY"));
        let custom = fs::read_to_string(custom_dir.join("SKILL.md")).unwrap();
        assert!(custom.contains("CUSTOM BODY"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn builtin_payloads_are_valid() {
        let list = builtin_skills();
        assert_eq!(list.len(), 5);
        for b in &list {
            assert!(valid_skill_id(&b.id), "bad builtin id {}", b.id);
            assert!(!b.title.is_empty());
            assert!(!b.description.is_empty());
            assert!(b.recipe.is_some(), "builtin {} should have a recipe", b.id);
            let md = render_skill_md(&b.name, &b.title, &b.description, &b.version, &b.author, &b.tags, &b.body);
            let (fm, body) = parse_skill_md(&md);
            assert_eq!(fm.get("title").unwrap(), &b.title);
            assert!(!body.is_empty());
        }
        let h3 = list.iter().find(|b| b.id == "minimax-h3-t2av").unwrap();
        let r = h3.recipe.as_ref().unwrap();
        assert_eq!(r.model_cls.as_deref(), Some("minimax_h3"));
        assert_eq!(r.task.as_deref(), Some("t2av"));
        assert_eq!(r.model_variant.as_deref(), Some("fl2av"));
        assert_eq!(r.width, Some(960));
        assert_eq!(r.num_frames, Some(124));
        let ref2 = list.iter().find(|b| b.id == "minimax-h3-ref2av").unwrap();
        assert_eq!(ref2.recipe.as_ref().unwrap().task.as_deref(), Some("ref2av"));
        assert_eq!(ref2.recipe.as_ref().unwrap().model_variant.as_deref(), Some("ref2av"));
        let sv3 = list.iter().find(|b| b.id == "minimax-h3-singularity-v3").unwrap();
        let sr = sv3.recipe.as_ref().unwrap();
        assert_eq!(sr.task.as_deref(), Some("ref2av"));
        assert_eq!(sr.model_cls.as_deref(), Some("minimax_h3"));
        assert_eq!(sr.model_variant.as_deref(), Some("ref2av"));
        assert_eq!(sr.config_json.as_deref(), Some("configs/minimax_h3/minimax_h3_singularity_v3.json"));
        assert!(sr.loras.is_none());
        assert_eq!(sr.infer_steps, None);
        assert!(sv3.body.contains("singularity_v3_bf16.safetensors") && sv3.body.contains("AdaLN"));
    }

    #[test]
    fn draft_body_contains_fields() {
        let b = draft_body("我的技能", "用于测试", "t2v", "wan2.1", "configs/wan/wan_t2v.json");
        assert!(b.contains("我的技能") && b.contains("t2v") && b.contains("wan2.1") && b.contains("configs/wan/wan_t2v.json"));
    }

    #[test]
    fn url_normalization_rules() {
        assert_eq!(normalize_skill_url("https://github.com/acme/my-skill/").unwrap(), "https://github.com/acme/my-skill/archive/HEAD.zip");
        assert_eq!(normalize_skill_url("https://github.com/acme/my-skill.git").unwrap(), "https://github.com/acme/my-skill/archive/HEAD.zip");
        assert_eq!(normalize_skill_url("https://github.com/acme/skills/blob/main/skills/poster/SKILL.md").unwrap(), "https://raw.githubusercontent.com/acme/skills/main/skills/poster/SKILL.md");
        assert_eq!(normalize_skill_url("https://example.com/path/skill.zip?download=1").unwrap(), "https://example.com/path/skill.zip?download=1");
        assert!(normalize_skill_url("file:///C:/secret.zip").is_err());
        assert!(normalize_skill_url("ftp://example.com/skill.zip").is_err());
        assert!(normalize_skill_url("   ").is_err());
    }

    #[test]
    fn zip_roots_prefer_outermost_skill_dirs() {
        let names: Vec<String> = vec![
            "repo-main/README.md",
            "repo-main/skills/alpha/SKILL.md",
            "repo-main/skills/alpha/assets/a.txt",
            "repo-main/skills/beta/SKILL.md",
            "repo-main/skills/beta/examples/SKILL.md",
            "repo-main/skills/beta/skill.json",
        ].into_iter().map(String::from).collect();
        let roots = find_skill_roots(&names);
        assert_eq!(roots, vec!["repo-main/skills/alpha".to_string(), "repo-main/skills/beta".to_string()]);
        let single: Vec<String> = vec!["SKILL.md".into(), "docs/x.md".into(), "nested/SKILL.md".into()];
        assert_eq!(find_skill_roots(&single), vec!["".to_string()]);
    }

    fn make_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::{Cursor, Write};
        let cursor = Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(cursor);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            zw.write_all(data).unwrap();
        }
        let cursor = zw.finish().unwrap();
        fs::write(path, cursor.into_inner()).unwrap();
    }

    #[test]
    fn zip_import_multiple_skills_and_recipe() {
        let base = std::env::temp_dir().join(format!("lx2v-skills-zip-{}", uuid::Uuid::new_v4()));
        let root = base.join("skills-root");
        fs::create_dir_all(&base).unwrap();
        let zpath = base.join("pack.zip");
        let md_a = "---\nname: alpha-skill\ntitle: Alpha 技能\ndescription: 第一\n---\n\n# Alpha 正文";
        let md_b = "---\nname: beta\ntitle: Beta 技能\ndescription: 第二\nversion: 2.0.0\n---\n\n# Beta 正文";
        let recipe = r#"{"task":"t2v","modelCls":"wan2.1","width":832}"#;
        make_test_zip(&zpath, &[
            ("__MACOSX/._alpha", b"junk"),
            ("repo-main/README.md", b"readme"),
            ("repo-main/skills/alpha/SKILL.md", md_a.as_bytes()),
            ("repo-main/skills/alpha/assets/note.txt", b"asset"),
            ("repo-main/skills/beta/SKILL.md", md_b.as_bytes()),
            ("repo-main/skills/beta/skill.json", recipe.as_bytes()),
            ("repo-main/skills/beta/examples/inner/SKILL.md", b"---\nname: inner\n---\n"),
        ]);
        let res = import_zip_to(zpath.to_str().unwrap(), &root).unwrap();
        assert_eq!(res.imported, vec!["alpha-skill".to_string(), "beta".to_string()]);
        assert!(res.skipped.is_empty(), "{:?}", res.skipped);
        let a = read_skill_dir(&root.join("alpha-skill"), "user").unwrap();
        assert_eq!(a.title, "Alpha 技能");
        assert!(a.body.contains("# Alpha 正文"));
        assert!(root.join("alpha-skill/assets/note.txt").is_file());
        let b = read_skill_dir(&root.join("beta"), "user").unwrap();
        assert!(b.has_recipe);
        assert_eq!(b.recipe.as_ref().unwrap().width, Some(832));
        assert_eq!(b.version, "2.0.0");
        // inner 属于 beta 的资源，不会被当成独立技能
        assert!(!root.join("inner").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn zip_import_root_skill_and_markdown_and_errors() {
        let base = std::env::temp_dir().join(format!("lx2v-skills-zip2-{}", uuid::Uuid::new_v4()));
        let root = base.join("skills-root");
        fs::create_dir_all(&base).unwrap();
        let z1 = base.join("single.zip");
        make_test_zip(&z1, &[
            ("SKILL.md", b"---\nname: poster\nid: poster\ntitle: \xe6\xb5\xb7\xe6\x8a\xa5\n---\n\n# body"),
            ("scripts/run.py", b"print(1)"),
        ]);
        let res = import_zip_to(z1.to_str().unwrap(), &root).unwrap();
        assert_eq!(res.imported, vec!["poster".to_string()]);
        assert!(root.join("poster/scripts/run.py").is_file());
        // duplicate -> unique suffix
        let res2 = import_zip_to(z1.to_str().unwrap(), &root).unwrap();
        assert_eq!(res2.imported, vec!["poster-2".to_string()]);
        // raw markdown
        let id = install_markdown_to("---\nname: from-link\ndescription: x\n---\n\n# Link", &root).unwrap();
        assert_eq!(id, "from-link");
        assert!(root.join("from-link/SKILL.md").is_file());
        // no frontmatter still installs with generated frontmatter
        let id2 = install_markdown_to("# Just markdown\nbody", &root).unwrap();
        assert!(valid_skill_id(&id2));
        assert!(read_skill_dir(&root.join(&id2), "user").is_some());
        // zip without SKILL.md errors
        let z2 = base.join("empty.zip");
        make_test_zip(&z2, &[("readme.txt", b"no skill here")]);
        let err = import_zip_to(z2.to_str().unwrap(), &root).unwrap_err();
        assert!(err.contains("没有找到技能"), "{}", err);
        // corrupt zip errors
        let z3 = base.join("bad.zip");
        fs::write(&z3, b"not a zip").unwrap();
        assert!(import_zip_to(z3.to_str().unwrap(), &root).is_err());
        let _ = fs::remove_dir_all(&base);
    }

}