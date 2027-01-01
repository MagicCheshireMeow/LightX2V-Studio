use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::backend;
use crate::constants;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    pub version: u32,
    pub env: EnvConfig,
    pub ui: UiConfig,
    pub generate: GeneratePrefs,
    pub install: InstallPrefs,
    /// 2.0：资产中心（参考素材 / 提示词 / 作品收藏 / 额外作品目录）。
    pub library: LibraryConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: 1,
            env: EnvConfig::default(),
            ui: UiConfig::default(),
            generate: GeneratePrefs::default(),
            install: InstallPrefs::default(),
            library: LibraryConfig::default(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct EnvConfig {
    /// LightX2V 仓库根目录（含 lightx2v/ 与 configs/）。
    pub lightx2v_dir: String,
    /// 指定 Python 解释器；留空则由后端自动探测。
    pub python_exe: String,
    /// 模型根目录（扫描 + 下载命令目标）。
    pub models_dir: String,
    /// 默认输出目录；为空时设为 `<数据目录>/outputs`。
    pub output_dir: String,
    /// 计算后端：auto | cuda | xpu | rocm | other | cpu（auto 按检测到的硬件自动判定）。
    pub device_backend: String,
    /// 设备选择（CUDA_VISIBLE_DEVICES / ONEAPI_DEVICE_SELECTOR 的 level_zero 编号 / HIP_VISIBLE_DEVICES）。
    pub cuda_devices: String,
    /// 额外环境变量（每行 KEY=VALUE）。
    pub extra_env: String,
    /// CLI 参数风格：auto | modern | classic。
    pub cli_mode: String,
    /// 「引擎与运行环境」页面管理的 LightX2V 源码目录；为空时使用 `<数据目录>\runtime\LightX2V`。
    pub engine_dir: String,
    /// 独立运行环境根目录（venv / 便携 Python / 下载缓存）；为空时使用 `<数据目录>\runtime`。
    pub runtime_dir: String,
}

impl Default for EnvConfig {
    fn default() -> Self {
        Self {
            lightx2v_dir: String::new(),
            python_exe: String::new(),
            models_dir: String::new(),
            output_dir: String::new(),
            device_backend: "auto".to_string(),
            cuda_devices: "0".to_string(),
            extra_env: String::new(),
            cli_mode: "auto".to_string(),
            engine_dir: String::new(),
            runtime_dir: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct UiConfig {
    /// system | light | dark
    pub theme: String,
    /// 最近停留的页面。
    pub page: String,
    /// 模型下载源：auto（自动探测，默认）| huggingface | hf-mirror | modelscope
    pub dl_source: String,
    /// 2.9.2：旧版默认 hf-mirror 的一次性迁移标记（迁移后用户手动切回 hf-mirror 不再被覆盖）
    #[serde(default)]
    pub dl_source_migrated: bool,
    /// 2.0 界面模式：minimal（极简）| workbench（工作台）
    pub shell_mode: String,
    /// 2.0 资产中心最近停留的分类：works | refs | prompts | models
    pub asset_tab: String,
    /// 2.1 界面语言：zh-CN 内置；其他由外挂 locales/*.json.br / *.json 提供
    #[serde(default = "default_lang")]
    pub lang: String,
    /// 2.1 左侧导轨是否折叠（持久化；首次运行 ≤900px 窗口默认折叠）
    pub rail_collapsed: bool,
    /// 2.2 极简模式档位：beginner（新手，只留出片必需项）| pro（专业，展开全部参数）
    #[serde(default = "default_min_level")]
    pub min_level: String,
    /// 2.10.0 模型下载并发上限（1..=6，默认 3；超出的下载任务排队等待）
    #[serde(default = "default_dl_concurrency")]
    pub dl_concurrency: u32,
}

fn default_lang() -> String {
    "zh-CN".to_string()
}

fn default_min_level() -> String {
    "beginner".to_string()
}

fn default_dl_concurrency() -> u32 {
    crate::downloads::DEFAULT_CONCURRENCY as u32
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            page: "generate".to_string(),
            dl_source: "auto".to_string(),
            dl_source_migrated: false,
            shell_mode: "minimal".to_string(),
            asset_tab: "works".to_string(),
            lang: default_lang(),
            rail_collapsed: false,
            min_level: default_min_level(),
            dl_concurrency: default_dl_concurrency(),
        }
    }
}

/// 资产中心 · 一条参考素材（只登记绝对路径，不复制文件）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct RefAsset {
    pub id: String,
    pub name: String,
    pub path: String,
    /// image | video | audio
    pub kind: String,
    /// character | scene | prop | other
    pub category: String,
    pub note: String,
    pub added_at: i64,
}

impl Default for RefAsset {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            path: String::new(),
            kind: "image".to_string(),
            category: "other".to_string(),
            note: String::new(),
            added_at: 0,
        }
    }
}

