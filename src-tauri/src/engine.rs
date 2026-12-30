use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde::Serialize;

use crate::backend;
use crate::config::EnvConfig;
use crate::process::run_capture;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ConfigEntry {
    pub rel: String,
    pub abs: String,
    pub name: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ModelEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub safetensors_count: u64,
    pub has_config_json: bool,
    pub modified_ms: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub index: u32,
    pub name: String,
    pub memory_mib: u64,
    /// 推断出的计算后端：cuda | xpu | rocm | other。
    pub backend: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PythonProbe {
    /// 配置/自动探测得到的解释器路径。
    pub resolved: String,
    /// 来源说明（配置指定 / 自动检测 / PATH）。
    pub source: String,
    pub exists: bool,
    pub version: String,
    pub lightx2v_origin: String,
    pub lightx2v_version: String,
    pub error: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct EnvReport {
    pub lightx2v_dir: String,
    pub lightx2v_dir_exists: bool,
    pub cli_py_exists: bool,
    /// 实际生效的 CLI 风格：modern / classic
    pub cli_mode: String,
    /// 设置项：auto / modern / classic
    pub cli_mode_setting: String,
    pub python: PythonProbe,
    pub models_dir: String,
    pub models_dir_exists: bool,
    pub model_count: usize,
    pub output_dir: String,
    pub output_dir_exists: bool,
    pub config_count: usize,
    pub gpus: Vec<GpuInfo>,
    /// 用户设置的计算后端：auto | cuda | xpu | rocm | other | cpu。
    pub backend_setting: String,
    /// 实际生效的后端：cuda | xpu | rocm | other | cpu。
    pub backend: String,
    pub backend_label: String,
    /// 是否检测到 Intel oneAPI（setvars.bat）。
    pub oneapi_detected: bool,
    /// 内嵌精简 Python 运行时版本（非空表示当前 exe 已内嵌，可按需自动解压）。
    pub embedded_python_version: String,
    pub embedded_python_bytes: u64,
    /// 内嵌 Python 自动解压 / 校验失败时的原因（空表示正常）。
    pub embedded_python_error: String,
    pub warnings: Vec<String>,
}

pub fn resolve_cli_mode(setting: &str, lx_dir: &Path) -> &'static str {
    match setting.trim() {
        "modern" => "modern",
        "classic" => "classic",
        _ => {
            if lx_dir.join("lightx2v").join("utils").join("cli.py").is_file() {
                "modern"
            } else {
                "classic"
            }
        }
    }
}

fn env_bases_inner() -> Vec<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let home = PathBuf::from(home);
        bases.push(home.join("miniconda3"));
        bases.push(home.join("anaconda3"));
        bases.push(home.join("miniforge3"));
        bases.push(home.join("mambaforge"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = PathBuf::from(local);
        bases.push(local.join("miniconda3"));
        bases.push(local.join("anaconda3"));
        bases.push(local.join("miniforge3"));
    }
    if let Some(program_data) = std::env::var_os("ProgramData") {
        let pd = PathBuf::from(program_data);
        bases.push(pd.join("miniconda3"));
        bases.push(pd.join("anaconda3"));
        bases.push(pd.join("anaconda3").join("envs").join("lightx2v"));
    }
    bases.push(PathBuf::from(r"C:\miniconda3"));
    bases.push(PathBuf::from(r"C:\anaconda3"));
    bases.push(PathBuf::from(r"D:\miniconda3"));
    bases.push(PathBuf::from(r"D:\anaconda3"));
    let mut seen = HashSet::new();
    bases.retain(|p| seen.insert(p.clone()));
    bases
}

/// Conda / Miniforge 常见安装根目录（供环境安装器寻找基础 Python）。
pub fn env_bases() -> Vec<PathBuf> {
    env_bases_inner()
}

fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 解析 Python 解释器：配置指定优先，其次 LightX2V 包内 env / 项目 venv / 独立运行目录里的便携 Python / Conda 环境，最后 PATH。
pub fn resolve_python(env: &EnvConfig) -> (PathBuf, String) {
    let configured = env.python_exe.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return (p, "配置指定".to_string());
        }
    }
    let lx = env.lightx2v_dir.trim();
    let mut candidates: Vec<(PathBuf, &str)> = Vec::new();
    if !lx.is_empty() {
        let lx_dir = Path::new(lx);
        candidates.push((lx_dir.join("..").join("env").join("python.exe"), "LightX2V 包内 env"));
        candidates.push((lx_dir.join("..").join("venv").join("Scripts").join("python.exe"), "上级 venv"));
        candidates.push((lx_dir.join(".venv").join("Scripts").join("python.exe"), "项目 .venv"));
        candidates.push((lx_dir.join("venv").join("Scripts").join("python.exe"), "项目 venv"));
    }
    let rt = env.runtime_dir.trim();
    let runtime_dir = if rt.is_empty() {
        crate::constants::runtime_dir_default()
    } else {
        PathBuf::from(rt)
    };
    let portable_dir = runtime_dir.join("python");
    let portable_src = if portable_dir.join(".lx2v-embedded-python").is_file() {
        "内置便携 Python"
    } else {
        "便携 Python"
    };
    candidates.push((portable_dir.join("python.exe"), portable_src));
    for base in env_bases() {
        for name in ["lightx2v", "LightX2V", "lightx2v_env"] {
            candidates.push((base.join("envs").join(name).join("python.exe"), "Conda 环境 lightx2v"));
        }
    }
    if let Some(prefix) = std::env::var_os("CONDA_PREFIX") {
        candidates.push((PathBuf::from(prefix).join("python.exe"), "当前 Conda 环境"));
    }
    for base in env_bases() {
        let envs = base.join("envs");
        if let Ok(rd) = fs::read_dir(&envs) {
            for entry in rd.flatten().take(60) {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.contains("light") || name.contains("x2v") {
                    candidates.push((entry.path().join("python.exe"), "Conda 环境（自动发现）"));
                }
            }
        }
    }
    for (path, source) in &candidates {
        if path.is_file() {
            return (path.clone(), source.to_string());
        }
    }
    if let Some(py) = find_in_path("python.exe") {
        return (py, "PATH 中的 python".to_string());
    }
    if configured.is_empty() {
        (PathBuf::from("python"), "未找到（PATH 中无 python）".to_string())
    } else {
        (PathBuf::from(configured), "配置指定（不存在）".to_string())
    }
}

