//! 引擎下载与运行环境自动补齐（「引擎与运行环境」页面后端）。
//!
//! 设计目标：不污染系统 Python —— 所有内容都放在 `<数据目录>\runtime`（用户可改）：
//!   runtime\LightX2V         LightX2V 源码（引擎）
//!   runtime\python           按需解压的内置精简便携 Python 3.12（python-build-standalone 方案 A）
//!   runtime\venv             独立虚拟环境（运行推理所用 python.exe）
//!   runtime\downloads        临时下载 / 解压目录（安装成功后清理压缩包）
//!
//! 5 个步骤：engine → python → venv → torch → lightx2v；每步独立状态（success / skipped / warning / failed），
//! 失败即停止并保留已完成步骤，下次重试时会跳过已完成的部分（幂等）。
//!
//! 2.7.0 / 2.8.2：精简便携 Python 3.12.16 运行时（解压约 37.5 MiB，删除 tkinter/tcl/idlelib/测试扩展/全部 __pycache__，
//! 保留 pip / ensurepip / venv / sqlite3 / ssl）以 tar.xz（9.5 MiB）发布在 GitHub Releases（CNB 备用），
//! **不再内嵌进 exe**；安装引擎且未找到本机可用 Python 3.10–3.12 时才按需下载（固定大小 + SHA-256 校验，
//! `curl -C -` 断点续传；停止 / 退出后保留分片，下次安装继续）。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::backend;
use crate::config::{Config, EnvConfig, InstallPrefs};
use crate::constants;
use crate::engine::{self, GpuInfo};
use crate::log;
use crate::process::{hide_console, kill_tree, run_capture};
use crate::util::{now_ms, strip_ansi};

pub const ENGINE_ZIP_GHPROXY: &str = "https://gh-proxy.com/https://github.com/ModelTC/LightX2V/archive/refs/heads/main.zip";
pub const ENGINE_ZIP_GITEE: &str = "https://gitee.com/dulang104/LightX2V/repository/archive/main.zip";
pub const ENGINE_ZIP_GITHUB: &str = "https://github.com/ModelTC/LightX2V/archive/refs/heads/main.zip";
/// 2.8.2：精简便携 Python 3.12.16 运行时归档（tar.xz，方案 A；由
/// `src-tauri/scripts/build_python_runtime.py` 生成，可复现）发布在 Releases，不再 include_bytes 进 exe。
/// 安装引擎时未找到本机 Python 3.10–3.12 才按需下载：GitHub 默认、CNB 备用、gh-proxy 兜底；
/// 归档固定大小与 SHA-256 校验，下载到 `<runtime_dir>\downloads\` 并用 curl -C - 断点续传。
pub const PORTABLE_PYTHON_VERSION: &str = "3.12.16";
pub const PORTABLE_PYTHON_ARCHIVE_NAME: &str = "python312-runtime-3.12.16-trimA-v1.tar.xz";
pub const PORTABLE_PYTHON_ARCHIVE_BYTES: u64 = 9_980_896;
pub const PORTABLE_PYTHON_ARCHIVE_SHA256: &str =
    "e4eadaa41b7e30490fd5b22c20f9e044adc44f98b371a9d5a244e2bd1139d11c";
pub const PORTABLE_PYTHON_URL_GITHUB: &str =
    "https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/latest/download/python312-runtime-3.12.16-trimA-v1.tar.xz";
pub const PORTABLE_PYTHON_URL_CNB: &str =
    "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/releases/latest/download/python312-runtime-3.12.16-trimA-v1.tar.xz";
pub const PORTABLE_PYTHON_URL_GHPROXY: &str =
    "https://gh-proxy.com/https://github.com/MagicCheshireMeow/LightX2V-Studio/releases/latest/download/python312-runtime-3.12.16-trimA-v1.tar.xz";
const PORTABLE_PYTHON_TAG: &str = "embedded-python-3.12.16-trimA-v1";
const PORTABLE_PYTHON_MARKER: &str = ".lx2v-embedded-python";
const PORTABLE_PYTHON_UA: &str = concat!("LightX2V-Studio/", env!("CARGO_PKG_VERSION"));

const CANCELLED_MARKER: &str = "__install_cancelled__";

pub const STEPS: [(&str, &str); 5] = [
    ("engine", "下载 / 更新 LightX2V 引擎源码"),
    ("python", "准备基础 Python（3.10–3.12）"),
    ("venv", "创建独立虚拟环境 venv"),
    ("torch", "安装 PyTorch（按后端选择 CUDA / XPU / CPU）"),
    ("lightx2v", "安装 LightX2V 及依赖（pip install -e）"),
];

#[derive(Deserialize, Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct InstallOptions {
    pub engine_dir: String,
    pub runtime_dir: String,
    pub engine_source: String,
    pub custom_engine_url: String,
    pub torch_cuda: String,
    pub torch_mirror: String,
    pub pypi_mirror: String,
    pub custom_pypi_url: String,
    pub base_python: String,
    pub force_engine: bool,
    pub reinstall: bool,
    pub skip_torch: bool,
    pub skip_lightx2v: bool,
}

impl InstallOptions {
    fn normalize(&mut self) {
        if self.engine_dir.trim().is_empty() {
            self.engine_dir = constants::engine_dir_default().to_string_lossy().to_string();
        }
        if self.runtime_dir.trim().is_empty() {
            self.runtime_dir = constants::runtime_dir_default().to_string_lossy().to_string();
        }
        if self.engine_source.trim().is_empty() {
            self.engine_source = "ghproxy".into();
        }
        if self.torch_cuda.trim().is_empty() {
            self.torch_cuda = "auto".into();
        }
        if self.torch_mirror.trim().is_empty() {
            self.torch_mirror = "nju".into();
        }
        if self.pypi_mirror.trim().is_empty() {
            self.pypi_mirror = "tuna".into();
        }
        self.engine_dir = self.engine_dir.trim().to_string();
        self.runtime_dir = self.runtime_dir.trim().to_string();
        self.custom_engine_url = self.custom_engine_url.trim().to_string();
        self.custom_pypi_url = self.custom_pypi_url.trim().to_string();
        self.base_python = self.base_python.trim().to_string();
    }
}

/// 2.6.0：安装任务持久化（install-task.json）。
/// - running：安装进行中；进程被退出/崩溃打断后，下次启动读取为 interrupted 并自动继续安装
/// - paused：用户主动停止（不自动继续，但已下载的引擎 zip 会保留，重新安装时 curl -C - 续传）
/// - failed / success：终态，不自动继续
const INSTALL_TASK_FILE: &str = "install-task.json";

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
struct InstallTaskRecord {
    state: String,
    opts: InstallOptions,
    updated_at: i64,
}

fn install_task_path() -> PathBuf {
    constants::data_dir().join(INSTALL_TASK_FILE)
}

fn write_install_task(state: &str, opts: &InstallOptions) {
    let rec = InstallTaskRecord { state: state.to_string(), opts: opts.clone(), updated_at: now_ms() };
    if let Ok(json) = serde_json::to_string_pretty(&rec) {
        let _ = fs::write(install_task_path(), json);
    }
}