/// 资产中心 · 一条已保存提示词。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct PromptAsset {
    pub id: String,
    pub title: String,
    pub text: String,
    pub negative: String,
    pub task: String,
    pub created_at: i64,
}

impl Default for PromptAsset {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            text: String::new(),
            negative: String::new(),
            task: String::new(),
            created_at: 0,
        }
    }
}

/// 2.0 资产中心配置（向后兼容：旧配置缺省为空）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct LibraryConfig {
    /// 收藏作品路径。
    pub favorites: Vec<String>,
    /// 额外作品扫描目录（可选）。
    pub extra_work_dirs: Vec<String>,
    pub refs: Vec<RefAsset>,
    pub prompts: Vec<PromptAsset>,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            favorites: Vec::new(),
            extra_work_dirs: Vec::new(),
            refs: Vec::new(),
            prompts: Vec::new(),
        }
    }
}

/// 一条 LoRA 配置；写入覆盖配置的 `lora_configs[]`（`alpha` 为空时不写该字段）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct LoraConfig {
    pub path: String,
    pub strength: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alpha: Option<i64>,
}

impl Default for LoraConfig {
    fn default() -> Self {
        Self {
            path: String::new(),
            strength: 1.0,
            alpha: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct GeneratePrefs {
    pub task: String,
    pub model_cls: String,
    pub model_path: String,
    pub config_json: String,
    pub prompt: String,
    pub negative_prompt: String,
    pub image_path: String,
    pub last_frame_path: String,
    pub audio_path: String,
    /// 2.4.0：单个输入视频（超分 sr / LTX-2 v2av）。
    pub video_path: String,
    /// MiniMax-H3 ref2av：参考图片 / 参考视频 / 参考音频（可多选）。
    pub ref_image_paths: Vec<String>,
    pub ref_video_paths: Vec<String>,
    pub ref_audio_paths: Vec<String>,
    pub width: i64,
    pub height: i64,
    pub num_frames: i64,
    pub seed: i64,
    /// 0 表示沿用配置文件中的 infer_steps。
    pub infer_steps: i64,
    pub aspect_ratio: String,
    /// 2.4.0 上游新请求参数（留空则使用上游/配置默认值）：MAGI-2 时长（秒）/ 帧率；
    /// MAGI-2 分辨率预设（540p/720p）或 Qwen-Image-2.1 的整数分辨率；MAGI-2 多模态参考组 JSON；
    /// MiniMax-H3-Image 输出质量（0–100）；超分倍率（如 2 / 4）。
    pub seconds: String,
    pub fps: String,
    pub resolution: String,
    pub progressive_resolution: bool,
    pub reference_groups: String,
    pub image_quality: String,
    pub sr_ratio: String,
    /// 生成页单独指定的输出目录；留空则使用 env.outputDir。
    pub output_dir: String,
    pub output_name: String,
    pub use_prompt_enhancer: bool,
    pub model_variant: String,
    pub extra_args: String,
    /// LoRA 模式：空（跟随配置）| merge | separate | consumer。
    pub lora_mode: String,
    /// LoRA 列表（路径 / 强度 / 可选 alpha）。
    pub loras: Vec<LoraConfig>,
}

impl Default for GeneratePrefs {
    fn default() -> Self {
        Self {
            task: "t2v".to_string(),
            model_cls: "wan2.1".to_string(),
            model_path: String::new(),
            config_json: String::new(),
            prompt: String::new(),
            negative_prompt: "色调艳丽，过曝，静态，细节模糊不清，字幕，风格，作品，画作，画面，静止，整体发灰，最差质量，低质量，JPEG压缩残留，丑陋的，残缺的，多余的手指，画得不好的手部，画得不好的脸部，畸形的，毁容的，形态畸形的肢体，手指融合，静止不动的画面，杂乱的背景，三条腿，背景人很多，倒着走".to_string(),
            image_path: String::new(),
            last_frame_path: String::new(),
            audio_path: String::new(),
            video_path: String::new(),
            ref_image_paths: Vec::new(),
            ref_video_paths: Vec::new(),
            ref_audio_paths: Vec::new(),
            width: 832,
            height: 480,
            num_frames: 81,
            seed: 42,
            infer_steps: 0,
            aspect_ratio: "16:9".to_string(),
            seconds: "10.0".to_string(),
            fps: "25".to_string(),
            resolution: String::new(),
            progressive_resolution: false,
            reference_groups: String::new(),
            image_quality: String::new(),
            sr_ratio: String::new(),
            output_dir: String::new(),
            output_name: "output.mp4".to_string(),
            use_prompt_enhancer: false,
            model_variant: String::new(),
            extra_args: String::new(),
            lora_mode: String::new(),
            loras: Vec::new(),
        }
    }
}

/// 「引擎与运行环境」安装选项（持久化在配置文件里，换机器/重装后会沿用）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct InstallPrefs {
    /// 引擎源码下载源：ghproxy | gitee | github | custom
    pub engine_source: String,
    pub custom_engine_url: String,
    /// PyTorch 目标：auto | cu128 | cu130 | cu126 | cu124 | xpu（Intel XPU） | cpu
    pub torch_cuda: String,
    /// PyTorch 下载源：nju | sjtu | official
    pub torch_mirror: String,
    /// PyPI 源：tuna | aliyun | official | custom
    pub pypi_mirror: String,
    pub custom_pypi_url: String,
    /// 指定用于创建 venv 的基础 Python（留空自动探测）。
    pub base_python: String,
    /// 已存在引擎时强制重新下载 / 更新。
    pub force_engine: bool,
    /// 重建虚拟环境并重装 PyTorch / LightX2V。
    pub reinstall: bool,
    /// 跳过 PyTorch 安装（我已有可用的 torch）。
    pub skip_torch: bool,
    /// 跳过 LightX2V 依赖安装（只获取源码）。
    pub skip_lightx2v: bool,
}

impl Default for InstallPrefs {
    fn default() -> Self {
        Self {
            engine_source: "ghproxy".to_string(),
            custom_engine_url: String::new(),
            torch_cuda: "auto".to_string(),
            torch_mirror: "nju".to_string(),
            pypi_mirror: "tuna".to_string(),
            custom_pypi_url: String::new(),
            base_python: String::new(),
            force_engine: false,
            reinstall: false,
            skip_torch: false,
            skip_lightx2v: false,
        }
    }
}

fn clean_paths(list: &mut Vec<String>) {
    *list = list
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
}

fn path_key(p: &str) -> String {
    p.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn dedupe_paths(list: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<String> = Vec::new();
    for item in list {
        let s = item.trim().to_string();
        if s.is_empty() {
            continue;
        }
        let key = path_key(&s);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(s);
    }
    out
}

fn dedupe_by<T, F: Fn(&T) -> String>(list: &mut Vec<T>, key: F) {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<T> = Vec::new();
    for item in list.drain(..) {
        let k = key(&item);
        if k.is_empty() || seen.contains(&k) {
            continue;
        }
        seen.push(k);
        out.push(item);
    }
    *list = out;
}

/// 参考素材类型：优先取合法声明，否则按扩展名推断。
fn normalize_asset_kind(kind: &str, path: &str) -> String {
    let k = kind.trim().to_ascii_lowercase();
    if matches!(k.as_str(), "image" | "video" | "audio") {
        return k;
    }
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "mov" | "webm" | "mkv" | "avi" => "video".to_string(),
        "wav" | "mp3" | "flac" | "m4a" | "ogg" => "audio".to_string(),
        _ => "image".to_string(),
    }
}

fn normalize(cfg: &mut Config) {
    cfg.version = 1;
    let env = &mut cfg.env;
    env.lightx2v_dir = env.lightx2v_dir.trim().to_string();
    env.python_exe = env.python_exe.trim().to_string();
    env.models_dir = env.models_dir.trim().to_string();
    env.output_dir = env.output_dir.trim().to_string();
    env.device_backend = backend::normalize_device_backend(&env.device_backend);
    env.cuda_devices = env.cuda_devices.trim().to_string();
    if env.output_dir.is_empty() {
        env.output_dir = constants::outputs_dir().to_string_lossy().to_string();
    }
    env.engine_dir = env.engine_dir.trim().to_string();
    if env.engine_dir.is_empty() {
        env.engine_dir = constants::engine_dir_default().to_string_lossy().to_string();
    }
    env.runtime_dir = env.runtime_dir.trim().to_string();
    if env.runtime_dir.is_empty() {
        env.runtime_dir = constants::runtime_dir_default().to_string_lossy().to_string();
    }
    if !matches!(env.cli_mode.as_str(), "auto" | "modern" | "classic") {
        env.cli_mode = "auto".to_string();
    }
    let ui = &mut cfg.ui;
    if !matches!(ui.theme.as_str(), "system" | "light" | "dark") {
        ui.theme = "system".to_string();
    }
    if !matches!(
        ui.page.as_str(),
        "generate" | "assets" | "queue" | "models" | "skills" | "engine" | "logs" | "settings"
    ) {
        ui.page = "generate".to_string();
    }
    if !matches!(ui.dl_source.as_str(), "auto" | "huggingface" | "hf-mirror" | "modelscope") {
        ui.dl_source = "auto".to_string();
    }
    if !ui.dl_source_migrated {
        // 旧版本默认保存 hf-mirror：升级到 2.9.2 时把旧默认迁移为自动探测；显式选择的其他源保留。
        if ui.dl_source == "hf-mirror" {
            ui.dl_source = "auto".to_string();
        }
        ui.dl_source_migrated = true;
    }
    if !matches!(ui.shell_mode.as_str(), "minimal" | "workbench") {
        ui.shell_mode = "minimal".to_string();
    }
    if !matches!(ui.asset_tab.as_str(), "works" | "refs" | "prompts" | "models") {
        ui.asset_tab = "works".to_string();
    }
    if ui.dl_concurrency == 0 {
        ui.dl_concurrency = default_dl_concurrency();
    } else if ui.dl_concurrency as usize > crate::downloads::MAX_CONCURRENCY {
        ui.dl_concurrency = crate::downloads::MAX_CONCURRENCY as u32;
    }
    // 2.1 语言代码只允许字母数字开头 + [A-Za-z0-9_-]；非法 / 空值回落简体中文
    if !crate::locale::valid_code(ui.lang.trim()) {
        ui.lang = default_lang();
    } else {
        ui.lang = ui.lang.trim().to_string();
    }
    let lib = &mut cfg.library;
    // 参考素材：去空路径、规范化 kind / category / id / name，并按路径去重。
    lib.refs.retain(|r| !r.path.trim().is_empty());
    for r in &mut lib.refs {
        r.path = r.path.trim().to_string();
        if r.name.trim().is_empty() {
            r.name = Path::new(&r.path)
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
        } else {
            r.name = r.name.trim().to_string();
        }
        r.kind = normalize_asset_kind(&r.kind, &r.path);
        if !matches!(r.category.as_str(), "character" | "scene" | "prop" | "other") {
            r.category = "other".to_string();
        }
        r.note = r.note.trim().to_string();
        if r.id.trim().is_empty() {
            r.id = format!("ref-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        } else {
            r.id = r.id.trim().to_string();
        }
    }
    dedupe_by(&mut lib.refs, |r| path_key(&r.path));
    // 提示词：去空文本，补齐标题与 id。
    lib.prompts.retain(|p| !p.text.trim().is_empty());
    for p in &mut lib.prompts {
        p.text = p.text.trim().to_string();
        p.title = p.title.trim().to_string();
        if p.title.is_empty() {
            p.title = p.text.chars().take(24).collect();
        }
        p.negative = p.negative.trim().to_string();
        p.task = p.task.trim().to_string();
        if p.id.trim().is_empty() {
            p.id = format!("prm-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        } else {
            p.id = p.id.trim().to_string();
        }
    }
    dedupe_by(&mut lib.prompts, |p| p.id.to_ascii_lowercase());
    // 收藏与额外作品目录：去空、去重。
    lib.favorites = dedupe_paths(&lib.favorites);
    lib.extra_work_dirs = dedupe_paths(&lib.extra_work_dirs);
    let g = &mut cfg.generate;
    if g.task.trim().is_empty() {
        g.task = "t2v".to_string();
    }
    if g.model_cls.trim().is_empty() {
        g.model_cls = "wan2.1".to_string();
    }
    g.lora_mode = g.lora_mode.trim().to_lowercase();
    if !matches!(g.lora_mode.as_str(), "" | "merge" | "separate" | "consumer") {
        g.lora_mode = String::new();
    }
    g.loras.retain(|l| !l.path.trim().is_empty());
    for l in &mut g.loras {
        l.path = l.path.trim().to_string();
        if !l.strength.is_finite() {
            l.strength = 1.0;
        }
    }
    clean_paths(&mut g.ref_image_paths);
    clean_paths(&mut g.ref_video_paths);
    clean_paths(&mut g.ref_audio_paths);
    g.video_path = g.video_path.trim().to_string();
    g.seconds = g.seconds.trim().to_string();
    g.fps = g.fps.trim().to_string();
    g.resolution = g.resolution.trim().to_string();
    g.reference_groups = g.reference_groups.trim().to_string();
    g.image_quality = g.image_quality.trim().to_string();
    g.sr_ratio = g.sr_ratio.trim().to_string();

    let inst = &mut cfg.install;
    if !matches!(inst.engine_source.as_str(), "ghproxy" | "gitee" | "github" | "custom") {
        inst.engine_source = "ghproxy".to_string();
    }
    if !matches!(inst.torch_cuda.as_str(), "auto" | "cu128" | "cu130" | "cu126" | "cu124" | "xpu" | "cpu") {
        inst.torch_cuda = "auto".to_string();
    }
    if !matches!(inst.torch_mirror.as_str(), "nju" | "sjtu" | "official") {
        inst.torch_mirror = "nju".to_string();
    }
    if !matches!(inst.pypi_mirror.as_str(), "tuna" | "aliyun" | "official" | "custom") {
        inst.pypi_mirror = "tuna".to_string();
    }
    inst.custom_engine_url = inst.custom_engine_url.trim().to_string();
    inst.custom_pypi_url = inst.custom_pypi_url.trim().to_string();
    inst.base_python = inst.base_python.trim().to_string();
}

const CONF_HEADER: &str = "# LightX2V Studio 配置文件\n# 格式：TOML（UTF-8）· 由应用自动维护，也可手工编辑（保存后重启生效）\n\n";

fn conf_section_comment(header: &str) -> Option<&'static str> {
    match header {
        "[version]" => None,
        "[env]" => Some("运行环境与路径"),
        "[ui]" => Some("界面偏好"),
        "[generate]" => Some("生成页参数"),
        "[install]" => Some("引擎安装选项"),
        "[library]" => Some("资产中心：收藏 / 额外作品目录 / 参考素材 / 提示词"),
        "[[generate.loras]]" => Some("LoRA 列表（可多个）"),
        "[[library.refs]]" => Some("参考素材"),
        "[[library.prompts]]" => Some("已保存提示词"),
        _ => None,
    }
}

/// 把配置渲染成视觉清爽的 TOML `.conf` 文本：顶部说明 + 分节中文注释 + 节间留白。
fn render_conf(cfg: &Config) -> Result<String, String> {
    let body = toml::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {}", e))?;
    let mut out = String::from(CONF_HEADER);
    let mut seen: Vec<String> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        let is_header = trimmed.starts_with('[') && trimmed.ends_with(']');
        if is_header {
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
            if let Some(comment) = conf_section_comment(trimmed) {
                if !seen.iter().any(|h| h == trimmed) {
                    out.push_str("# ");
                    out.push_str(comment);
                    out.push('\n');
                    seen.push(trimmed.to_string());
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    Ok(out)
}

pub fn load() -> Config {
    let path = constants::config_path();
    match fs::read_to_string(&path) {
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(mut cfg) => {
                normalize(&mut cfg);
                cfg
            }
            Err(err) => {
                let _ = crate::log::app_log(&format!("config: 解析失败，使用默认配置 ({})", err));
                let backup = path.with_extension("conf.bak");
                let _ = fs::rename(&path, &backup);
                let mut cfg = Config::default();
                normalize(&mut cfg);
                cfg
            }
        },
        Err(_) => {
            let mut cfg = Config::default();
            normalize(&mut cfg);
            cfg
        }
    }
}

pub fn save_to(cfg: &Config, path: &Path) -> Result<(), String> {
    let mut cfg = cfg.clone();
    normalize(&mut cfg);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录: {}", e))?;
    }
    let text = render_conf(&cfg)?;
    let tmp = path.with_extension("conf.tmp");
    fs::write(&tmp, text.as_bytes()).map_err(|e| format!("写入配置失败: {}", e))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(_) => {
            // 某些文件系统不允许覆盖重命名：退化为直接写目标文件。
            let _ = fs::remove_file(&tmp);
            fs::write(path, text.as_bytes()).map_err(|e| format!("写入配置失败: {}", e))
        }
    }
}

pub fn save(cfg: &Config) -> Result<Config, String> {
    let mut cfg = cfg.clone();
    normalize(&mut cfg);
    save_to(&cfg, &constants::config_path())?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_normalize() {
        let mut cfg = Config::default();
        cfg.env.cli_mode = "weird".into();
        cfg.env.device_backend = "bogus".into();
        cfg.ui.theme = "blue".into();
        cfg.ui.dl_source = "nope".into();
        cfg.env.output_dir = String::new();
        cfg.env.engine_dir = String::new();
        cfg.env.runtime_dir = "   ".into();
        cfg.generate.lora_mode = "BAD".into();
        cfg.generate.loras = vec![
            LoraConfig { path: "  ".into(), strength: 1.0, alpha: None },
            LoraConfig { path: " D:/a.safetensors ".into(), strength: 0.8, alpha: Some(128) },
        ];
        cfg.install.torch_cuda = "cu999".into();
        normalize(&mut cfg);
        assert_eq!(cfg.env.cli_mode, "auto");
        assert_eq!(cfg.env.device_backend, "auto");
        assert_eq!(cfg.ui.theme, "system");
        assert_eq!(cfg.ui.dl_source, "auto");
        assert!(!cfg.env.output_dir.is_empty());
        assert!(cfg.env.engine_dir.ends_with("LightX2V"));
        assert!(cfg.env.runtime_dir.ends_with("runtime"));
        assert_eq!(cfg.generate.lora_mode, "");
        assert_eq!(cfg.generate.loras.len(), 1);
        assert_eq!(cfg.generate.loras[0].path, "D:/a.safetensors");
        assert_eq!(cfg.generate.loras[0].alpha, Some(128));
        assert_eq!(cfg.install.torch_cuda, "auto");
        assert_eq!(cfg.generate.num_frames, 81);
        cfg.install.torch_cuda = "xpu".into();
        cfg.env.device_backend = " XPU ".into();
        normalize(&mut cfg);
        assert_eq!(cfg.install.torch_cuda, "xpu");
        assert_eq!(cfg.env.device_backend, "xpu");
    }

    #[test]
    fn legacy_hf_mirror_default_migrates_to_auto_once() {
        let mut cfg: Config = toml::from_str("[ui]\ndlSource = \"hf-mirror\"\n").unwrap();
        assert_eq!(cfg.ui.dl_source, "hf-mirror");
        assert!(!cfg.ui.dl_source_migrated);
        normalize(&mut cfg);
        assert_eq!(cfg.ui.dl_source, "auto");
        assert!(cfg.ui.dl_source_migrated);
        // 迁移后用户显式切回 hf-mirror 不再被覆盖
        cfg.ui.dl_source = "hf-mirror".into();
        normalize(&mut cfg);
        assert_eq!(cfg.ui.dl_source, "hf-mirror");
        // 显式选择其他源在迁移时保留
        let mut other: Config = toml::from_str("[ui]\ndlSource = \"modelscope\"\n").unwrap();
        normalize(&mut other);
        assert_eq!(other.ui.dl_source, "modelscope");
        assert!(other.ui.dl_source_migrated);
    }

    #[test]
    fn save_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("lx2v-cfg-test-{}", uuid::Uuid::new_v4()));
        let path = dir.join("LightX2V Studio.conf");
        let mut cfg = Config::default();
        cfg.env.lightx2v_dir = "D:/LightX2V".into();
        cfg.generate.prompt = "一只橘猫".into();
        cfg.generate.loras.push(LoraConfig { path: "D:/lora/x.safetensors".into(), strength: 0.9, alpha: Some(64) });
        cfg.generate.ref_image_paths.push("D:/ref/a.png".into());
        cfg.ui.page = "engine".into();
        cfg.ui.dl_source = "modelscope".into();
        cfg.install.pypi_mirror = "aliyun".into();
        save_to(&cfg, &path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let mut loaded: Config = toml::from_str(&text).unwrap();
        normalize(&mut loaded);
        assert_eq!(loaded.env.lightx2v_dir, "D:/LightX2V");
        assert_eq!(loaded.generate.prompt, "一只橘猫");
        assert_eq!(loaded.generate.loras.len(), 1);
        assert_eq!(loaded.generate.loras[0].strength, 0.9);
        assert_eq!(loaded.generate.loras[0].alpha, Some(64));
        assert_eq!(loaded.generate.ref_image_paths, vec!["D:/ref/a.png".to_string()]);
        assert_eq!(loaded.ui.page, "engine");
        assert_eq!(loaded.ui.dl_source, "modelscope");
        assert_eq!(loaded.install.pypi_mirror, "aliyun");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn conf_is_pretty_toml_with_header_and_sections() {
        let mut cfg = Config::default();
        cfg.library.refs.push(RefAsset {
            id: "r1".into(), name: "角色.png".into(), path: "D:\\refs\\角色.png".into(),
            kind: "image".into(), category: "character".into(), note: "".into(), added_at: 1,
        });
        cfg.library.prompts.push(PromptAsset {
            id: "p1".into(), title: "标题".into(), text: "提示词".into(), negative: "".into(),
            task: "t2v".into(), created_at: 1,
        });
        cfg.library.favorites.push("D:\\out\\a.mp4".into());
        cfg.generate.loras.push(LoraConfig { path: "D:/lora/x.safetensors".into(), strength: 0.8, alpha: None });
        let text = render_conf(&cfg).unwrap();
        assert!(text.starts_with("# LightX2V Studio 配置文件\n"), "{}", text);
        assert!(text.contains("[env]\n"), "{}", text);
        assert!(text.contains("# 运行环境与路径\n[env]\n"), "{}", text);
        assert!(text.contains("# 界面偏好\n[ui]\n"), "{}", text);
        assert!(text.contains("# 生成页参数\n[generate]\n"), "{}", text);
        assert!(text.contains("[[generate.loras]]\n"), "{}", text);
        assert!(text.contains("# LoRA 列表（可多个）\n[[generate.loras]]\n"), "{}", text);
        assert!(text.contains("# 资产中心"), "{}", text);
        assert!(text.contains("# 已保存提示词\n[[library.prompts]]\n"), "{}", text);
        // 解析后与序列化前一致（且不会再生成旧 JSON 配置文件）
        let loaded: Config = toml::from_str(&text).unwrap();
        assert_eq!(loaded.library.refs.len(), 1);
        assert_eq!(loaded.library.refs[0].path, "D:\\refs\\角色.png");
        assert_eq!(loaded.library.prompts[0].title, "标题");
        assert_eq!(loaded.library.favorites, vec!["D:\\out\\a.mp4".to_string()]);
        assert_eq!(loaded.generate.loras[0].strength, 0.8);
        assert!(loaded.generate.loras[0].alpha.is_none());
        assert!(!text.trim_start().starts_with('{'), "配置文件应为 TOML 而不是 JSON");
    }

    #[test]
    fn config_filename_is_conf_in_data_dir() {
        assert_eq!(constants::CONFIG_FILE_NAME, "LightX2V Studio.conf");
        assert!(constants::config_path().ends_with("LightX2V Studio.conf"));
        assert!(!constants::CONFIG_FILE_NAME.ends_with(".json"));
    }

    #[test]
    fn partial_toml_uses_defaults() {
        // 片段 TOML（缺省节 / 缺省字段）走 serde default
        let cfg: Config = toml::from_str("[env]\nlightx2vDir = \"D:/lx\"\n\n[generate]\nseed = 7\n").unwrap();
        assert_eq!(cfg.env.lightx2v_dir, "D:/lx");
        assert_eq!(cfg.generate.seed, 7);
        assert_eq!(cfg.generate.task, "t2v");
        assert_eq!(cfg.env.cli_mode, "auto");
        assert_eq!(cfg.env.device_backend, "auto");
        assert!(cfg.generate.loras.is_empty());
        assert!(cfg.generate.ref_image_paths.is_empty());
        assert_eq!(cfg.install.engine_source, "ghproxy");
        assert_eq!(cfg.ui.dl_source, "auto");
        assert_eq!(cfg.ui.shell_mode, "minimal");
        assert_eq!(cfg.ui.asset_tab, "works");
        assert!(cfg.library.refs.is_empty());
        assert!(cfg.library.prompts.is_empty());
        assert!(cfg.library.favorites.is_empty());
        assert!(cfg.library.extra_work_dirs.is_empty());
    }

    #[test]
    fn shell_mode_and_library_normalize() {
        let mut cfg = Config::default();
        cfg.ui.shell_mode = " fancy ".into();
        cfg.ui.asset_tab = "nope".into();
        cfg.library.refs = vec![
            RefAsset { id: "".into(), name: " ".into(), path: "  ".into(), kind: "image".into(), category: "x".into(), note: "".into(), added_at: 0 },
            RefAsset { id: "".into(), name: "".into(), path: "D:\\refs\\角色.png".into(), kind: "weird".into(), category: "character".into(), note: " 主角 ".into(), added_at: 1 },
            RefAsset { id: "dup".into(), name: "dup".into(), path: "d:/refs/角色.png".into(), kind: "image".into(), category: "other".into(), note: "".into(), added_at: 2 },
            RefAsset { id: "clip".into(), name: "clip".into(), path: "D:\\refs\\clip.mp4".into(), kind: "".into(), category: "scene".into(), note: "".into(), added_at: 3 },
            RefAsset { id: "voice".into(), name: "voice".into(), path: "D:\\refs\\voice.wav".into(), kind: "".into(), category: "bad".into(), note: "".into(), added_at: 4 },
        ];
        cfg.library.prompts = vec![
            PromptAsset { id: "".into(), title: "".into(), text: "  一只橘猫在窗台打盹的场景，阳光洒下来 ".into(), negative: " ".into(), task: " t2v ".into(), created_at: 1 },
            PromptAsset { id: "p2".into(), title: "空文本".into(), text: "   ".into(), negative: "".into(), task: "".into(), created_at: 2 },
        ];
        cfg.library.favorites = vec![
            "D:\\out\\a.mp4".into(),
            "d:/out/a.mp4".into(),
            "  ".into(),
            "E:\\out\\b.png".into(),
        ];
        cfg.library.extra_work_dirs = vec![" D:\\extra ".into(), "d:/extra".into(), "".into()];
        normalize(&mut cfg);
        assert_eq!(cfg.ui.shell_mode, "minimal");
        assert_eq!(cfg.ui.asset_tab, "works");
        // refs: 3 条有效（空路径丢弃；按规范化路径去重；kind 按扩展名推断；非法 category 回退 other）
        assert_eq!(cfg.library.refs.len(), 3, "{:?}", cfg.library.refs);
        let image = &cfg.library.refs[0];
        assert_eq!(image.path, "D:\\refs\\角色.png");
        assert_eq!(image.name, "角色.png");
        assert_eq!(image.kind, "image");
        assert_eq!(image.category, "character");
        assert_eq!(image.note, "主角");
        assert!(!image.id.is_empty());
        assert_eq!(cfg.library.refs[1].kind, "video");
        assert_eq!(cfg.library.refs[1].category, "scene");
        assert_eq!(cfg.library.refs[2].kind, "audio");
        assert_eq!(cfg.library.refs[2].category, "other");
        // prompts: 空文本被丢弃；空标题取正文前 24 字；id 自动补齐
        assert_eq!(cfg.library.prompts.len(), 1);
        assert_eq!(cfg.library.prompts[0].title, "一只橘猫在窗台打盹的场景，阳光洒下来");
        assert_eq!(cfg.library.prompts[0].task, "t2v");
        assert!(!cfg.library.prompts[0].id.is_empty());
        assert_eq!(cfg.library.favorites.len(), 2);
        assert_eq!(cfg.library.extra_work_dirs.len(), 1);
        // 合法值保留
        cfg.ui.shell_mode = "workbench".into();
        cfg.ui.asset_tab = "prompts".into();
        normalize(&mut cfg);
        assert_eq!(cfg.ui.shell_mode, "workbench");
        assert_eq!(cfg.ui.asset_tab, "prompts");
    }
}