/// 把配置中的 config_json 解析为绝对路径（相对路径按 LightX2V 项目目录解析）。
pub fn resolve_config_path(lx_dir: &Path, config_json: &str) -> PathBuf {
    let p = Path::new(config_json.trim());
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        lx_dir.join(p)
    }
}

/// 模型路径解析：绝对路径原样；相对路径优先按 models_dir、其次按 LightX2V 项目目录。
pub fn resolve_model_path(lx_dir: &Path, models_dir: &str, model_path: &str) -> PathBuf {
    let p = Path::new(model_path.trim());
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let models = Path::new(models_dir.trim());
    if !models_dir.trim().is_empty() {
        let candidate = models.join(p);
        if candidate.exists() {
            return candidate;
        }
    }
    lx_dir.join(p)
}

fn collect_json(dir: &Path, base: &Path, out: &mut Vec<ConfigEntry>, depth: usize) {
    if depth > 6 || out.len() >= 5000 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            collect_json(&path, base, out, depth + 1);
        } else if ft.is_file() && path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("json")).unwrap_or(false) {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(ConfigEntry {
                rel,
                abs: path.to_string_lossy().to_string(),
                name,
            });
        }
    }
}

/// 扫描 `<LightX2V>/configs/**.json`，返回相对仓库根目录的路径列表（如 `configs/wan/wan_t2v.json`，按字典序）。
/// 该格式与 LightX2V 官方 `--config_json configs/...` 用法一致，可直接写入配置并由
/// `resolve_config_path` 解析为 `<LightX2V>/configs/...` 绝对路径。
pub fn scan_configs(lx_dir: &str) -> Vec<ConfigEntry> {
    let lx = Path::new(lx_dir.trim());
    let base = lx.join("configs");
    if !base.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    collect_json(&base, lx, &mut out, 0);
    out.sort_by(|a, b| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()));
    out
}

#[derive(Default)]
struct WalkStats {
    size: u64,
    files: u64,
    safetensors: u64,
    has_config: bool,
}