fn read_install_task() -> Option<InstallTaskRecord> {
    fs::read_to_string(install_task_path())
        .ok()
        .and_then(|s| serde_json::from_str::<InstallTaskRecord>(&s).ok())
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstallStep {
    pub id: String,
    pub title: String,
    /// pending | running | success | skipped | warning | failed
    pub status: String,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct InstallLogLine {
    pub seq: u64,
    pub ts: i64,
    pub stream: String,
    pub line: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstallStateView {
    /// idle | running | success | failed | cancelled
    pub state: String,
    pub run_id: String,
    pub steps: Vec<InstallStep>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub error: String,
    pub seq: u64,
    pub env_applied: bool,
    pub log_tail: Vec<InstallLogLine>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BasePythonInfo {
    pub path: String,
    pub version: String,
    pub ok: bool,
    pub note: String,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub engine_dir: String,
    pub engine_exists: bool,
    pub engine_version: String,
    pub engine_has_git: bool,
    pub runtime_dir: String,
    pub venv_dir: String,
    pub venv_python: String,
    pub venv_exists: bool,
    pub python_version: String,
    pub torch_installed: bool,
    pub torch_version: String,
    pub torch_cuda: String,
    pub torch_cuda_available: bool,
    /// Intel XPU torch 构建标识（torch.version.xpu），非 XPU 构建为空。
    pub torch_xpu: String,
    pub torch_xpu_available: bool,
    pub lx_installed: bool,
    pub lx_version: String,
    pub lx_origin: String,
    pub base_python: BasePythonInfo,
    pub portable_python: String,
    /// 2.8.2：按需下载的精简便携 Python 版本与归档字节数（用于界面展示与测试断言）
    pub portable_python_version: String,
    pub portable_python_bytes: u64,
    pub gpus: Vec<GpuInfo>,
    pub backend_setting: String,
    pub backend: String,
    pub backend_label: String,
    pub oneapi_detected: bool,
    pub recommended_torch_cuda: String,
    pub free_space_gb: f64,
    /// 引擎源码存在 且 独立环境的 Python 中已能导入 lightx2v
    pub ready: bool,
    /// 当前「环境与设置」是否已指向这套独立环境
    pub env_using_managed: bool,
    pub running: bool,
}

// ============================ 纯函数（可单测） ============================

/// 引擎源码下载地址（custom 支持 http(s) URL 或本地 zip 路径，原样返回）。
pub fn engine_source_url(source: &str, custom: &str) -> String {
    match source.trim() {
        "gitee" => ENGINE_ZIP_GITEE.to_string(),
        "github" => ENGINE_ZIP_GITHUB.to_string(),
        "custom" => custom.trim().to_string(),
        _ => ENGINE_ZIP_GHPROXY.to_string(),
    }
}

/// PyTorch 下载索引（PEP 503 index，可直接给 pip --index-url）。
/// Intel XPU 使用 PyTorch 官方 xpu 索引；CUDA / CPU 按所选国内镜像生成。
pub fn torch_index_url(target: &str, mirror: &str) -> Result<String, String> {
    backend::torch_index_url(target, mirror)
}

/// 给定实际后端推荐 PyTorch 目标：CUDA → cu128；XPU → xpu；ROCm/其他 → manual；CPU → cpu。
pub fn recommended_torch_cuda(backend_id: &str) -> String {
    backend::recommended_torch_cuda(backend_id)
}

/// 解析最终 PyTorch 目标：auto 跟随后端；显式 cu*/xpu/cpu 优先。
pub fn resolve_torch_cuda(setting: &str, backend_id: &str) -> String {
    backend::resolve_torch_cuda(setting, backend_id)
}

/// 已安装的 torch 构建是否匹配目标（CUDA 看 torch.version.cuda，XPU 看 torch.version.xpu，CPU 两者皆空）。
pub fn torch_target_matches(torch_cuda: &str, torch_xpu: &str, wanted: &str) -> bool {
    backend::torch_target_matches(torch_cuda, torch_xpu, wanted)
}

fn torch_target_label(target: &str) -> String {
    match target.trim().to_ascii_lowercase().as_str() {
        "xpu" => "Intel XPU".to_string(),
        "cpu" => "CPU 版".to_string(),
        "manual" => "手动配置".to_string(),
        t if t.starts_with("cu") => format!("CUDA {}", &t[2..]),
        other => other.to_string(),
    }
}

/// PyPI 源地址；`official` 返回 Ok(None)（使用 pip 默认源）。
pub fn pypi_index_url(mirror: &str, custom: &str) -> Result<Option<String>, String> {
    match mirror.trim() {
        "tuna" => Ok(Some("https://pypi.tuna.tsinghua.edu.cn/simple".to_string())),
        "aliyun" => Ok(Some("https://mirrors.aliyun.com/pypi/simple/".to_string())),
        "official" => Ok(None),
        "custom" => {
            let url = custom.trim();
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                return Err("自定义 PyPI 源需为 http(s):// 开头的地址".to_string());
            }
            Ok(Some(url.to_string()))
        }
        other => Err(format!("不支持的 PyPI 源：{}", other)),
    }
}

/// 解析 `x.y.z` 版本号的前两段。
pub fn parse_major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    Some((major, minor))
}

/// LightX2V 官方支持 Python 3.10–3.12（pyproject: >=3.10，Windows 文档推荐 3.12）。
pub fn is_supported_python(version: &str) -> bool {
    matches!(parse_major_minor(version), Some((3, minor)) if (10..=12).contains(&minor))
}

/// 解析 `curl --progress-bar`（`-#`）输出的百分比，如 `##### 42.3%` → 42.3。
pub fn parse_curl_percent(line: &str) -> Option<f64> {
    let idx = line.rfind('%')?;
    let before = &line[..idx];
    if !before.contains('#') {
        return None;
    }
    let mut num_rev: Vec<char> = Vec::new();
    for c in before.chars().rev() {
        if c.is_ascii_digit() || c == '.' {
            num_rev.push(c);
        } else {
            break;
        }
    }
    if num_rev.is_empty() {
        return None;
    }
    let num: String = num_rev.into_iter().rev().collect();
    num.parse::<f64>().ok().filter(|v| (0.0..=100.0).contains(v))
}

/// torch.version.cuda（如 "12.8"）是否匹配目标 CUDA 档位（如 "cu128" → "12.8"）。

fn build_probe_script() -> &'static str {
    PROBE_RUNTIME
}

const PROBE_RUNTIME: &str = r#"import sys
import importlib.util
print('VERSION=' + sys.version.split()[0])
try:
    import torch
    print('TORCH=' + str(torch.__version__))
    print('TORCH_CUDA=' + str(torch.version.cuda or ''))
    try:
        print('CUDA_AVAIL=' + ('1' if torch.cuda.is_available() else '0'))
    except Exception:
        print('CUDA_AVAIL=0')
    try:
        print('TORCH_XPU=' + str(getattr(torch.version, 'xpu', '') or ''))
    except Exception:
        print('TORCH_XPU=')
    try:
        print('XPU_AVAIL=' + ('1' if hasattr(torch, 'xpu') and torch.xpu.is_available() else '0'))
    except Exception:
        print('XPU_AVAIL=0')
except Exception as exc:
    print('TORCH=')
    print('TORCH_ERR=' + str(exc).replace('\n', ' ')[:300])
    print('TORCH_XPU=')
    print('XPU_AVAIL=0')
try:
    spec = importlib.util.find_spec('lightx2v')
    print('ORIGIN=' + ((spec.origin or '') if spec else ''))
except Exception:
    print('ORIGIN=')
try:
    import importlib.metadata as m
    print('LXV=' + m.version('lightx2v'))
except Exception:
    pass
try:
    print('HFHUB=' + ('1' if importlib.util.find_spec('huggingface_hub') is not None else '0'))
except Exception:
    print('HFHUB=0')
try:
    print('MODELSCOPE=' + ('1' if importlib.util.find_spec('modelscope') is not None else '0'))
except Exception:
    print('MODELSCOPE=0')
"#;

#[derive(Default, Debug, Clone)]
struct RuntimeProbe {
    version: String,
    torch: String,
    torch_cuda: String,
    cuda_avail: bool,
    torch_xpu: String,
    xpu_avail: bool,
    origin: String,
    lxv: String,
    torch_error: String,
    /// 2.9.2: venv 内是否可导入 huggingface_hub / modelscope（模型下载 CLI 依赖）
    hfhub: bool,
    modelscope: bool,
}

fn parse_runtime_probe(stdout: &str) -> RuntimeProbe {
    let mut p = RuntimeProbe::default();
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("VERSION=") {
            p.version = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("TORCH=") {
            p.torch = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("TORCH_CUDA=") {
            p.torch_cuda = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("CUDA_AVAIL=") {
            p.cuda_avail = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("TORCH_XPU=") {
            p.torch_xpu = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("XPU_AVAIL=") {
            p.xpu_avail = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("ORIGIN=") {
            p.origin = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("LXV=") {
            p.lxv = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("TORCH_ERR=") {
            p.torch_error = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("HFHUB=") {
            p.hfhub = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("MODELSCOPE=") {
            p.modelscope = v.trim() == "1";
        }
    }
    p
}

fn read_engine_version(dir: &Path) -> String {
    if let Ok(text) = fs::read_to_string(dir.join("lightx2v").join("__init__.py")) {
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
    }
    if let Ok(text) = fs::read_to_string(dir.join("pyproject.toml")) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("version") {
                if let Some(v) = trimmed.split('=').nth(1) {
                    let value = v.trim().trim_matches(|c| c == '"' || c == '\'');
                    if !value.is_empty() {
                        return value.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

#[cfg(windows)]
fn free_space_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDiskFreeSpaceExW(
            lpDirectoryName: *const u16,
            lpFreeBytesAvailableToCaller: *mut u64,
            lpTotalNumberOfBytes: *mut u64,
            lpTotalNumberOfFreeBytes: *mut u64,
        ) -> i32;
    }
    let mut probe = dir.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            break;
        }
    }
    if !probe.exists() {
        return None;
    }
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free: u64 = 0;
    let mut total: u64 = 0;
    let mut free2: u64 = 0;
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut free2) };
    if ok != 0 {
        Some(free)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn free_space_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// 2.6.0：模型库显示目标磁盘可用空间（0 表示无法获取）
pub fn disk_free_bytes(dir: &Path) -> u64 {
    free_space_bytes(dir).unwrap_or(0)
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn move_dir(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败：{}", parent.display(), e))?;
    }
    if dst.exists() {
        fs::remove_dir_all(dst).map_err(|e| format!("清理旧目录 {} 失败：{}", dst.display(), e))?;
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir_all(src, dst).map_err(|e| format!("复制目录到 {} 失败：{}", dst.display(), e))?;
    let _ = fs::remove_dir_all(src);
    Ok(())
}

/// 精简 Python 解压 / 复用时的进程内互斥，避免安装步骤并发解压同一目录。
static PORTABLE_PYTHON_LOCK: Mutex<()> = Mutex::new(());

fn portable_python_version_of(py: &Path) -> Result<String, String> {
    let out = std::process::Command::new(py)
        .args(["-c", "import sys;print(sys.version.split()[0])"])
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .map_err(|e| format!("无法运行精简 Python {}：{}", py.display(), e))?;
    if !out.status.success() {
        return Err(format!(
            "精简 Python 版本检测失败（退出码 {}）：{}",
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let version = String::from_utf8_lossy(&out.stdout)
        .trim()
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .to_string();
    if version.is_empty() {
        return Err("精简 Python 版本检测失败：未输出版本号".to_string());
    }
    Ok(version)
}

pub fn portable_python_archive_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("downloads").join(PORTABLE_PYTHON_ARCHIVE_NAME)
}

/// 已解压的精简便携 Python 可复用（带标记或版本正确）时返回 python.exe。
pub fn existing_portable_python(runtime_dir: &Path) -> Option<PathBuf> {
    let target = runtime_dir.join("python");
    let py = target.join("python.exe");
    if !py.is_file() {
        return None;
    }
    let marked = target.join(PORTABLE_PYTHON_MARKER).is_file();
    let version_ok = marked
        || portable_python_version_of(&py)
            .map(|v| v == PORTABLE_PYTHON_VERSION)
            .unwrap_or(false);
    if version_ok { Some(py) } else { None }
}

/// 计算文件 SHA-256（小写十六进制），用于校验下载的精简 Python 运行时归档。
fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{:02x}", b)).collect())
}

fn portable_python_archive_matches(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() == PORTABLE_PYTHON_ARCHIVE_BYTES)
        .unwrap_or(false)
        && sha256_file(path)
            .map(|h| h.eq_ignore_ascii_case(PORTABLE_PYTHON_ARCHIVE_SHA256))
            .unwrap_or(false)
}

fn portable_python_download_urls(runtime_dir: &Path) -> Vec<String> {
    let mut urls = vec![
        PORTABLE_PYTHON_URL_GITHUB.to_string(),
        PORTABLE_PYTHON_URL_CNB.to_string(),
        PORTABLE_PYTHON_URL_GHPROXY.to_string(),
    ];
    let marker = partial_marker(&portable_python_archive_path(runtime_dir));
    if let Ok(prev) = fs::read_to_string(&marker) {
        let prev = prev.trim().to_string();
        if let Some(pos) = urls.iter().position(|u| u == &prev) {
            if pos > 0 {
                let item = urls.remove(pos);
                urls.insert(0, item);
            }
        }
    }
    urls
}

fn portable_python_curl_args(archive: &Path, url: &str) -> Vec<String> {
    vec![
        "-L".to_string(),
        "--fail".to_string(),
        // 断点续传：从已有未完成归档的大小继续下载；网络抖动由 curl 自动重试
        "-C".to_string(),
        "-".to_string(),
        "--retry".to_string(),
        "5".to_string(),
        "--retry-delay".to_string(),
        "2".to_string(),
        "--connect-timeout".to_string(),
        "20".to_string(),
        "--max-time".to_string(),
        "1800".to_string(),
        "--progress-bar".to_string(),
        "-A".to_string(),
        PORTABLE_PYTHON_UA.to_string(),
        "-o".to_string(),
        archive.to_string_lossy().to_string(),
        url.to_string(),
    ]
}

/// 用已下载的 `python312-runtime-3.12.16-trimA-v1.tar.xz` 解压并校验 `<runtime_dir>\python`（幂等）。
///
/// - 已存在 `runtime\python\python.exe` 且版本正确时直接复用，不覆盖用户自备的便携 Python；
/// - 解压前校验归档大小与 SHA-256；成功后清理归档与临时目录；
/// - 解压失败时清理临时目录并返回可读原因，不留下半成品。
pub fn extract_portable_python_archive(runtime_dir: &Path) -> Result<PathBuf, String> {
    let _guard = PORTABLE_PYTHON_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(py) = existing_portable_python(runtime_dir) {
        return Ok(py);
    }
    let archive = portable_python_archive_path(runtime_dir);
    if !archive.is_file() {
        return Err(format!(
            "精简 Python {} 运行时归档尚未下载（{}）；请重新点击安装，下载会自动从断点续传",
            PORTABLE_PYTHON_VERSION,
            archive.display()
        ));
    }
    if !portable_python_archive_matches(&archive) {
        let actual = fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(partial_marker(&archive));
        return Err(format!(
            "精简 Python 运行时归档大小或 SHA-256 校验失败（期望 {} 字节 / {}，实际 {} 字节），已删除损坏文件；重新安装会重新下载",
            PORTABLE_PYTHON_ARCHIVE_BYTES, PORTABLE_PYTHON_ARCHIVE_SHA256, actual
        ));
    }

    let downloads = runtime_dir.join("downloads");
    fs::create_dir_all(&downloads).map_err(|e| format!("创建下载缓存目录失败：{}", e))?;
    let extract = downloads.join("py-extract");
    let _ = fs::remove_dir_all(&extract);
    if let Err(e) = fs::create_dir_all(&extract) {
        return Err(format!("创建解压目录失败：{}", e));
    }

    let out = match std::process::Command::new("tar.exe")
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&extract)
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            let _ = fs::remove_dir_all(&extract);
            return Err(format!(
                "解压精简 Python 失败（无法运行系统 tar.exe；需要 Windows 10 1803+ 的 bsdtar）：{}",
                e
            ));
        }
    };
    if !out.status.success() {
        let _ = fs::remove_dir_all(&extract);
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(partial_marker(&archive));
        let err_tail: String = String::from_utf8_lossy(&out.stderr)
            .trim()
            .chars()
            .rev()
            .take(300)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        return Err(format!(
            "解压精简 Python 失败（tar 退出码 {}）：{}；请确认系统 tar.exe 支持 .xz（Windows 10 1803+ 自带 bsdtar）；也可在「基础 Python」中指定已安装的 Python 3.10–3.12 后重试",
            out.status.code().unwrap_or(-1),
            err_tail
        ));
    }

    let target = runtime_dir.join("python");
    let src = if extract.join("python").join("python.exe").is_file() {
        extract.join("python")
    } else if extract.join("python.exe").is_file() {
        extract.clone()
    } else {
        let _ = fs::remove_dir_all(&extract);
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(partial_marker(&archive));
        return Err("精简 Python 归档结构异常：未找到 python.exe".to_string());
    };
    if let Err(e) = move_dir(&src, &target) {
        let _ = fs::remove_dir_all(&extract);
        return Err(format!(
            "写入精简 Python 目录失败（请先关闭占用该目录的进程）：{}",
            e
        ));
    }
    let _ = fs::write(
        target.join(PORTABLE_PYTHON_MARKER),
        format!("{}\n", PORTABLE_PYTHON_TAG),
    );
    let _ = fs::remove_dir_all(&extract);
    let _ = fs::remove_file(&archive);
    let _ = fs::remove_file(partial_marker(&archive));

    let py = target.join("python.exe");
    if !py.is_file() {
        return Err("精简 Python 解压后未找到 python.exe".to_string());
    }
    match portable_python_version_of(&py) {
        Ok(ver) if ver == PORTABLE_PYTHON_VERSION => Ok(py),
        Ok(ver) => {
            let _ = fs::remove_dir_all(&target);
            Err(format!(
                "精简 Python 版本异常：{}（期望 Python {}）",
                ver, PORTABLE_PYTHON_VERSION
            ))
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&target);
            Err(e)
        }
    }
}

fn find_single_root(dir: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                dirs.push(e.path());
            }
        }
    }
    if dirs.len() == 1 {
        Some(dirs.remove(0))
    } else {
        None
    }
}

// ============================ 状态探测 ============================

/// 基础 Python（尤其是内置精简便携 Python）的环境变量：禁止写 .pyc，避免删掉的 __pycache__ 重新长回来。
fn base_python_envs() -> Vec<(String, String)> {
    vec![
        ("PYTHONIOENCODING".to_string(), "utf-8".to_string()),
        ("PYTHONUTF8".to_string(), "1".to_string()),
        ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
    ]
}

async fn probe_python_version(py: &Path) -> Option<String> {
    let args = vec!["-c".to_string(), "import sys;print(sys.version.split()[0])".to_string()];
    let out = run_capture(&py.to_string_lossy(), &args, None, &base_python_envs(), Duration::from_secs(10)).await.ok()?;
    if out.code != 0 {
        return None;
    }
    let v = out.stdout.trim().lines().last().unwrap_or("").trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 2.9.2：运行时探测参数。调用方绝不注入引擎源码目录：
/// 旧实现把 engine_dir 放进 PYTHONPATH，导致 `importlib.util.find_spec('lightx2v')` 总能命中源码目录，
/// 把「未安装」误判为「已安装」——第 5 步被跳过，venv 里实际没有 lightx2v 及其依赖
/// （huggingface_hub 等），随后模型下载 / 推理以 ModuleNotFoundError 失败。
/// `-I`（隔离模式）忽略外部 PYTHONPATH / 用户 site 与当前目录，只认 venv 自己安装的包；
/// `-B` 不写字节码；`-X utf8` 让含中文的路径正常输出。
fn probe_args() -> Vec<String> {
    vec![
        "-I".to_string(),
        "-B".to_string(),
        "-X".to_string(),
        "utf8".to_string(),
        "-c".to_string(),
        build_probe_script().to_string(),
    ]
}

async fn probe_runtime(py: &Path) -> RuntimeProbe {
    let args = probe_args();
    match run_capture(&py.to_string_lossy(), &args, None, &[], Duration::from_secs(60)).await {
        Ok(out) => parse_runtime_probe(&out.stdout),
        Err(err) => RuntimeProbe {
            torch_error: err,
            ..Default::default()
        },
    }
}

/// 找出可用于创建 venv 的基础 Python（3.10–3.12）。找不到时 ok=false（安装时会解压内置精简便携 Python）。
pub async fn find_base_python(base_pref: &str, env: &EnvConfig, runtime_dir: &Path, venv_python: &Path) -> BasePythonInfo {
    let mut cands: Vec<(PathBuf, String)> = Vec::new();
    if !base_pref.trim().is_empty() {
        cands.push((PathBuf::from(base_pref.trim()), "安装选项指定".to_string()));
    }
    let portable_dir = runtime_dir.join("python");
    let portable_note = if portable_dir.join(PORTABLE_PYTHON_MARKER).is_file() {
        "精简便携 Python（已解压）"
    } else {
        "便携 Python（已解压）"
    };
    cands.push((portable_dir.join("python.exe"), portable_note.to_string()));
    let (py, src) = engine::resolve_python(env);
    if py.is_file() {
        cands.push((py, format!("自动探测（{}）", src)));
    }
    for base in engine::env_bases() {
        cands.push((base.join("python.exe"), "Conda base".to_string()));
        cands.push((base.join("envs").join("lightx2v").join("python.exe"), "Conda 环境 lightx2v".to_string()));
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    for (path, note) in cands {
        if !path.is_file() {
            continue;
        }
        let key = path.to_string_lossy().to_lowercase();
        if seen.iter().any(|p| p.to_string_lossy().to_lowercase() == key) {
            continue;
        }
        if path.to_string_lossy().eq_ignore_ascii_case(&venv_python.to_string_lossy()) {
            continue;
        }
        seen.push(path.clone());
        if let Some(ver) = probe_python_version(&path).await {
            if is_supported_python(&ver) {
                return BasePythonInfo {
                    path: path.to_string_lossy().to_string(),
                    version: ver,
                    ok: true,
                    note,
                };
            }
        }
    }
    BasePythonInfo {
        path: String::new(),
        version: String::new(),
        ok: false,
        note: "未找到 Python 3.10–3.12（安装时将按需下载精简便携 Python 3.12）".to_string(),
    }
}

/// 环境状态检测（「引擎与运行环境」页面）。
pub async fn engine_status(env: &EnvConfig, prefs: &InstallPrefs, installer: &Installer) -> EngineStatus {
    let mut engine_dir = env.engine_dir.trim().to_string();
    if engine_dir.is_empty() {
        engine_dir = constants::engine_dir_default().to_string_lossy().to_string();
    }
    let mut runtime_dir = env.runtime_dir.trim().to_string();
    if runtime_dir.is_empty() {
        runtime_dir = constants::runtime_dir_default().to_string_lossy().to_string();
    }
    let engine_path = PathBuf::from(&engine_dir);
    let runtime_path = PathBuf::from(&runtime_dir);
    let venv_dir = runtime_path.join("venv");
    let venv_py = venv_dir.join("Scripts").join("python.exe");
    let mut st = EngineStatus::default();
    st.engine_dir = engine_dir.clone();
    st.runtime_dir = runtime_dir.clone();
    st.venv_dir = venv_dir.to_string_lossy().to_string();
    st.venv_python = venv_py.to_string_lossy().to_string();
    st.engine_exists = engine_path.join("lightx2v").is_dir();
    st.engine_has_git = engine_path.join(".git").is_dir();
    if st.engine_exists {
        st.engine_version = read_engine_version(&engine_path);
    }
    st.venv_exists = venv_py.is_file();
    let portable = runtime_path.join("python").join("python.exe");
    st.portable_python = if portable.is_file() { portable.to_string_lossy().to_string() } else { String::new() };
    st.portable_python_version = PORTABLE_PYTHON_VERSION.to_string();
    st.portable_python_bytes = PORTABLE_PYTHON_ARCHIVE_BYTES;
    let backend_setting = backend::normalize_device_backend(&env.device_backend);
    st.backend_setting = backend_setting.clone();
    st.gpus = engine::probe_gpus_for(&backend_setting).await;
    let eff_backend = backend::resolve_backend(&backend_setting, &st.gpus);
    st.backend = eff_backend.clone();
    st.backend_label = backend::backend_label(&eff_backend).to_string();
    st.oneapi_detected = backend::oneapi_setvars().is_some();
    st.recommended_torch_cuda = recommended_torch_cuda(&eff_backend);
    st.free_space_gb = free_space_bytes(&engine_path).map(|b| (b as f64) / 1024.0 / 1024.0 / 1024.0).unwrap_or(0.0);

    if st.venv_exists {
        let probe = probe_runtime(&venv_py).await;
        st.python_version = probe.version.clone();
        st.torch_installed = !probe.torch.is_empty();
        st.torch_version = probe.torch.clone();
        st.torch_cuda = probe.torch_cuda.clone();
        st.torch_cuda_available = probe.cuda_avail;
        st.torch_xpu = probe.torch_xpu.clone();
        st.torch_xpu_available = probe.xpu_avail;
        st.lx_installed = !probe.origin.is_empty() || !probe.lxv.is_empty();
        st.lx_origin = probe.origin.clone();
        st.lx_version = if probe.lxv.is_empty() { st.engine_version.clone() } else { probe.lxv.clone() };
    }

    st.base_python = find_base_python(&prefs.base_python, env, &runtime_path, &venv_py).await;
    st.ready = st.engine_exists && st.lx_installed;
    let cfg_lx = env.lightx2v_dir.trim();
    let cfg_py = env.python_exe.trim();
    st.env_using_managed = !cfg_lx.is_empty()
        && Path::new(cfg_lx).to_string_lossy().eq_ignore_ascii_case(&engine_dir)
        && !cfg_py.is_empty()
        && Path::new(cfg_py).to_string_lossy().eq_ignore_ascii_case(st.venv_python.as_str());
    st.running = installer.is_running().await;
    st
}

// ============================ 安装器运行时 ============================

struct InstallInner {
    state: String,
    run_id: String,
    steps: Vec<InstallStep>,
    started_at: i64,
    ended_at: Option<i64>,
    error: String,
    seq: u64,
    log_tail: Vec<InstallLogLine>,
    cancel: bool,
    env_applied: bool,
}

pub struct Installer {
    app: AppHandle,
    inner: tokio::sync::Mutex<InstallInner>,
    pid: std::sync::Mutex<Option<u32>>,
    /// 当前 / 最近一次安装选项；用于退出时写 interrupted 记录与用户停止时写 paused 记录
    last_opts: std::sync::Mutex<Option<InstallOptions>>,
    /// 启动时从 install-task.json 读取到的、上次退出时仍处于 running 的安装任务（自动继续）
    resume_opts: std::sync::Mutex<Option<InstallOptions>>,
}

impl Installer {
    pub fn new(app: AppHandle) -> Arc<Self> {
        let steps: Vec<InstallStep> = STEPS
            .iter()
            .map(|(id, title)| InstallStep {
                id: id.to_string(),
                title: title.to_string(),
                status: "pending".to_string(),
                message: String::new(),
            })
            .collect();
        let resume_opts = read_install_task().and_then(|rec| {
            if rec.state == "running" || rec.state == "interrupted" {
                Some(rec.opts)
            } else {
                None
            }
        });
        Arc::new(Installer {
            app,
            inner: tokio::sync::Mutex::new(InstallInner {
                state: "idle".to_string(),
                run_id: String::new(),
                steps,
                started_at: 0,
                ended_at: None,
                error: String::new(),
                seq: 0,
                log_tail: Vec::new(),
                cancel: false,
                env_applied: false,
            }),
            pid: std::sync::Mutex::new(None),
            last_opts: std::sync::Mutex::new(None),
            resume_opts: std::sync::Mutex::new(resume_opts),
        })
    }

    /// 2.9.2 追加修正：安装任务是否仍在运行（启动恢复时用于等待安装完成后再自动续传模型下载）。
    pub async fn is_running(&self) -> bool {
        self.inner.lock().await.state == "running"
    }

    /// 取出上次应用退出时中断的安装任务（仅一次；自动续装由 setup 启动）。
    pub fn take_resume_opts(&self) -> Option<InstallOptions> {
        self.resume_opts.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    /// 应用退出时调用：结束仍在运行的安装子进程，并把任务标记为 interrupted 供下次启动自动继续。
    pub fn kill_current_blocking(&self) {
        let had_opts = self.last_opts.lock().unwrap_or_else(|p| p.into_inner()).take();
        let pid = self.pid.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(opts) = had_opts {
            write_install_task("interrupted", &opts);
        }
        if let Some(pid) = pid {
            kill_tree(pid);
        }
    }

    fn view(inner: &InstallInner, with_log: bool) -> InstallStateView {
        InstallStateView {
            state: inner.state.clone(),
            run_id: inner.run_id.clone(),
            steps: inner.steps.clone(),
            started_at: inner.started_at,
            ended_at: inner.ended_at,
            error: inner.error.clone(),
            seq: inner.seq,
            env_applied: inner.env_applied,
            log_tail: if with_log { inner.log_tail.clone() } else { Vec::new() },
        }
    }

    pub async fn state_view(&self) -> InstallStateView {
        let inner = self.inner.lock().await;
        Self::view(&inner, true)
    }

    async fn emit_state_locked(&self, inner: &InstallInner) {
        let view = Self::view(inner, false);
        let _ = self.app.emit("install-state", view);
    }

    async fn push_log(&self, stream: &str, line: &str) {
        let line = line.trim_end();
        if line.is_empty() {
            return;
        }
        let log_path = constants::install_log_path();
        let prefix = if stream == "stderr" { "[stderr] " } else { "" };
        log::append_run_line(&log_path, &format!("{}{}", prefix, line));
        let ts = now_ms();
        let mut inner = self.inner.lock().await;
        inner.seq += 1;
        let seq = inner.seq;
        inner.log_tail.push(InstallLogLine {
            seq,
            ts,
            stream: stream.to_string(),
            line: line.to_string(),
        });
        if inner.log_tail.len() > 4000 {
            let drain = inner.log_tail.len() - 4000;
            inner.log_tail.drain(0..drain);
        }
        let payload = InstallLogLine {
            seq,
            ts,
            stream: stream.to_string(),
            line: line.to_string(),
        };
        let _ = self.app.emit("install-log", payload);
    }

    async fn set_step(&self, id: &str, status: &str, message: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(step) = inner.steps.iter_mut().find(|s| s.id == id) {
            step.status = status.to_string();
            step.message = message.to_string();
        }
        self.emit_state_locked(&inner).await;
    }

    async fn set_running_message(&self, id: &str, message: &str) {
        let mut inner = self.inner.lock().await;
        if let Some(step) = inner.steps.iter_mut().find(|s| s.id == id) {
            step.message = message.to_string();
        }
        self.emit_state_locked(&inner).await;
    }

    async fn is_cancelled(&self) -> bool {
        self.inner.lock().await.cancel
    }

    /// 启动安装任务；返回 runId。同一时刻只允许一个安装任务。
    pub async fn start(self: &Arc<Self>, cfg: Config, mut opts: InstallOptions) -> Result<String, String> {
        opts.normalize();
        {
            let mut inner = self.inner.lock().await;
            if inner.state == "running" {
                return Err("已有安装任务正在进行".to_string());
            }
            let id = uuid::Uuid::new_v4().to_string().replace('-', "");
            let run_id = format!("inst-{}", &id[..10]);
            inner.state = "running".to_string();
            inner.run_id = run_id.clone();
            inner.started_at = now_ms();
            inner.ended_at = None;
            inner.error.clear();
            inner.seq = 0;
            inner.log_tail.clear();
            inner.cancel = false;
            inner.env_applied = false;
            for (i, (sid, title)) in STEPS.iter().enumerate() {
                inner.steps[i] = InstallStep {
                    id: sid.to_string(),
                    title: title.to_string(),
                    status: "pending".to_string(),
                    message: String::new(),
                };
            }
            self.emit_state_locked(&inner).await;
            let _ = run_id;
        }
        log::app_log(&format!(
            "install: start engine_dir={} runtime_dir={} source={} torch_cuda={}",
            opts.engine_dir, opts.runtime_dir, opts.engine_source, opts.torch_cuda
        ));
        *self.last_opts.lock().unwrap_or_else(|p| p.into_inner()) = Some(opts.clone());
        write_install_task("running", &opts);
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            me.run_job(cfg, opts).await;
        });
        let inner = self.inner.lock().await;
        Ok(inner.run_id.clone())
    }

    /// 停止安装（结束当前子进程树并标记取消）。
    pub async fn stop(&self) -> Result<(), String> {
        let (running, pid) = {
            let mut inner = self.inner.lock().await;
            if inner.state != "running" {
                return Err("当前没有正在进行的安装任务".to_string());
            }
            inner.cancel = true;
            (true, *self.pid.lock().unwrap_or_else(|p| p.into_inner()))
        };
        if running {
            // 用户主动停止：标记 paused（下次启动不自动继续，但保留已下载部分供手动续传）
            if let Some(opts) = self.last_opts.lock().unwrap_or_else(|p| p.into_inner()).take() {
                write_install_task("paused", &opts);
            }
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            log::app_log("install: stop requested（已暂停，已下载部分保留）");
        }
        Ok(())
    }

    async fn run_job(self: Arc<Self>, cfg: Config, opts: InstallOptions) {
        let engine_dir = PathBuf::from(&opts.engine_dir);
        let runtime_dir = PathBuf::from(&opts.runtime_dir);
        let _ = fs::create_dir_all(&runtime_dir);
        let res = self.run_steps(&cfg.env, &opts, &engine_dir, &runtime_dir).await;

        let mut env_applied = false;
        let (state, error) = match res {
            Ok(()) => {
                if self.is_cancelled().await {
                    ("cancelled".to_string(), "已手动停止".to_string())
                } else {
                    ("success".to_string(), String::new())
                }
            }
            Err(err) if err == CANCELLED_MARKER || self.is_cancelled().await => {
                ("cancelled".to_string(), "已手动停止".to_string())
            }
            Err(err) => ("failed".to_string(), err),
        };
        if state == "success" {
            env_applied = self.apply_config(&opts).await;
        }
        // 安装已进入终态：写回任务记录并清空 last_opts，避免应用退出时误写成 interrupted
        {
            *self.last_opts.lock().unwrap_or_else(|p| p.into_inner()) = None;
            let rec_state = match state.as_str() {
                "success" => "success",
                "cancelled" => "paused",
                _ => "failed",
            };
            write_install_task(rec_state, &opts);
        }
        {
            let mut inner = self.inner.lock().await;
            inner.state = state.clone();
            inner.error = error.clone();
            inner.ended_at = Some(now_ms());
            inner.env_applied = env_applied;
            inner.cancel = false;
            *self.pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
            self.emit_state_locked(&inner).await;
        }
        log::app_log(&format!(
            "install: finish state={} env_applied={} error={}",
            state, env_applied, error
        ));
    }

    /// 安装成功：把「环境与设置」指向刚装好的引擎与独立 venv Python。
    async fn apply_config(&self, opts: &InstallOptions) -> bool {
        let venv_py = PathBuf::from(&opts.runtime_dir).join("venv").join("Scripts").join("python.exe");
        if !venv_py.is_file() {
            return false;
        }
        let Some(app_state) = self.app.try_state::<crate::AppState>() else {
            return false;
        };
        let mut guard = match app_state.config.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        guard.env.engine_dir = opts.engine_dir.clone();
        guard.env.runtime_dir = opts.runtime_dir.clone();
        guard.env.lightx2v_dir = opts.engine_dir.clone();
        guard.env.python_exe = venv_py.to_string_lossy().to_string();
        if let Some(b) = backend::backend_for_torch_setting(&opts.torch_cuda) {
            guard.env.device_backend = b.to_string();
        }
        if guard.env.models_dir.trim().is_empty() {
            guard.env.models_dir = constants::models_dir_default().to_string_lossy().to_string();
        }
        match crate::config::save(&guard) {
            Ok(saved) => {
                *guard = saved;
                true
            }
            Err(err) => {
                log::app_log(&format!("install: 保存配置失败 {}", err));
                false
            }
        }
    }

    async fn run_steps(self: &Arc<Self>, env: &EnvConfig, opts: &InstallOptions, engine_dir: &Path, runtime_dir: &Path) -> Result<(), String> {
        let downloads = runtime_dir.join("downloads");
        let _ = fs::create_dir_all(&downloads);
        let venv_dir = runtime_dir.join("venv");
        let venv_py = venv_dir.join("Scripts").join("python.exe");

        macro_rules! bail_if_cancelled {
            () => {
                if self.is_cancelled().await {
                    return Err(CANCELLED_MARKER.to_string());
                }
            };
        }

        // ---------- 1. engine ----------
        bail_if_cancelled!();
        self.set_step("engine", "running", "检查引擎目录…").await;
        if engine_dir.join("lightx2v").is_dir() && !opts.force_engine && !opts.reinstall {
            let ver = read_engine_version(engine_dir);
            self.set_step("engine", "skipped", &format!("已存在{}：{}", if ver.is_empty() { String::new() } else { format!("（v{}）", ver) }, engine_dir.display())).await;
        } else {
            self.step_engine(opts, engine_dir, &downloads).await?;
        }
        bail_if_cancelled!();

        // ---------- 2. python ----------
        self.set_step("python", "running", "查找可用的基础 Python…").await;
        let base = find_base_python(&opts.base_python, env, runtime_dir, &venv_py).await;
        let base_py: PathBuf;
        if base.ok {
            base_py = PathBuf::from(&base.path);
            self.set_step("python", "success", &format!("使用 Python {}：{}（{}）", base.version, base.path, base.note)).await;
        } else {
            let size_mb = PORTABLE_PYTHON_ARCHIVE_BYTES as f64 / 1048576.0;
            self.push_log(
                "stdout",
                &format!("-- 未找到可用的 Python 3.10–3.12，按需下载精简便携 Python {} 运行时（{:.1} MB，GitHub Releases 默认 / CNB 备用，支持断点续传）…", PORTABLE_PYTHON_VERSION, size_mb),
            )
            .await;
            self.set_step("python", "running", "下载精简 Python 3.12 运行时…").await;
            base_py = self.ensure_portable_python(runtime_dir).await?;
            bail_if_cancelled!();
            let ver = probe_python_version(&base_py).await.unwrap_or_default();
            if ver != PORTABLE_PYTHON_VERSION {
                return Err(format!(
                    "精简便携 Python 版本异常：{}（期望 Python {}）",
                    if ver.is_empty() { "无法读取".to_string() } else { ver },
                    PORTABLE_PYTHON_VERSION
                ));
            }
            self.set_step("python", "success", &format!("已准备精简便携 Python {}：{}", ver, base_py.display())).await;
        }
        bail_if_cancelled!();

    // ---------- 3. venv ----------
        self.set_step("venv", "running", "准备虚拟环境…").await;
        if opts.reinstall && venv_dir.exists() {
            self.push_log("stdout", &format!("-- 重装：删除旧虚拟环境 {}", venv_dir.display())).await;
            fs::remove_dir_all(&venv_dir).map_err(|e| format!("删除旧虚拟环境失败（请先关闭占用该环境的进程）：{}", e))?;
        }
        if venv_py.is_file() {
            self.set_step("venv", "skipped", &format!("已存在：{}", venv_py.display())).await;
        } else {
            self.push_log("stdout", &format!("$ {} -m venv {}", base_py.display(), venv_dir.display())).await;
            let code = self
                .run_stream(
                    &base_py.to_string_lossy(),
                    &["-m".to_string(), "venv".to_string(), venv_dir.to_string_lossy().to_string()],
                    None,
                    &base_python_envs(),
                    None,
                )
                .await?;
            if code != 0 || !venv_py.is_file() {
                return Err(format!("创建虚拟环境失败（退出码 {}）：{}", code, venv_dir.display()));
            }
            bail_if_cancelled!();
            // 升级 pip（失败不阻断）
            match pypi_index_url(&opts.pypi_mirror, &opts.custom_pypi_url) {
                Ok(idx) => {
                    let mut pargs = vec!["-m".to_string(), "pip".to_string(), "install".to_string(), "--upgrade".to_string(), "pip".to_string(), "--disable-pip-version-check".to_string(), "--no-input".to_string()];
                    if let Some(url) = idx {
                        pargs.push("-i".to_string());
                        pargs.push(url);
                    }
                    self.push_log("stdout", &format!("$ venv-python {}", pargs.join(" "))).await;
                    match self.run_stream(&venv_py.to_string_lossy(), &pargs, None, &pip_envs(), None).await {
                        Ok(0) => {}
                        Ok(c) => self.push_log("stderr", &format!("pip 升级失败（退出码 {}），继续使用自带 pip", c)).await,
                        Err(e) => self.push_log("stderr", &format!("pip 升级失败：{}，继续", e)).await,
                    }
                }
                Err(e) => self.push_log("stderr", &format!("{}（继续使用默认源）", e)).await,
            }
            self.set_step("venv", "success", &format!("已创建：{}", venv_py.display())).await;
        }
        bail_if_cancelled!();

        // ---------- 4. torch ----------
        let pip_resume = pip_supports_resume(&venv_py).await;
        if pip_resume {
            self.push_log("stdout", "-- 当前 pip 支持 --resume-retries：PyTorch / LightX2V 轮子下载中断后会从断点续传（最多 5 次重试）").await;
        }
        let backend_setting = backend::normalize_device_backend(&env.device_backend);
        let gpus = engine::probe_gpus_for(&backend_setting).await;
        let eff_backend = backend::resolve_backend(&backend_setting, &gpus);
        if opts.skip_torch {
            self.set_step("torch", "skipped", "已勾选跳过 PyTorch 安装").await;
        } else {
            self.set_step("torch", "running", "检查 PyTorch…").await;
            let cuda = resolve_torch_cuda(&opts.torch_cuda, &eff_backend);
            if cuda == backend::MANUAL {
                self.set_step(
                    "torch",
                    "skipped",
                    &format!(
                        "计算后端 {} 需要手动配置对应 PyTorch（Windows 自动安装器仅提供 NVIDIA CUDA / Intel XPU / CPU）",
                        backend::backend_label(&eff_backend)
                    ),
                )
                .await;
            } else {
                let index = torch_index_url(&cuda, &opts.torch_mirror)?;
                let existing = probe_runtime(&venv_py).await;
                let already = !opts.reinstall
                    && !existing.torch.is_empty()
                    && torch_target_matches(&existing.torch_cuda, &existing.torch_xpu, &cuda);
                if already {
                    let installed_label = if cuda == backend::XPU {
                        format!("XPU {}", if existing.torch_xpu.is_empty() { "构建".to_string() } else { existing.torch_xpu.clone() })
                    } else if cuda == "cpu" {
                        "CPU 版".to_string()
                    } else {
                        format!("CUDA {}", if existing.torch_cuda.is_empty() { "—".to_string() } else { existing.torch_cuda.clone() })
                    };
                    self.set_step("torch", "skipped", &format!("已安装 PyTorch {}（{}）", existing.torch, installed_label)).await;
                } else {
                    let mut pargs = vec![
                        "-m".to_string(),
                        "pip".to_string(),
                        "install".to_string(),
                        "--upgrade".to_string(),
                        "--disable-pip-version-check".to_string(),
                        "--no-input".to_string(),
                        "--index-url".to_string(),
                        index.clone(),
                    ];
                    if pip_resume {
                        pargs.push("--resume-retries".to_string());
                        pargs.push("5".to_string());
                    }
                    pargs.push("torch".to_string());
                    pargs.push("torchvision".to_string());
                    pargs.push("torchaudio".to_string());
                    if cuda == backend::XPU {
                        self.push_log("stdout", "-- PyTorch（xpu）：使用 PyTorch 官方 XPU 索引 https://download.pytorch.org/whl/xpu（不受镜像选择影响）").await;
                        if backend::oneapi_setvars().is_none() {
                            self.push_log("stderr", "-- 未找到 Intel oneAPI（setvars.bat）：LightX2V 的 XPU 推理通常需要 Intel oneAPI Base Toolkit 并初始化 oneAPI 环境；请参考官方 Model_Enable_Intel_XPU 说明").await;
                        }
                    }
                    self.push_log("stdout", &format!("-- PyTorch（{}）：下载与安装耗时较长，请耐心等待…", cuda)).await;
                    self.push_log("stdout", &format!("$ venv-python {}", pargs.join(" "))).await;
                    self.set_step("torch", "running", &format!("安装 PyTorch（{}）…下载与安装耗时较长", torch_target_label(&cuda))).await;
                    let code = self.run_stream(&venv_py.to_string_lossy(), &pargs, None, &pip_envs(), None).await?;
                    let _ = &mut pargs;
                    if code != 0 {
                        return Err(format!("PyTorch 安装失败（退出码 {}）。可在上方切换 PyTorch 下载源 / CUDA / XPU 目标后重试，或查看 install.log 末尾。", code));
                    }
                    bail_if_cancelled!();
                    let probe = probe_runtime(&venv_py).await;
                    if probe.torch.is_empty() {
                        return Err(format!("PyTorch 安装后仍无法导入：{}", probe.torch_error));
                    }
                    if cuda == backend::XPU {
                        if !probe.xpu_avail {
                            self.set_step(
                                "torch",
                                "warning",
                                &format!(
                                    "PyTorch {} 已安装，但 torch.xpu.is_available()=false：请检查 Intel 显卡驱动；LightX2V 的 XPU 适配还需 Intel oneAPI Base Toolkit（setvars.bat）与官方 Model_Enable_Intel_XPU 配置",
                                    probe.torch
                                ),
                            )
                            .await;
                        } else {
                            self.set_step(
                                "torch",
                                "success",
                                &format!(
                                    "PyTorch {} · XPU {}",
                                    probe.torch,
                                    if probe.torch_xpu.is_empty() { "已启用".to_string() } else { probe.torch_xpu.clone() }
                                ),
                            )
                            .await;
                        }
                    } else if cuda != "cpu" && !gpus.is_empty() && !probe.cuda_avail {
                        self.set_step("torch", "warning", &format!("PyTorch {} 已安装，但 torch.cuda.is_available()=false：请检查 NVIDIA 驱动；仍可继续安装 LightX2V", probe.torch)).await;
                    } else {
                        self.set_step("torch", "success", &format!("PyTorch {} · {}", probe.torch, torch_target_label(&cuda))).await;
                    }
                }
            }
        }
        bail_if_cancelled!();

        // ---------- 5. lightx2v ----------
        if opts.skip_lightx2v {
            self.set_step("lightx2v", "skipped", "已勾选跳过 LightX2V 依赖安装（仅获取源码）").await;
        } else {
            self.set_step("lightx2v", "running", "检查 lightx2v 安装状态…").await;
            let existing = probe_runtime(&venv_py).await;
            let mut lx_installed = false;
            let mut lx_message = String::new();
            if !opts.reinstall && (!existing.origin.is_empty() || !existing.lxv.is_empty()) {
                lx_installed = true;
                lx_message = format!("已安装：{}", if existing.origin.is_empty() { format!("lightx2v {}", existing.lxv) } else { existing.origin.clone() });
                self.set_step("lightx2v", "skipped", &lx_message).await;
            } else {
                let idx = pypi_index_url(&opts.pypi_mirror, &opts.custom_pypi_url)?;
                let mut pargs = vec![
                    "-m".to_string(),
                    "pip".to_string(),
                    "install".to_string(),
                    "-e".to_string(),
                    engine_dir.to_string_lossy().to_string(),
                    "--disable-pip-version-check".to_string(),
                    "--no-input".to_string(),
                ];
                if pip_resume {
                    pargs.push("--resume-retries".to_string());
                    pargs.push("5".to_string());
                }
                if let Some(url) = idx {
                    pargs.push("-i".to_string());
                    pargs.push(url);
                }
                self.push_log("stdout", &format!("$ venv-python {}", pargs.join(" "))).await;
                self.set_step("lightx2v", "running", "安装 LightX2V 及其依赖（pip install -e）…").await;
                let code = self.run_stream(&venv_py.to_string_lossy(), &pargs, Some(engine_dir), &pip_envs(), None).await?;
                if code != 0 {
                    return Err(format!("LightX2V 依赖安装失败（退出码 {}）。可在上方切换 PyPI 源后重试，或查看 install.log 末尾。", code));
                }
                bail_if_cancelled!();
                let probe = probe_runtime(&venv_py).await;
                if probe.origin.is_empty() && probe.lxv.is_empty() {
                    self.set_step("lightx2v", "warning", "pip 已返回成功，但未检测到 lightx2v 可导入：请查看 install.log").await;
                } else {
                    lx_installed = true;
                    lx_message = format!("lightx2v {}{}", if probe.lxv.is_empty() { read_engine_version(engine_dir) } else { probe.lxv.clone() }, if probe.origin.is_empty() { String::new() } else { format!(" · {}", probe.origin) });
                    self.set_step("lightx2v", "success", &lx_message).await;
                }
            }

            // 2.9.2：补齐「模型下载」依赖。`pip install -e .` 只按 pyproject 的 dependencies 安装
            //（含 huggingface-hub，但不含 modelscope）；而模型库的 ModelScope 下载源直接调用
            // `python -m modelscope.cli.cli`，缺失时下载会以 ModuleNotFoundError 失败。
            if lx_installed {
                let after = probe_runtime(&venv_py).await;
                let mut need: Vec<&str> = Vec::new();
                if !after.hfhub {
                    need.push("huggingface_hub");
                }
                if !after.modelscope {
                    need.push("modelscope");
                }
                if !need.is_empty() {
                    let idx = pypi_index_url(&opts.pypi_mirror, &opts.custom_pypi_url)?;
                    let mut pargs = vec![
                        "-m".to_string(),
                        "pip".to_string(),
                        "install".to_string(),
                        "--upgrade".to_string(),
                        "--disable-pip-version-check".to_string(),
                        "--no-input".to_string(),
                    ];
                    if pip_resume {
                        pargs.push("--resume-retries".to_string());
                        pargs.push("5".to_string());
                    }
                    pargs.extend(need.iter().map(|s| s.to_string()));
                    if let Some(url) = idx {
                        pargs.push("-i".to_string());
                        pargs.push(url);
                    }
                    self.push_log("stdout", "-- 模型下载依赖（huggingface_hub / modelscope）不完整，自动补齐…").await;
                    self.push_log("stdout", &format!("$ venv-python {}", pargs.join(" "))).await;
                    self.set_step("lightx2v", "running", &format!("安装模型下载依赖（{}）…", need.join(" / "))).await;
                    let code = self.run_stream(&venv_py.to_string_lossy(), &pargs, Some(engine_dir), &pip_envs(), None).await?;
                    bail_if_cancelled!();
                    let missing_after: Vec<&str> = if code == 0 {
                        let done = probe_runtime(&venv_py).await;
                        let mut left: Vec<&str> = Vec::new();
                        if !done.hfhub {
                            left.push("huggingface_hub");
                        }
                        if !done.modelscope {
                            left.push("modelscope");
                        }
                        left
                    } else {
                        Vec::new()
                    };
                    if code == 0 && missing_after.is_empty() {
                        self.set_step("lightx2v", "success", &format!("{}（已补齐模型下载依赖 huggingface_hub / modelscope）", lx_message)).await;
                    } else {
                        let reason = if code != 0 {
                            format!("退出码 {}", code)
                        } else {
                            format!("仍缺少 {}", missing_after.join(" / "))
                        };
                        self.set_step("lightx2v", "warning", &format!("模型下载依赖未补齐（{}）：可切换 PyPI 源后再次点击安装 / 补齐，或查看 install.log 末尾", reason)).await;
                    }
                }
            }
        }
        Ok(())
    }

    async fn step_engine(&self, opts: &InstallOptions, engine_dir: &Path, downloads: &Path) -> Result<(), String> {
        // 已有 .git 且要求更新：优先 git pull
        if opts.force_engine && engine_dir.join(".git").is_dir() {
            self.set_step("engine", "running", "尝试 git pull 更新…").await;
            let ok_git = run_capture("git", &["--version".to_string()], None, &[], Duration::from_secs(5)).await.map(|o| o.code == 0).unwrap_or(false);
            if ok_git {
                let code = self
                    .run_stream("git", &["-C".to_string(), engine_dir.to_string_lossy().to_string(), "pull".to_string(), "--ff-only".to_string()], None, &[], None)
                    .await?;
                if code == 0 {
                    let ver = read_engine_version(engine_dir);
                    self.set_step("engine", "success", &format!("已更新（git pull）：{}", engine_dir.display())).await;
                    let _ = ver;
                    return Ok(());
                }
                self.push_log("stderr", "-- git pull 失败，改为重新下载源码压缩包…").await;
            }
        }

        let url = engine_source_url(&opts.engine_source, &opts.custom_engine_url);
        if url.is_empty() {
            return Err("已选择「自定义地址」但未填写引擎下载地址（http(s) 链接或本地 zip 路径）".to_string());
        }
        let is_local = !(url.starts_with("http://") || url.starts_with("https://"));
        let zip_path = if is_local {
            let p = PathBuf::from(&url);
            if !p.is_file() {
                return Err(format!("自定义引擎压缩包不存在：{}", p.display()));
            }
            p
        } else {
            let z = downloads.join("LightX2V-main.zip");
            // 2.6.0 断点续传：同一 URL 的未完成 zip 保留并由 curl -C - 续传；切换下载源才丢弃旧分片
            let have = prepare_partial(&z, &url);
            if have > 0 {
                self.push_log("stdout", &format!("-- 发现未完成的 LightX2V 源码包（{:.1} MB），将从断点续传…", have as f64 / 1048576.0)).await;
            }
            self.push_log("stdout", &format!("$ curl -L -C - --retry 5 --progress-bar -o {} {}", z.display(), url)).await;
            self.set_step("engine", "running", if have > 0 { "从断点继续下载 LightX2V 源码（已下载部分保留）…" } else { "下载 LightX2V 源码…" }).await;
            let code = self.run_stream("curl.exe", &curl_download_args(&z, &url), None, &[], Some("engine")).await?;
            if code != 0 {
                let have_now = fs::metadata(&z).map(|m| m.len()).unwrap_or(0);
                // curl 22（HTTP 416，范围超出文件大小）/ 33（不支持范围）常出现在文件已完整下载时：继续做压缩包校验
                if (code == 22 || code == 33) && have_now >= 100 * 1024 {
                    self.push_log("stdout", &format!("-- curl 退出码 {}（文件已完整，服务器拒绝继续续传），继续校验并解压", code)).await;
                } else {
                    return Err(format!(
                        "引擎源码下载失败（curl 退出码 {}，已下载 {:.1} MB；再次点击安装会从断点续传）。可切换下载源（gh-proxy / Gitee / GitHub / 自定义）后重试。",
                        code,
                        have_now as f64 / 1048576.0
                    ));
                }
            }
            if fs::metadata(&z).map(|m| m.len() < 100 * 1024).unwrap_or(true) {
                let _ = fs::remove_file(&z);
                let _ = fs::remove_file(partial_marker(&z));
                return Err("下载的文件过小，可能不是有效的 LightX2V 源码压缩包（请切换下载源重试）".to_string());
            }
            z
        };

        let extract = downloads.join("extract");
        let _ = fs::remove_dir_all(&extract);
        fs::create_dir_all(&extract).map_err(|e| format!("创建解压目录失败：{}", e))?;
        self.set_step("engine", "running", "解压 LightX2V 源码…").await;
        self.push_log("stdout", &format!("$ tar.exe -xf {} -C {}", zip_path.display(), extract.display())).await;
        let code = self
            .run_stream(
                "tar.exe",
                &["-xf".to_string(), zip_path.to_string_lossy().to_string(), "-C".to_string(), extract.to_string_lossy().to_string()],
                None,
                &[],
                None,
            )
            .await?;
        if code != 0 {
            if !is_local {
                let _ = fs::remove_file(&zip_path);
                let _ = fs::remove_file(partial_marker(&zip_path));
            }
            let _ = fs::remove_dir_all(&extract);
            return Err(format!("解压 LightX2V 源码失败（tar 退出码 {}）：压缩包可能已损坏，已删除未完成文件，请重新点击安装", code));
        }
        // 定位仓库根：压缩包通常带一层 LightX2V-main/
        let root = if extract.join("lightx2v").is_dir() {
            extract.clone()
        } else if let Some(sub) = find_single_root(&extract) {
            if sub.join("lightx2v").is_dir() {
                sub
            } else {
                extract.clone()
            }
        } else {
            extract.clone()
        };
        if !root.join("lightx2v").is_dir() {
            let _ = fs::remove_dir_all(&extract);
            return Err("压缩包中未找到 lightx2v/ 目录：请确认下载的是 LightX2V 源码包（main.zip）".to_string());
        }
        // 替换旧引擎（保留一份 .old 以便失败回滚）
        let backup = engine_dir.with_file_name(format!(
            "{}.old",
            engine_dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "LightX2V".to_string())
        ));
        let had_old = engine_dir.exists();
        if had_old {
            let _ = fs::remove_dir_all(&backup);
            move_dir(engine_dir, &backup).map_err(|e| format!("备份旧引擎目录失败（请先关闭占用该目录的进程）：{}", e))?;
        }
        match move_dir(&root, engine_dir) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&backup);
            }
            Err(err) => {
                if had_old {
                    let _ = move_dir(&backup, engine_dir);
                }
                return Err(format!("写入引擎目录失败：{}", err));
            }
        }
        let _ = fs::remove_dir_all(&extract);
        if !is_local {
            // 解压成功后删除压缩包与续传标记，避免重复占用磁盘
            let _ = fs::remove_file(&zip_path);
            let _ = fs::remove_file(partial_marker(&zip_path));
        }
        let ver = read_engine_version(engine_dir);
        self.set_step("engine", "success", &format!("已安装{}：{}", if ver.is_empty() { String::new() } else { format!("（v{}）", ver) }, engine_dir.display())).await;
        Ok(())
    }


        /// 2.8.2：按需下载并解压精简便携 Python 运行时（不内嵌 exe）。
    /// - 已解压可复用 → 直接返回；
    /// - 归档已完整且 SHA-256 正确 → 跳过下载，直接解压；
    /// - 归档未完成 → 按 marker 来源优先（GitHub / CNB / gh-proxy）`curl -C -` 断点续传；
    /// - 停止安装或退出时保留分片与 `.url` marker，下次安装自动续传。
    async fn ensure_portable_python(&self, runtime_dir: &Path) -> Result<PathBuf, String> {
        if let Some(py) = existing_portable_python(runtime_dir) {
            self.push_log("stdout", &format!("-- 复用已解压的精简便携 Python：{}", py.display())).await;
            return Ok(py);
        }
        let downloads = runtime_dir.join("downloads");
        fs::create_dir_all(&downloads).map_err(|e| format!("创建下载缓存目录失败：{}", e))?;
        let archive = portable_python_archive_path(runtime_dir);

        if archive.is_file() {
            if portable_python_archive_matches(&archive) {
                self.push_log("stdout", &format!("-- 发现已下载并通过校验的精简 Python 运行时归档：{}", archive.display())).await;
            } else {
                let len = fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
                if len >= PORTABLE_PYTHON_ARCHIVE_BYTES {
                    self.push_log("stderr", &format!("-- 精简 Python 运行时归档大小异常（{} 字节，期望 {}），删除后重试", len, PORTABLE_PYTHON_ARCHIVE_BYTES)).await;
                    let _ = fs::remove_file(&archive);
                    let _ = fs::remove_file(partial_marker(&archive));
                } else if len > 0 {
                    self.push_log("stdout", &format!("-- 发现未完成的精简 Python 运行时归档（{} / {} 字节），将从断点续传", len, PORTABLE_PYTHON_ARCHIVE_BYTES)).await;
                }
            }
        }

        if !portable_python_archive_matches(&archive) {
            let urls = portable_python_download_urls(runtime_dir);
            let mut last_err = String::new();
            for (index, url) in urls.iter().enumerate() {
                if index > 0 {
                    self.push_log("stderr", &format!("-- 切换精简 Python 运行时备用下载地址：{}", url)).await;
                }
                let existing = prepare_partial(&archive, url);
                if existing > 0 && existing < PORTABLE_PYTHON_ARCHIVE_BYTES {
                    self.push_log("stdout", &format!("-- 从 {} 字节处断点续传：{}", existing, url)).await;
                }
                let args = portable_python_curl_args(&archive, url);
                self.push_log("stdout", &format!("$ curl -L -C - --retry 5 --progress-bar -o {} {}", archive.display(), url)).await;
                let code = self.run_stream("curl.exe", &args, None, &[], Some("python")).await?;
                if self.is_cancelled().await {
                    return Err(CANCELLED_MARKER.to_string());
                }
                if code != 0 && code != 22 && code != 33 {
                    let have = fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
                    last_err = format!(
                        "精简 Python 运行时下载失败（curl 退出码 {}，已下载 {} / {} 字节；再次点击安装或重启后会从断点续传）",
                        code, have, PORTABLE_PYTHON_ARCHIVE_BYTES
                    );
                    continue;
                }
                if portable_python_archive_matches(&archive) {
                    self.push_log("stdout", "-- 精简 Python 运行时下载完成，大小与 SHA-256 校验通过").await;
                    last_err.clear();
                    break;
                }
                let have = fs::metadata(&archive).map(|m| m.len()).unwrap_or(0);
                last_err = format!(
                    "精简 Python 运行时归档校验失败（已下载 {} / {} 字节）",
                    have, PORTABLE_PYTHON_ARCHIVE_BYTES
                );
                let _ = fs::remove_file(&archive);
                let _ = fs::remove_file(partial_marker(&archive));
            }
            if !last_err.is_empty() || !portable_python_archive_matches(&archive) {
                return Err(if last_err.is_empty() {
                    "精简 Python 运行时下载失败".to_string()
                } else {
                    last_err
                });
            }
        }

        self.set_step("python", "running", "校验并解压精简 Python 运行时…").await;
        self.push_log(
            "stdout",
            &format!("$ tar.exe -xf {} -C {}", archive.display(), downloads.join("py-extract").display()),
        )
        .await;
        let rt_for_extract = runtime_dir.to_path_buf();
        let extracted = tauri::async_runtime::spawn_blocking(move || extract_portable_python_archive(&rt_for_extract)).await;
        match extracted {
            Ok(Ok(py)) => Ok(py),
            Ok(Err(err)) => Err(err),
            Err(err) => Err(format!("解压精简 Python 运行时任务失败：{}", err)),
        }
    }

    /// 运行一个命令并把 stdout/stderr 逐行写入安装日志。
    /// `progress_step` 非空时把 `curl --progress-bar` 的百分比解析为当前步骤的进度消息。
    async fn run_stream(
        &self,
        program: &str,
        args: &[String],
        cwd: Option<&Path>,
        envs: &[(String, String)],
        progress_step: Option<&str>,
    ) -> Result<i32, String> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = cwd {
            if dir.is_dir() {
                cmd.current_dir(dir);
            }
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        hide_console(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("无法启动 {}：{}（请确认命令存在于 PATH 中）", program, e))?;
        if let Some(pid) = child.id() {
            *self.pid.lock().unwrap_or_else(|p| p.into_inner()) = Some(pid);
        }
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
        let mut pumps = Vec::new();
        if let Some(out) = stdout {
            let tx = tx.clone();
            pumps.push(tauri::async_runtime::spawn(async move {
                pump_lines(out, "stdout", tx).await;
            }));
        }
        if let Some(err) = stderr {
            let tx = tx.clone();
            pumps.push(tauri::async_runtime::spawn(async move {
                pump_lines(err, "stderr", tx).await;
            }));
        }
        drop(tx);

        let mut last_pct: i64 = -1;
        let mut last_emit = 0i64;
        let mut max_pct: i64 = 0;
        let progress_label = match progress_step {
            Some("engine") => "LightX2V 源码",
            Some("python") => "精简 Python 运行时",
            _ => "",
        };
        while let Some((stream, line)) = rx.recv().await {
            if let Some(step_id) = progress_step {
                if let Some(pct) = parse_curl_percent(&line) {
                    let p = pct.round() as i64;
                    let now = now_ms();
                    if p > max_pct {
                        max_pct = p;
                    }
                    if p != last_pct && (now - last_emit >= 300 || p >= 100) {
                        last_pct = p;
                        last_emit = now;
                        self.set_running_message(step_id, &format!("下载中 {}%（{}）", p, progress_label)).await;
                    }
                    continue;
                }
            }
            self.push_log(&stream, &line).await;
        }
        for p in pumps {
            let _ = p.await;
        }
        let status = child.wait().await.map_err(|e| format!("等待 {} 结束失败：{}", program, e))?;
        *self.pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
        if progress_step.is_some() {
            if max_pct >= 100 {
                self.push_log("stdout", &format!("-- {} 下载完成（100%）", progress_label)).await;
            }
        }
        Ok(status.code().unwrap_or(-1))
    }
}

fn partial_marker(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.url", path.to_string_lossy()))
}

/// 断点续传前准备：若已有分片来自其它 URL（切换了下载源 / 镜像），丢弃旧分片避免拼接损坏；
/// 同一 URL 则保留现有文件供 curl -C - 续传。返回现有文件大小。
fn prepare_partial(path: &Path, url: &str) -> u64 {
    let marker = partial_marker(path);
    let prev = fs::read_to_string(&marker).ok().map(|s| s.trim().to_string());
    if let Some(prev_url) = prev {
        if !prev_url.is_empty() && prev_url != url.trim() {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::write(&marker, url.trim());
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn curl_download_args(zip: &Path, url: &str) -> Vec<String> {
    vec![
        "-L".to_string(),
        "--fail".to_string(),
        // 2.6.0 断点续传：-C - 从已有 .part / 未完成文件的大小继续下载；网络抖动由 curl 自动重试
        "-C".to_string(),
        "-".to_string(),
        "--retry".to_string(),
        "5".to_string(),
        "--retry-delay".to_string(),
        "2".to_string(),
        "--connect-timeout".to_string(),
        "20".to_string(),
        "--progress-bar".to_string(),
        "-o".to_string(),
        zip.to_string_lossy().to_string(),
        url.to_string(),
    ]
}

fn pip_envs() -> Vec<(String, String)> {
    vec![
        ("PYTHONIOENCODING".to_string(), "utf-8".to_string()),
        ("PYTHONUTF8".to_string(), "1".to_string()),
        ("PYTHONUNBUFFERED".to_string(), "1".to_string()),
        ("PIP_DISABLE_PIP_VERSION_CHECK".to_string(), "1".to_string()),
        // 2.6.0：轮子下载网络重试
        ("PIP_RETRIES".to_string(), "5".to_string()),
        ("PIP_TIMEOUT".to_string(), "60".to_string()),
        ("PIP_NO_INPUT".to_string(), "1".to_string()),
    ]
}

/// 检测当前 venv 的 pip 是否支持 `--resume-retries`（pip 25.1+ 新增的下载中断续传参数）。
async fn pip_supports_resume(venv_py: &Path) -> bool {
    let args = vec!["-m".to_string(), "pip".to_string(), "install".to_string(), "--help".to_string()];
    match run_capture(&venv_py.to_string_lossy(), &args, None, &[], Duration::from_secs(20)).await {
        Ok(out) => out.code == 0 && out.stdout.contains("--resume-retries"),
        Err(_) => false,
    }
}

async fn pump_lines<R: AsyncRead + Unpin>(mut reader: R, stream: &'static str, tx: mpsc::UnboundedSender<(String, String)>) {
    let mut chunk = [0u8; 4096];
    let mut buf: Vec<u8> = Vec::new();
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                for &b in &chunk[..n] {
                    if b == b'\n' || b == b'\r' {
                        if !buf.is_empty() {
                            let raw = String::from_utf8_lossy(&buf).to_string();
                            buf.clear();
                            let line = strip_ansi(&raw);
                            if !line.trim().is_empty() {
                                let _ = tx.send((stream.to_string(), line));
                            }
                        }
                    } else {
                        buf.push(b);
                    }
                }
                if buf.len() > 32 * 1024 {
                    let raw = String::from_utf8_lossy(&buf).to_string();
                    buf.clear();
                    let _ = tx.send((stream.to_string(), strip_ansi(&raw)));
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        let line = strip_ansi(&String::from_utf8_lossy(&buf));
        if !line.trim().is_empty() {
            let _ = tx.send((stream.to_string(), line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_source_urls() {
        assert!(engine_source_url("ghproxy", "").starts_with("https://gh-proxy.com/https://github.com/ModelTC/LightX2V/"));
        assert!(engine_source_url("", "").contains("gh-proxy.com"));
        assert!(engine_source_url("gitee", "").starts_with("https://gitee.com/"));
        assert_eq!(engine_source_url("github", ""), "https://github.com/ModelTC/LightX2V/archive/refs/heads/main.zip");
        assert_eq!(engine_source_url("custom", " D:/zips/lx.zip "), "D:/zips/lx.zip");
    }

    #[test]
    fn torch_and_pypi_index_urls() {
        assert_eq!(torch_index_url("cu128", "nju").unwrap(), "https://mirror.nju.edu.cn/pytorch/whl/cu128");
        assert_eq!(torch_index_url("cu130", "sjtu").unwrap(), "https://mirror.sjtu.edu.cn/pytorch-wheels/cu130");
        assert_eq!(torch_index_url("cpu", "official").unwrap(), "https://download.pytorch.org/whl/cpu");
        assert_eq!(torch_index_url("xpu", "nju").unwrap(), "https://download.pytorch.org/whl/xpu");
        assert!(torch_index_url("cu999", "nju").is_err());
        assert!(torch_index_url("manual", "nju").is_err());
        assert_eq!(pypi_index_url("tuna", "").unwrap().unwrap(), "https://pypi.tuna.tsinghua.edu.cn/simple");
        assert_eq!(pypi_index_url("aliyun", "").unwrap().unwrap(), "https://mirrors.aliyun.com/pypi/simple/");
        assert!(pypi_index_url("official", "").unwrap().is_none());
        assert_eq!(pypi_index_url("custom", "https://mirror.example.com/simple").unwrap().unwrap(), "https://mirror.example.com/simple");
        assert!(pypi_index_url("custom", "ftp://bad").is_err());
        assert!(pypi_index_url("nope", "").is_err());
    }

    #[test]
    fn torch_recommendation_by_backend() {
        assert_eq!(recommended_torch_cuda("cpu"), "cpu");
        assert_eq!(recommended_torch_cuda("cuda"), "cu128");
        assert_eq!(recommended_torch_cuda("xpu"), "xpu");
        assert_eq!(recommended_torch_cuda("rocm"), "manual");
        assert_eq!(recommended_torch_cuda("other"), "manual");
        assert_eq!(resolve_torch_cuda("auto", "cuda"), "cu128");
        assert_eq!(resolve_torch_cuda("", "cuda"), "cu128");
        assert_eq!(resolve_torch_cuda("auto", "xpu"), "xpu");
        assert_eq!(resolve_torch_cuda("cu130", "cuda"), "cu130");
        assert_eq!(resolve_torch_cuda("cu999", "cuda"), "cu128");
        assert_eq!(resolve_torch_cuda("cpu", "cuda"), "cpu");
        assert_eq!(resolve_torch_cuda("cpu", "xpu"), "cpu");
        assert_eq!(resolve_torch_cuda("auto", "rocm"), "manual");
        assert!(torch_target_matches("12.8", "", "cu128"));
        assert!(torch_target_matches("12.8.1", "", "cu128"));
        assert!(!torch_target_matches("12.6", "", "cu128"));
        assert!(torch_target_matches("", "", "cpu"));
        assert!(!torch_target_matches("12.8", "", "cpu"));
        assert!(torch_target_matches("", "1.2.0", "xpu"));
        assert!(!torch_target_matches("", "", "xpu"));
    }

    #[test]
    fn python_version_rules() {
        assert_eq!(parse_major_minor("3.12.16"), Some((3, 12)));
        assert_eq!(parse_major_minor("bad"), None);
        assert!(is_supported_python("3.10.0"));
        assert!(is_supported_python("3.12.16"));
        assert!(!is_supported_python("3.9.13"));
        assert!(!is_supported_python("3.13.0"));
        assert!(!is_supported_python("2.7.18"));
    }

    #[test]
    fn curl_progress_parsing() {
        assert_eq!(parse_curl_percent("##### 42.3%"), Some(42.3));
        assert_eq!(parse_curl_percent("######################################################################## 100.0%"), Some(100.0));
        assert_eq!(parse_curl_percent("  0     0    0     0    0     0      0      0 --:--:-- --:--:-- --:--:--     0"), None);
        assert_eq!(parse_curl_percent("plain log line 50%"), None);
        assert_eq!(parse_curl_percent("abc 120%"), None);
    }

    #[test]
    fn curl_download_args_enable_resume_and_retry() {
        let args = curl_download_args(Path::new("D:\\runtime\\downloads\\LightX2V-main.zip"), "https://example.com/main.zip");
        let pos_c = args.iter().position(|a| a == "-C").expect("-C present");
        assert_eq!(args[pos_c + 1], "-");
        let pos_retry = args.iter().position(|a| a == "--retry").expect("--retry present");
        assert_eq!(args[pos_retry + 1], "5");
        assert!(args.windows(2).any(|w| w == ["-o", "D:\\runtime\\downloads\\LightX2V-main.zip"]));
        assert_eq!(args.last().map(|s| s.as_str()), Some("https://example.com/main.zip"));
    }

    #[test]
    fn partial_resumes_same_url_and_resets_when_source_changes() {
        let dir = std::env::temp_dir().join(format!("lx2v-partial-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("pkg.zip");
        fs::write(&file, b"partial-bytes").unwrap();
        let n = prepare_partial(&file, "https://mirror-a.example/pkg.zip");
        assert_eq!(n, 13);
        // 同一 URL：保留分片
        let n2 = prepare_partial(&file, "https://mirror-a.example/pkg.zip");
        assert_eq!(n2, 13);
        // 切换下载源：丢弃旧分片，避免不同镜像内容拼接损坏
        let n3 = prepare_partial(&file, "https://mirror-b.example/pkg.zip");
        assert_eq!(n3, 0);
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_probe_parse() {
        let out = "VERSION=3.12.16\nTORCH=2.9.1+cu128\nTORCH_CUDA=12.8\nCUDA_AVAIL=1\nTORCH_XPU=\nXPU_AVAIL=0\nORIGIN=D:\\runtime\\LightX2V\\lightx2v\\__init__.py\nLXV=0.5.0\n";
        let p = parse_runtime_probe(out);
        assert_eq!(p.version, "3.12.16");
        assert_eq!(p.torch, "2.9.1+cu128");
        assert_eq!(p.torch_cuda, "12.8");
        assert!(p.cuda_avail);
        assert!(p.torch_xpu.is_empty());
        assert!(!p.xpu_avail);
        assert!(p.origin.ends_with("__init__.py"));
        assert_eq!(p.lxv, "0.5.0");
        let p_xpu = parse_runtime_probe("VERSION=3.12.16\nTORCH=2.9.1+xpu\nTORCH_CUDA=\nCUDA_AVAIL=0\nTORCH_XPU=1.2.0\nXPU_AVAIL=1\nORIGIN=x\nLXV=0.5.0\n");
        assert_eq!(p_xpu.torch_xpu, "1.2.0");
        assert!(p_xpu.xpu_avail);
        assert!(!p_xpu.cuda_avail);
        let p2 = parse_runtime_probe("VERSION=3.12.1\nTORCH=\nTORCH_ERR=No module named 'torch'\n");
        assert!(p2.torch.is_empty());
        assert!(p2.torch_error.contains("No module named"));
        assert!(!p2.cuda_avail);
    }

    #[test]
    fn probe_script_keeps_indentation() {
        assert!(build_probe_script().contains("\ntry:\n    import torch\n"));
        assert!(build_probe_script().contains("\n    print('TORCH=' + str(torch.__version__))\n"));
        assert!(build_probe_script().contains("\n    print('HFHUB=' + ('1' if importlib.util.find_spec('huggingface_hub') is not None else '0'))\n"));
        assert!(build_probe_script().contains("\n    print('MODELSCOPE=' + ('1' if importlib.util.find_spec('modelscope') is not None else '0'))\n"));
    }

    #[test]
    fn probe_runtime_never_injects_engine_source_into_pythonpath() {
        // 2.9.2 回归：探测必须隔离 venv，否则源码目录会让 lightx2v 永远「已安装」，第 5 步被跳过。
        let args = probe_args();
        assert_eq!(args[0], "-I", "isolated mode required: {args:?}");
        assert!(args.contains(&"-B".to_string()), "-B required: {args:?}");
        assert!(args.iter().any(|a| a == "-X"), "-X utf8 required: {args:?}");
        assert_eq!(args.first().map(String::as_str), Some("-I"));
    }

    #[test]
    fn runtime_probe_parse_download_deps() {
        let p = parse_runtime_probe("VERSION=3.12.16\nTORCH=2.16.0+xpu\nTORCH_XPU=2.16.0\nXPU_AVAIL=1\nORIGIN=\nLXV=\nHFHUB=1\nMODELSCOPE=0\n");
        assert!(p.hfhub);
        assert!(!p.modelscope);
        assert!(p.origin.is_empty(), "source-tree origin must stay empty");
        let p2 = parse_runtime_probe("VERSION=3.12.16\nHFHUB=0\nMODELSCOPE=1\n");
        assert!(!p2.hfhub);
        assert!(p2.modelscope);
        // 旧版本输出不含这两行时按未安装处理（触发补齐）
        let p3 = parse_runtime_probe("VERSION=3.12.16\n");
        assert!(!p3.hfhub);
        assert!(!p3.modelscope);
    }

    #[test]
    fn engine_version_reading() {
        let dir = std::env::temp_dir().join(format!("lx2v-inst-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("lightx2v")).unwrap();
        fs::write(dir.join("lightx2v").join("__init__.py"), "__version__ = \"0.5.0\"\n").unwrap();
        assert_eq!(read_engine_version(&dir), "0.5.0");
        fs::remove_file(dir.join("lightx2v").join("__init__.py")).unwrap();
        fs::write(dir.join("pyproject.toml"), "[project]\nname = \"lightx2v\"\nversion = \"0.6.1\"\n").unwrap();
        assert_eq!(read_engine_version(&dir), "0.6.1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_python_envs_disable_bytecode() {
        let envs = base_python_envs();
        assert!(envs.iter().any(|(k, v)| k == "PYTHONDONTWRITEBYTECODE" && v == "1"), "{envs:?}");
        assert!(envs.iter().any(|(k, v)| k == "PYTHONUTF8" && v == "1"), "{envs:?}");
        assert!(envs.iter().any(|(k, v)| k == "PYTHONIOENCODING" && v == "utf-8"), "{envs:?}");
    }

    #[test]
    fn portable_python_archive_matches_manifest_and_trimmed_contents() {
        assert_eq!(PORTABLE_PYTHON_VERSION, "3.12.16");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join("python312-runtime.tar.xz");
        assert!(path.is_file(), "missing {}", path.display());
        assert_eq!(fs::metadata(&path).unwrap().len(), PORTABLE_PYTHON_ARCHIVE_BYTES);
        assert!(
            sha256_file(&path).unwrap().eq_ignore_ascii_case(PORTABLE_PYTHON_ARCHIVE_SHA256),
            "runtime archive sha256 mismatch"
        );
        let mut f = fs::File::open(&path).unwrap();
        let mut magic = [0u8; 6];
        f.read_exact(&mut magic).unwrap();
        assert_eq!(&magic, &[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00], "xz magic");
        let out = std::process::Command::new("tar.exe").arg("-tf").arg(&path).output().expect("run tar.exe -tf");
        assert!(out.status.success(), "tar.exe -tf failed: {}", String::from_utf8_lossy(&out.stderr));
        let list = String::from_utf8_lossy(&out.stdout);
        let names: Vec<&str> = list.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        for req in [
            "python/python.exe",
            "python/python312.dll",
            "python/DLLs/_ssl.pyd",
            "python/DLLs/libssl-3-x64.dll",
            "python/DLLs/sqlite3.dll",
            "python/DLLs/_sqlite3.pyd",
            "python/Lib/venv/__init__.py",
            "python/Lib/ensurepip/__init__.py",
            "python/Lib/site-packages/pip/__init__.py",
        ] {
            assert!(names.contains(&req), "missing {req}");
        }
        for n in &names {
            assert!(!n.contains("__pycache__"), "pycache leaked: {n}");
            assert!(!n.eq_ignore_ascii_case("python/pythonw.exe"), "pythonw leaked: {n}");
            assert!(!n.starts_with("python/tcl/"), "tcl leaked: {n}");
            assert!(!n.starts_with("python/Lib/tkinter/"), "tkinter leaked: {n}");
            assert!(!n.starts_with("python/Lib/idlelib/"), "idlelib leaked: {n}");
            assert!(!n.starts_with("python/include/"), "include leaked: {n}");
            assert!(!n.starts_with("python/libs/"), "libs leaked: {n}");
            assert!(!n.ends_with("_tkinter.pyd"), "_tkinter leaked: {n}");
            assert!(!n.ends_with("_testcapi.pyd"), "_testcapi leaked: {n}");
        }
    }

    #[test]
    fn portable_python_download_order_and_curl_resume() {
        let dir = std::env::temp_dir().join(format!("lx2v-py-order-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("downloads")).unwrap();
        let archive = portable_python_archive_path(&dir);
        let urls = portable_python_download_urls(&dir);
        assert_eq!(urls[0], PORTABLE_PYTHON_URL_GITHUB);
        assert_eq!(urls[1], PORTABLE_PYTHON_URL_CNB);
        assert_eq!(urls[2], PORTABLE_PYTHON_URL_GHPROXY);

        // 上次从 CNB 下载中断：下次应优先继续 CNB，避免丢掉已下载分片
        fs::write(partial_marker(&archive), PORTABLE_PYTHON_URL_CNB).unwrap();
        assert_eq!(portable_python_download_urls(&dir)[0], PORTABLE_PYTHON_URL_CNB);

        let args = portable_python_curl_args(&archive, PORTABLE_PYTHON_URL_GITHUB);
        assert!(args.windows(2).any(|w| w == ["-C", "-"]), "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--retry", "5"]), "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--progress-bar", "-A"]), "{args:?}");
        assert!(args.windows(2).any(|w| w[0] == "-o" && w[1] == archive.to_string_lossy()), "{args:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_portable_python_from_downloaded_archive_reuses_and_keeps_trimmed() {
        let dir = std::env::temp_dir().join(format!("lx2v-ensure-py-test-{}", uuid::Uuid::new_v4()));
        let rt = dir.join("runtime");
        let downloads = rt.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources").join("python312-runtime.tar.xz");
        let archive = portable_python_archive_path(&rt);
        fs::copy(&src, &archive).unwrap();
        fs::write(partial_marker(&archive), PORTABLE_PYTHON_URL_GITHUB).unwrap();
        assert!(portable_python_archive_matches(&archive));

        let py = extract_portable_python_archive(&rt).expect("extract portable python");
        assert_eq!(py, rt.join("python").join("python.exe"));
        assert!(py.is_file());
        let marker = fs::read_to_string(rt.join("python").join(PORTABLE_PYTHON_MARKER)).unwrap();
        assert_eq!(marker.trim(), PORTABLE_PYTHON_TAG);
        assert_eq!(portable_python_version_of(&py).unwrap(), PORTABLE_PYTHON_VERSION);
        assert!(!archive.exists());
        assert!(!partial_marker(&archive).exists());
        assert!(!downloads.join("py-extract").exists());

        // 已解压时再次调用必须复用现有目录，不重新解压/覆盖
        let sentinel = rt.join("python").join("user-sentinel.txt");
        fs::write(&sentinel, b"keep").unwrap();
        let before = fs::metadata(&py).unwrap().modified().unwrap();
        let py2 = existing_portable_python(&rt).expect("reuse portable python");
        assert_eq!(py2, py);
        assert!(sentinel.is_file());
        assert_eq!(fs::metadata(&py2).unwrap().modified().unwrap(), before);

        // 版本探测必须禁止写字节码，不能把裁剪掉的 __pycache__ 重新长回来
        fn has_pycache(p: &Path) -> bool {
            let Ok(rd) = fs::read_dir(p) else { return false; };
            for e in rd.flatten() {
                let path = e.path();
                if path.is_dir() {
                    if path.file_name().map(|n| n == "__pycache__").unwrap_or(false) {
                        return true;
                    }
                    if has_pycache(&path) {
                        return true;
                    }
                }
            }
            false
        }
        assert!(!has_pycache(&rt.join("python")), "__pycache__ regrew in portable python");

        // 未下载归档时应给出明确错误，不假装成功
        let rt2 = dir.join("runtime-empty");
        let err = extract_portable_python_archive(&rt2).unwrap_err();
        assert!(err.contains("尚未下载"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_dir_handles_existing_target() {
        let dir = std::env::temp_dir().join(format!("lx2v-mv-test-{}", uuid::Uuid::new_v4()));
        let src = dir.join("src");
        let dst = dir.join("dst");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("sub").join("a.txt"), "new").unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("old.txt"), "old").unwrap();
        move_dir(&src, &dst).unwrap();
        assert!(dst.join("sub").join("a.txt").is_file());
        assert!(!dst.join("old.txt").exists());
        assert!(!src.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