fn walk_stats(dir: &Path, budget: &mut u32) -> WalkStats {
    let mut stats = WalkStats::default();
    if *budget == 0 {
        return stats;
    }
    let Ok(rd) = fs::read_dir(dir) else { return stats };
    for entry in rd.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if ft.is_dir() {
            if name.starts_with('.') {
                continue;
            }
            let sub = walk_stats(&entry.path(), budget);
            stats.size += sub.size;
            stats.files += sub.files;
            stats.safetensors += sub.safetensors;
            stats.has_config |= sub.has_config;
        } else if ft.is_file() {
            if let Ok(meta) = entry.metadata() {
                stats.size += meta.len();
                stats.files += 1;
            }
            if name.ends_with(".safetensors") {
                stats.safetensors += 1;
            }
            if name == "config.json" {
                stats.has_config = true;
            }
        }
    }
    stats
}

/// 扫描模型根目录下的顶层子目录（递归统计体积与文件数）。
pub fn scan_models(models_dir: &str) -> Vec<ModelEntry> {
    let base = Path::new(models_dir.trim());
    if models_dir.trim().is_empty() || !base.is_dir() {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(base) else { return Vec::new() };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "$RECYCLE.BIN" || name == "System Volume Information" {
            continue;
        }
        let path = entry.path();
        let mut budget: u32 = 60_000;
        let stats = walk_stats(&path, &mut budget);
        let modified_ms = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        out.push(ModelEntry {
            name,
            path: path.to_string_lossy().to_string(),
            size_bytes: stats.size,
            file_count: stats.files,
            safetensors_count: stats.safetensors,
            has_config_json: stats.has_config,
            modified_ms,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

fn find_version_in_init(lx_dir: &Path) -> String {
    let init = lx_dir.join("lightx2v").join("__init__.py");
    let Ok(text) = fs::read_to_string(init) else { return String::new() };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("__version__") {
            let rest = rest.trim_start().trim_start_matches('=').trim();
            let value = rest.trim_matches(|c| c == '"' || c == '\'' || c == ',' || c == ' ');
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    String::new()
}

const PROBE_SCRIPT: &str = r#"import sys
import importlib.util
print('VERSION=' + sys.version.split()[0])
try:
    spec = importlib.util.find_spec('lightx2v')
    print('ORIGIN=' + ((spec.origin or '') if spec else ''))
except Exception as exc:
    print('ORIGIN=')
    print('PROBE_ERR=' + str(exc))
try:
    import importlib.metadata as m
    print('LXV=' + m.version('lightx2v'))
except Exception:
    pass
"#;

#[cfg(test)]
mod probe_script_tests {
    use super::PROBE_SCRIPT;

    #[test]
    fn probe_script_keeps_indentation() {
        assert!(PROBE_SCRIPT.contains("\ntry:\n    spec = importlib.util.find_spec('lightx2v')\n"));
        assert!(PROBE_SCRIPT.contains("\n    print('LXV=' + m.version('lightx2v'))\n"));
    }
}

async fn probe_python(python: &Path, lx_dir: &Path, lx_exists: bool) -> (String, String, String, String) {
    let mut envs: Vec<(String, String)> = Vec::new();
    let mut py_path_parts: Vec<String> = Vec::new();
    if lx_exists {
        py_path_parts.push(lx_dir.to_string_lossy().to_string());
    }
    if let Ok(existing) = std::env::var("PYTHONPATH") {
        if !existing.trim().is_empty() {
            py_path_parts.push(existing);
        }
    }
    if !py_path_parts.is_empty() {
        envs.push(("PYTHONPATH".to_string(), py_path_parts.join(";")));
    }
    envs.push(("PYTHONIOENCODING".to_string(), "utf-8".to_string()));
    envs.push(("PYTHONUTF8".to_string(), "1".to_string()));
    envs.push(("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()));
    let args = vec!["-c".to_string(), PROBE_SCRIPT.to_string()];
    match run_capture(
        &python.to_string_lossy(),
        &args,
        if lx_exists { Some(lx_dir) } else { None },
        &envs,
        Duration::from_secs(12),
    )
    .await
    {
        Ok(out) => {
            let mut version = String::new();
            let mut origin = String::new();
            let mut lxv = String::new();
            for line in out.stdout.lines() {
                if let Some(v) = line.strip_prefix("VERSION=") {
                    version = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("ORIGIN=") {
                    origin = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("LXV=") {
                    lxv = v.trim().to_string();
                }
            }
            if out.code != 0 && version.is_empty() {
                let detail = out.stderr.trim();
                let detail: String = detail.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
                return (String::new(), String::new(), String::new(), format!("Python 探测失败（退出码 {}）：{}", out.code, detail));
            }
            (version, origin, lxv, String::new())
        }
        Err(err) => (String::new(), String::new(), String::new(), err),
    }
}

async fn probe_nvidia_gpus() -> Vec<GpuInfo> {
    let args: Vec<String> = [
        "--query-gpu=index,name,memory.total",
        "--format=csv,noheader,nounits",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let Ok(out) = run_capture("nvidia-smi", &args, None, &[], Duration::from_secs(5)).await else {
        return Vec::new();
    };
    if out.code != 0 {
        return Vec::new();
    }
    let mut gpus = Vec::new();
    for line in out.stdout.lines() {
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() < 3 {
            continue;
        }
        let index = parts[0].parse::<u32>().unwrap_or(gpus.len() as u32);
        let memory = parts[2].parse::<f64>().unwrap_or(0.0).round() as u64;
        gpus.push(GpuInfo {
            index,
            name: parts[1].to_string(),
            memory_mib: memory,
            backend: backend::CUDA.to_string(),
        });
    }
    gpus
}

/// 按显示设备名称推断后端；过滤虚拟显示 / 远程桌面 / 基础显示适配器。
fn classify_controller(name: &str) -> Option<&'static str> {
    let n = name.trim().to_lowercase();
    if n.is_empty() {
        return None;
    }
    for skip in [
        "microsoft", "basic display", "basic render", "virtual", "vmware", "vbox",
        "virtualbox", "hyper-v", "remote", "parsec", "citrix", "radmin", "teamviewer",
        "iddsample", "indirect display",
    ] {
        if n.contains(skip) {
            return None;
        }
    }
    if n.contains("nvidia") {
        return Some(backend::CUDA);
    }
    if n.contains("intel") {
        if n.contains("arc") || n.contains("iris") || n.contains("xe") || n.contains("graphics") {
            return Some(backend::XPU);
        }
        return None;
    }
    if n.contains("amd") || n.contains("radeon") || n.contains("advanced micro devices") {
        return Some(backend::ROCM);
    }
    Some(backend::OTHER)
}

/// 解析 PowerShell CIM 输出的 `名称|AdapterRAM` 行，返回非 NVIDIA / 其他显卡列表。
pub fn parse_wmi_gpu_output(stdout: &str) -> Vec<GpuInfo> {
    let mut out: Vec<GpuInfo> = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (name, raw_mem) = match line.rsplit_once('|') {
            Some((n, m)) => (n.trim(), m.trim()),
            None => (line, "0"),
        };
        let Some(kind) = classify_controller(name) else { continue };
        if out.iter().any(|g| g.name.eq_ignore_ascii_case(name)) {
            continue;
        }
        let bytes = raw_mem.parse::<f64>().ok().filter(|v| *v > 0.0).unwrap_or(0.0) as u64;
        // WMI AdapterRAM 对独显/核显并不可靠，非 NVIDIA 后端只展示名称，显存标记为未知（0）。
        let memory_mib = if kind == backend::CUDA { bytes / (1024 * 1024) } else { 0 };
        out.push(GpuInfo {
            index: out.len() as u32,
            name: name.to_string(),
            memory_mib,
            backend: kind.to_string(),
        });
    }
    out
}

async fn probe_wmi_gpus() -> Vec<GpuInfo> {
    static WMI_GPUS: tokio::sync::OnceCell<Vec<GpuInfo>> = tokio::sync::OnceCell::const_new();
    WMI_GPUS
        .get_or_init(|| async {
            let script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                $ErrorActionPreference='SilentlyContinue'; \
                Get-CimInstance Win32_VideoController | ForEach-Object { \
                    $n = [string]$_.Name; $m = 0; \
                    try { if ($_.AdapterRAM) { $m = [int64]$_.AdapterRAM } } catch {}; \
                    Write-Output ($n + '|' + $m) \
                }";
            let args = vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                script.to_string(),
            ];
            match run_capture("powershell", &args, None, &[], Duration::from_secs(8)).await {
                Ok(out) if out.code == 0 => parse_wmi_gpu_output(&out.stdout),
                _ => Vec::new(),
            }
        })
        .await
        .clone()
}

/// 探测计算设备：NVIDIA 走 nvidia-smi；其余厂商走系统显示设备（WMI），缓存一次。
/// 显式选择 cuda 时跳过 WMI，保持快速路径。
pub async fn probe_gpus_for(hint: &str) -> Vec<GpuInfo> {
    let mut all = probe_nvidia_gpus().await;
    let h = backend::normalize_device_backend(hint);
    if h != backend::CUDA {
        for g in probe_wmi_gpus().await {
            if g.backend == backend::CUDA && !all.is_empty() {
                continue;
            }
            if all.iter().any(|x| x.name.eq_ignore_ascii_case(&g.name)) {
                continue;
            }
            all.push(g);
        }
    }
    for (i, g) in all.iter_mut().enumerate() {
        g.index = i as u32;
    }
    all
}

/// 模型根目录里「看起来像 LoRA」的权重文件（路径或文件名含 lora / distill / turbo / adapter）。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LoraFileEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub folder: String,
}

fn collect_lora_files(dir: &Path, base: &Path, out: &mut Vec<LoraFileEntry>, depth: usize, budget: &mut u32) {
    if depth > 5 || out.len() >= 200 || *budget == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        if *budget == 0 || out.len() >= 200 {
            break;
        }
        *budget -= 1;
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if ft.is_dir() {
            collect_lora_files(&entry.path(), base, out, depth + 1, budget);
        } else if ft.is_file() {
            let low = name.to_lowercase();
            let ext_ok = low.ends_with(".safetensors") || low.ends_with(".pt") || low.ends_with(".bin");
            if !ext_ok {
                continue;
            }
            let rel = entry
                .path()
                .strip_prefix(base)
                .unwrap_or(&entry.path())
                .to_string_lossy()
                .replace('\\', "/");
            let rel_low = rel.to_lowercase();
            let hint = ["lora", "distill", "turbo", "adapter", "speed"].iter().any(|k| rel_low.contains(k));
            if !hint {
                continue;
            }
            let folder = entry
                .path()
                .parent()
                .and_then(|p| p.strip_prefix(base).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            out.push(LoraFileEntry {
                name,
                path: entry.path().to_string_lossy().to_string(),
                size_bytes: entry.metadata().map(|m| m.len()).unwrap_or(0),
                folder,
            });
        }
    }
}

/// 扫描模型根目录下的 LoRA 候选文件（`*.safetensors` 等，且路径含 lora / distill / turbo / adapter）。
pub fn scan_lora_files(models_dir: &str) -> Vec<LoraFileEntry> {
    let base = Path::new(models_dir.trim());
    if models_dir.trim().is_empty() || !base.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut budget: u32 = 40_000;
    collect_lora_files(base, base, &mut out, 0, &mut budget);
    out.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
    out
}

/// 环境体检：Python / LightX2V / CLI 风格 / GPU / 目录 / 数量统计。
pub async fn scan_env(env: &EnvConfig) -> EnvReport {
    let mut report = EnvReport::default();
    report.cli_mode_setting = if env.cli_mode.trim().is_empty() {
        "auto".to_string()
    } else {
        env.cli_mode.trim().to_string()
    };
    let lx_str = env.lightx2v_dir.trim().to_string();
    let lx_path = PathBuf::from(&lx_str);
    let lx_exists = !lx_str.is_empty() && lx_path.is_dir();
    report.lightx2v_dir = lx_str.clone();
    report.lightx2v_dir_exists = lx_exists;
    let cli_py = lx_path.join("lightx2v").join("utils").join("cli.py").is_file();
    report.cli_py_exists = cli_py;
    report.cli_mode = resolve_cli_mode(&report.cli_mode_setting, &lx_path).to_string();

    let rt = env.runtime_dir.trim();
    let runtime_dir = if rt.is_empty() {
        crate::constants::runtime_dir_default()
    } else {
        PathBuf::from(rt)
    };
    let (mut python_path, mut source) = resolve_python(env);
    report.embedded_python_version = crate::installer::EMBEDDED_PYTHON_VERSION.to_string();
    report.embedded_python_bytes = crate::installer::EMBEDDED_PYTHON_ARCHIVE.len() as u64;
    if !python_path.is_file() {
        // 2.7.1：本机没有任何可用解释器时，首次环境检测就把内嵌的精简 Python 解压出来，
        // 避免「已内置 Python 但运行环境卡仍显示未找到 Python 解释器」。
        let rt_for_extract = runtime_dir.clone();
        match tauri::async_runtime::spawn_blocking(move || crate::installer::ensure_embedded_python(&rt_for_extract)).await {
            Ok(Ok(py)) => {
                python_path = py;
                source = "内置便携 Python".to_string();
            }
            Ok(Err(err)) => report.embedded_python_error = err,
            Err(err) => report.embedded_python_error = format!("解压内置便携 Python 任务失败：{}", err),
        }
    }
    let py_str = python_path.to_string_lossy().to_string();
    let mut probe = PythonProbe {
        resolved: py_str.clone(),
        source: source.clone(),
        exists: python_path.is_file(),
        ..Default::default()
    };
    if probe.exists {
        let (version, origin, lxv, error) = probe_python(&python_path, &lx_path, lx_exists).await;
        probe.version = version;
        probe.lightx2v_origin = origin;
        probe.lightx2v_version = if lxv.is_empty() {
            if lx_exists { find_version_in_init(&lx_path) } else { String::new() }
        } else {
            lxv
        };
        probe.error = error;
    } else if !report.embedded_python_error.is_empty() {
        probe.error = format!("内置精简 Python 解压失败：{}", report.embedded_python_error);
    } else {
        probe.error = "未找到 Python 解释器".to_string();
    }
    report.python = probe;

    let models_str = env.models_dir.trim().to_string();
    report.models_dir_exists = !models_str.is_empty() && Path::new(&models_str).is_dir();
    report.models_dir = models_str.clone();
    if report.models_dir_exists {
        report.model_count = fs::read_dir(&models_str)
            .map(|rd| rd.flatten().filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false)).count())
            .unwrap_or(0);
    }

    let out_str = env.output_dir.trim().to_string();
    report.output_dir = out_str.clone();
    report.output_dir_exists = !out_str.is_empty() && Path::new(&out_str).is_dir();

    if lx_exists {
        report.config_count = scan_configs(&lx_str).len();
    }
    let backend_setting = backend::normalize_device_backend(&env.device_backend);
    report.backend_setting = backend_setting.clone();
    report.gpus = probe_gpus_for(&backend_setting).await;
    let effective_backend = backend::resolve_backend(&backend_setting, &report.gpus);
    report.backend = effective_backend.clone();
    report.backend_label = backend::backend_label(&effective_backend).to_string();
    report.oneapi_detected = backend::oneapi_setvars().is_some();

    // 提示与告警
    let mut warnings: Vec<String> = Vec::new();
    if lx_str.is_empty() {
        warnings.push("未设置 LightX2V 项目目录：请在「环境与设置」中选择 LightX2V 仓库根目录。".to_string());
    } else if !lx_exists {
        warnings.push(format!("LightX2V 项目目录不存在：{}", lx_str));
    } else if !lx_path.join("lightx2v").is_dir() {
        warnings.push("该目录下没有 lightx2v 包：请确认选择的是 LightX2V 仓库根目录（包含 lightx2v/ 与 configs/）。".to_string());
    }
    if !report.python.exists {
        if !report.embedded_python_error.is_empty() {
            warnings.push(format!(
                "内置精简 Python {} 自动解压失败：{}",
                report.embedded_python_version, report.embedded_python_error
            ));
        } else {
            warnings.push("未找到 Python 解释器：请在「环境与设置」中指定 LightX2V 环境的 python.exe。".to_string());
        }
    } else if !report.python.error.is_empty() {
        warnings.push(format!("Python 探测失败：{}", report.python.error));
    } else if lx_exists && report.python.lightx2v_origin.is_empty() && report.python.lightx2v_version.is_empty() {
        warnings.push("当前 Python 环境中未检测到 lightx2v 包：可在该环境执行 pip install -e . 或设置 PYTHONPATH。".to_string());
    }
    if report.cli_mode == "classic" && lx_exists && !cli_py {
        // 自动检测到经典 CLI：这属于正常情况，仅当用户手动设置为新版但缺少 cli.py 时告警。
        if report.cli_mode_setting == "modern" {
            warnings.push("已强制使用新版 CLI 参数风格，但未找到 lightx2v/utils/cli.py：模型生成可能因参数不识别而失败。".to_string());
        }
    }
    if models_str.is_empty() {
        warnings.push("未设置模型根目录：模型库扫描与推荐模型下载需要先在设置中填写。".to_string());
    } else if !report.models_dir_exists {
        warnings.push(format!("模型根目录不存在：{}", models_str));
    }
    if out_str.is_empty() {
        warnings.push("未设置输出目录。".to_string());
    }
    let has_gpu = |kind: &str| report.gpus.iter().any(|g| g.backend == kind);
    if report.gpus.is_empty() && report.backend == backend::CPU && backend_setting == backend::AUTO {
        warnings.push("未检测到 GPU（NVIDIA / Intel Arc / Core Ultra / AMD 均未发现）；自动后端按 CPU 处理，LightX2V 视频生成通常需要 GPU。".to_string());
    }
    match effective_backend.as_str() {
        backend::CUDA if !has_gpu(backend::CUDA) => {
            warnings.push("当前计算后端为 NVIDIA CUDA，但未检测到 NVIDIA GPU（nvidia-smi 不可用）：请检查显卡驱动，或到「环境与设置」切换计算后端。".to_string());
        }
        backend::XPU => {
            if !has_gpu(backend::XPU) {
                warnings.push("当前计算后端为 Intel XPU，但未检测到 Intel Arc / Core Ultra 显卡（系统显示设备中未找到 Intel GPU）：请安装 Intel 显卡驱动，或切换计算后端。".to_string());
            } else if !report.oneapi_detected {
                warnings.push("已检测到 Intel GPU，但未找到 Intel oneAPI（setvars.bat）：LightX2V 的 XPU 适配通常需要 Intel oneAPI Base Toolkit 与官方 Model_Enable_Intel_XPU 配置。".to_string());
            }
        }
        backend::ROCM => {
            warnings.push("当前计算后端为 AMD ROCm：Windows 自动安装器不提供 ROCm 版 PyTorch，请在「环境与设置」指定已配置好的 LightX2V 环境，或手动安装对应 PyTorch。".to_string());
        }
        backend::OTHER => {
            warnings.push("当前计算后端为其他加速卡：请在「环境与设置」指定已配置好的 Python / PyTorch / LightX2V 环境，并在额外环境变量中填写所需变量。".to_string());
        }
        _ => {}
    }
    report.warnings = warnings;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_mode_detection() {
        let dir = std::env::temp_dir().join(format!("lx2v-cli-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(resolve_cli_mode("auto", &dir), "classic");
        fs::create_dir_all(dir.join("lightx2v").join("utils")).unwrap();
        fs::write(dir.join("lightx2v").join("utils").join("cli.py"), "x").unwrap();
        assert_eq!(resolve_cli_mode("auto", &dir), "modern");
        assert_eq!(resolve_cli_mode("classic", &dir), "classic");
        assert_eq!(resolve_cli_mode("modern", &dir), "modern");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_and_model_scan() {
        let dir = std::env::temp_dir().join(format!("lx2v-scan-test-{}", uuid::Uuid::new_v4()));
        let lx = dir.join("LightX2V");
        fs::create_dir_all(lx.join("configs").join("wan")).unwrap();
        fs::write(lx.join("configs").join("wan").join("wan_t2v.json"), "{}").unwrap();
        fs::write(lx.join("configs").join("root.json"), "{}").unwrap();
        let configs = scan_configs(&lx.to_string_lossy());
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].rel, "configs/root.json");
        assert_eq!(configs[1].rel, "configs/wan/wan_t2v.json");
        assert!(configs[1].abs.ends_with("wan_t2v.json"));

        let models = dir.join("models");
        fs::create_dir_all(models.join("Wan2.1-T2V-1.3B").join("sub")).unwrap();
        fs::write(models.join("Wan2.1-T2V-1.3B").join("sub").join("a.safetensors"), vec![0u8; 100]).unwrap();
        fs::write(models.join("Wan2.1-T2V-1.3B").join("config.json"), "{}").unwrap();
        let list = scan_models(&models.to_string_lossy());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Wan2.1-T2V-1.3B");
        assert_eq!(list[0].safetensors_count, 1);
        assert_eq!(list[0].file_count, 2);
        assert!(list[0].has_config_json);
        assert!(list[0].size_bytes >= 100);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lora_file_scan() {
        let dir = std::env::temp_dir().join(format!("lx2v-lora-scan-{}", uuid::Uuid::new_v4()));
        let models = dir.join("models");
        fs::create_dir_all(models.join("Minimax-h3-Turbo")).unwrap();
        fs::create_dir_all(models.join("Wan2.1-T2V-1.3B")).unwrap();
        fs::create_dir_all(models.join("MyLoraPack").join("sub")).unwrap();
        fs::write(models.join("Minimax-h3-Turbo").join("minimax_h3_fl2v_turbo_4step_v1.3_768p_bf16.safetensors"), vec![0u8; 10]).unwrap();
        fs::write(models.join("Wan2.1-T2V-1.3B").join("diffusion_pytorch_model.safetensors"), vec![0u8; 10]).unwrap();
        fs::write(models.join("MyLoraPack").join("sub").join("style.safetensors"), vec![0u8; 20]).unwrap();
        fs::write(models.join("Minimax-h3-Turbo").join("readme.txt"), "x").unwrap();
        let list = scan_lora_files(&models.to_string_lossy());
        assert_eq!(list.len(), 2, "{:?}", list);
        assert!(list.iter().any(|e| e.name == "minimax_h3_fl2v_turbo_4step_v1.3_768p_bf16.safetensors" && e.folder == "Minimax-h3-Turbo"));
        assert!(list.iter().any(|e| e.name == "style.safetensors" && e.folder == "MyLoraPack/sub"));
        // 基础模型权重（路径不含 lora/distill/turbo/adapter）不会混进来
        assert!(!list.iter().any(|e| e.name == "diffusion_pytorch_model.safetensors"));
        assert!(scan_lora_files("").is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_paths() {
        let lx = Path::new("D:/LightX2V");
        assert_eq!(resolve_config_path(lx, "configs/wan/wan_t2v.json"), PathBuf::from("D:/LightX2V/configs/wan/wan_t2v.json"));
        assert_eq!(resolve_config_path(lx, "E:/abs/cfg.json"), PathBuf::from("E:/abs/cfg.json"));
        let abs_model = resolve_model_path(lx, "", "E:/models/m");
        assert_eq!(abs_model, PathBuf::from("E:/models/m"));
    }

    #[test]
    fn wmi_gpu_parsing_classifies_backends() {
        let raw = "Intel(R) Arc(TM) 140V GPU (16GB)|1073741824\r\n\
                   AMD Radeon RX 7900 XTX|25769803776\r\n\
                   NVIDIA GeForce RTX 5060|8589410304\r\n\
                   Microsoft Basic Display Adapter|0\r\n\
                   VMware SVGA 3D|0\r\n";
        let gpus = parse_wmi_gpu_output(raw);
        assert_eq!(gpus.len(), 3, "{:?}", gpus);
        assert_eq!(gpus[0].backend, backend::XPU);
        assert_eq!(gpus[0].memory_mib, 0);
        assert_eq!(gpus[1].backend, backend::ROCM);
        assert_eq!(gpus[2].backend, backend::CUDA);
        assert_eq!(gpus[2].memory_mib, 8191);
        assert!(gpus.iter().all(|g| !g.name.contains("Microsoft") && !g.name.contains("VMware")));
        // 重复设备去重
        let dup = parse_wmi_gpu_output("Intel(R) Arc(TM) 140V GPU|1\nIntel(R) Arc(TM) 140V GPU|1\n");
        assert_eq!(dup.len(), 1);
    }

    #[test]
    fn resolve_python_finds_runtime_portable_python() {
        let dir = std::env::temp_dir().join(format!("lx2v-resolve-py-test-{}", uuid::Uuid::new_v4()));
        let runtime = dir.join("runtime");
        let py_dir = runtime.join("python");
        fs::create_dir_all(&py_dir).unwrap();
        let fake = py_dir.join("python.exe");
        fs::write(&fake, b"fake").unwrap();
        let mut env = EnvConfig::default();
        env.lightx2v_dir = String::new();
        env.python_exe = String::new();
        env.runtime_dir = runtime.to_string_lossy().to_string();
        let (p, source) = resolve_python(&env);
        assert_eq!(p, fake);
        assert_eq!(source, "便携 Python");
        fs::write(py_dir.join(".lx2v-embedded-python"), b"tag").unwrap();
        let (p2, source2) = resolve_python(&env);
        assert_eq!(p2, fake);
        assert_eq!(source2, "内置便携 Python");
        let _ = fs::remove_dir_all(&dir);
    }
}