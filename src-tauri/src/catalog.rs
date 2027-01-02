use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const GITHUB_RAW_BASE: &str = "https://raw.githubusercontent.com/MagicCheshireMeow/LightX2V-Studio/main/";
pub const CNB_RAW_BASE: &str = "https://cnb.cool/MagicCheshireMeow/LightX2V-Studio/-/git/raw/main/";
pub const MODELS_REL: &str = "models/index.json";
pub const PRESETS_INDEX_REL: &str = "presets/index.json";
pub const SINGULARITY_PRESET_ID: &str = "minimax_h3_singularity_v3";
pub const SINGULARITY_PRESET_TARGET: &str = "configs/minimax_h3/minimax_h3_singularity_v3.json";
const REQUEST_UA: &str = "LightX2V-Studio-Catalog/1.0";

static SYNC_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
static TEST_CACHE_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PresetEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub file: String,
    pub target: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetManifest {
    pub schema: u32,
    #[serde(default)]
    pub updated_at: String,
    pub presets: Vec<PresetEntry>,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PresetRuntimeEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub file: String,
    pub target: String,
    pub size: u64,
    pub sha256: String,
    pub cached: bool,
    pub installed: bool,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSnapshot {
    pub models: Vec<Value>,
    pub models_source: String,
    pub models_updated_at: String,
    pub presets: Vec<PresetRuntimeEntry>,
    pub presets_source: String,
    pub presets_updated_at: String,
    pub last_sync_at: String,
    pub models_error: String,
    pub presets_error: String,
    pub preset_errors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct SyncMeta {
    #[serde(default)]
    models_source: String,
    #[serde(default)]
    models_updated_at: String,
    #[serde(default)]
    presets_source: String,
    #[serde(default)]
    presets_updated_at: String,
    #[serde(default)]
    last_sync_at: String,
    #[serde(default)]
    models_error: String,
    #[serde(default)]
    presets_error: String,
    #[serde(default)]
    preset_errors: Vec<String>,
    #[serde(default)]
    preset_sources: BTreeMap<String, String>,
}

/// 运行时在线目录缓存目录：<数据目录>/catalog。
pub fn cache_dir() -> PathBuf {
    #[cfg(test)]
    {
        if let Ok(guard) = TEST_CACHE_DIR.lock() {
            if let Some(dir) = guard.as_ref() {
                return dir.clone();
            }
        }
    }
    crate::constants::data_dir().join("catalog")
}

fn models_cache_path(cache: &Path) -> PathBuf {
    cache.join("models.json")
}

fn presets_index_cache_path(cache: &Path) -> PathBuf {
    cache.join("presets-index.json")
}

fn presets_files_dir(cache: &Path) -> PathBuf {
    cache.join("presets")
}

fn meta_path(cache: &Path) -> PathBuf {
    cache.join("sync-meta.json")
}

fn is_safe_segment(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_safe_rel_path(s: &str, max_depth: usize) -> bool {
    if s.is_empty() || s.contains('\\') || s.starts_with('/') || s.ends_with('/') {
        return false;
    }
    let parts: Vec<&str> = s.split('/').collect();
    parts.len() >= 1 && parts.len() <= max_depth && parts.iter().all(|p| is_safe_segment(p))
}

fn is_safe_repo_id(s: &str) -> bool {
    let mut parts = s.split('/');
    let owner = parts.next().unwrap_or("");
    let repo = parts.next().unwrap_or("");
    parts.next().is_none() && is_safe_segment(owner) && is_safe_segment(repo)
}

fn validate_optional_str(v: &Value, key: &str) -> Result<(), String> {
    if let Some(x) = v.get(key) {
        if !x.is_null() && !x.is_string() {
            return Err(format!("字段 {key} 必须是字符串"));
        }
    }
    Ok(())
}

fn validate_model_entry(v: &Value, idx: usize) -> Result<(), String> {
    let obj = v
        .as_object()
        .ok_or_else(|| format!("第 {} 个模型条目不是对象", idx + 1))?;
    let name = obj
        .get("name")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .ok_or_else(|| format!("第 {} 个模型缺少 name", idx + 1))?;
    let hf = obj
        .get("hf")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("模型「{name}」缺少 hf"))?;
    if !is_safe_repo_id(hf) {
        return Err(format!("模型「{name}」的 hf 仓库名不合法：{hf}"));
    }
    if let Some(ms) = obj.get("ms") {
        if !ms.is_null() {
            let ms = ms
                .as_str()
                .ok_or_else(|| format!("模型「{name}」的 ms 必须是字符串或 null"))?;
            if !is_safe_repo_id(ms) {
                return Err(format!("模型「{name}」的 ms 仓库名不合法：{ms}"));
            }
        }
    }
    let folder = obj
        .get("folder")
        .and_then(|x| x.as_str())
        .ok_or_else(|| format!("模型「{name}」缺少 folder"))?;
    if !is_safe_segment(folder) {
        return Err(format!("模型「{name}」的 folder 不合法：{folder}"));
    }
    if let Some(subdir) = obj.get("subdir") {
        if !subdir.is_null() {
            let subdir = subdir
                .as_str()
                .ok_or_else(|| format!("模型「{name}」的 subdir 必须是字符串"))?;
            if !is_safe_rel_path(subdir, 8) {
                return Err(format!("模型「{name}」的 subdir 不合法：{subdir}"));
            }
        }
    }
    if let Some(include) = obj.get("include") {
        if !include.is_null() {
            let include = include
                .as_str()
                .ok_or_else(|| format!("模型「{name}」的 include 必须是字符串"))?;
            if include.trim().is_empty()
                || include.contains("..")
                || include.starts_with('/')
                || include.starts_with('\\')
                || include.chars().any(|c| c.is_control())
            {
                return Err(format!("模型「{name}」的 include 不合法：{include}"));
            }
        }
    }
    for key in ["sizeGb", "reserveGb"] {
        if let Some(x) = obj.get(key) {
            let num = x
                .as_f64()
                .ok_or_else(|| format!("模型「{name}」的 {key} 必须是数字"))?;
            if !num.is_finite() || num < 0.0 {
                return Err(format!("模型「{name}」的 {key} 必须是非负有限数字"));
            }
        }
    }
    if let Some(x) = obj.get("lora") {
        if !x.is_null() && !x.is_boolean() {
            return Err(format!("模型「{name}」的 lora 必须是布尔值"));
        }
    }
    for key in ["tag", "tagClass", "note", "sizeNote"] {
        validate_optional_str(v, key).map_err(|e| format!("模型「{name}」：{e}"))?;
    }
    Ok(())
}

/// 校验并解析仓库模型清单 `models/index.json`，返回（模型数组，updatedAt）。
pub fn parse_models_manifest(bytes: &[u8]) -> Result<(Vec<Value>, String), String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| format!("模型清单不是合法 JSON：{e}"))?;
    let schema = root
        .get("schema")
        .and_then(|x| x.as_u64())
        .ok_or_else(|| "模型清单缺少 schema".to_string())?;
    if schema != 1 {
        return Err(format!("模型清单 schema 不受支持：{schema}"));
    }
    let updated_at = root
        .get("updatedAt")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let list = root
        .get("models")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "模型清单缺少 models 数组".to_string())?;
    if list.is_empty() {
        return Err("模型清单 models 数组为空".to_string());
    }
    let mut seen_hf = BTreeSet::new();
    for (idx, item) in list.iter().enumerate() {
        validate_model_entry(item, idx)?;
        let hf = item.get("hf").and_then(|x| x.as_str()).unwrap_or("");
        if !seen_hf.insert(hf.to_string()) {
            return Err(format!("模型清单存在重复 hf 仓库：{hf}"));
        }
    }
    Ok((list.clone(), updated_at))
}

fn validate_preset_entry(entry: &PresetEntry, idx: usize) -> Result<PresetEntry, String> {
    let label = if entry.name.trim().is_empty() {
        format!("第 {} 个预设", idx + 1)
    } else {
        format!("预设「{}」", entry.name.trim())
    };
    if !is_safe_segment(entry.id.trim()) {
        return Err(format!("{label} 的 id 不合法"));
    }
    if entry.name.trim().is_empty() {
        return Err(format!("第 {} 个预设缺少 name", idx + 1));
    }
    if !is_safe_segment(entry.file.trim()) || !entry.file.to_ascii_lowercase().ends_with(".json") {
        return Err(format!("{label} 的 file 必须是预设目录下的 .json 文件名"));
    }
    if !entry.target.starts_with("configs/")
        || !entry.target.to_ascii_lowercase().ends_with(".json")
        || !is_safe_rel_path(&entry.target, 8)
    {
        return Err(format!("{label} 的 target 必须是 configs/ 下的安全相对 .json 路径"));
    }
    if entry.size == 0 {
        return Err(format!("{label} 的 size 必须大于 0"));
    }
    let sha = entry.sha256.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("{label} 的 sha256 必须是 64 位十六进制"));
    }
    Ok(PresetEntry {
        id: entry.id.trim().to_string(),
        name: entry.name.trim().to_string(),
        description: entry.description.trim().to_string(),
        file: entry.file.trim().to_string(),
        target: entry.target.trim().to_string(),
        size: entry.size,
        sha256: sha,
    })
}

/// 校验并解析仓库预设清单 `presets/index.json`。
pub fn parse_presets_manifest(bytes: &[u8]) -> Result<PresetManifest, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| format!("预设清单不是合法 JSON：{e}"))?;
    let schema = root
        .get("schema")
        .and_then(|x| x.as_u64())
        .ok_or_else(|| "预设清单缺少 schema".to_string())?;
    if schema != 1 {
        return Err(format!("预设清单 schema 不受支持：{schema}"));
    }
    let updated_at = root
        .get("updatedAt")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let list = root
        .get("presets")
        .and_then(|x| x.as_array())
        .ok_or_else(|| "预设清单缺少 presets 数组".to_string())?;
    if list.is_empty() {
        return Err("预设清单 presets 数组为空".to_string());
    }
    let mut seen_ids = BTreeSet::new();
    let mut seen_files = BTreeSet::new();
    let mut seen_targets = BTreeSet::new();
    let mut presets = Vec::with_capacity(list.len());
    for (idx, raw) in list.iter().enumerate() {
        let entry: PresetEntry = serde_json::from_value(raw.clone())
            .map_err(|e| format!("第 {} 个预设字段不完整：{e}", idx + 1))?;
        let entry = validate_preset_entry(&entry, idx)?;
        if !seen_ids.insert(entry.id.clone()) {
            return Err(format!("预设清单存在重复 id：{}", entry.id));
        }
        if !seen_files.insert(entry.file.clone()) {
            return Err(format!("预设清单存在重复 file：{}", entry.file));
        }
        if !seen_targets.insert(entry.target.clone()) {
            return Err(format!("预设清单存在重复 target：{}", entry.target));
        }
        presets.push(entry);
    }
    Ok(PresetManifest {
        schema: 1,
        updated_at,
        presets,
    })
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    Ok(sha256_bytes(&bytes))
}

fn verify_bytes(bytes: &[u8], size: u64, sha256: &str) -> bool {
    if bytes.len() as u64 != size {
        return false;
    }
    sha256_bytes(bytes).eq_ignore_ascii_case(sha256)
}

fn verify_file(path: &Path, size: u64, sha256: &str) -> bool {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == size => {}
        _ => return false,
    }
    matches!(sha256_file(path), Ok(got) if got.eq_ignore_ascii_case(sha256))
}

fn read_meta(cache: &Path) -> SyncMeta {
    fs::read(meta_path(cache))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<SyncMeta>(&bytes).ok())
        .unwrap_or_default()
}

fn write_meta(cache: &Path, meta: &SyncMeta) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(meta).map_err(|e| e.to_string())?;
    atomic_write(&meta_path(cache), &bytes)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录 {} 失败：{e}", parent.display()))?;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "tmp".to_string());
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}-{nanos}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败：{e}"))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows 上目标已存在时 rename 可能失败；删除目标后再替换。
            if path.exists() {
                if fs::remove_file(path).is_ok() {
                    if fs::rename(&tmp, path).is_ok() {
                        return Ok(());
                    }
                }
            }
            let _ = fs::remove_file(&tmp);
            Err(format!("替换文件 {} 失败：{first}", path.display()))
        }
    }
}

fn read_presets_manifest_from(cache: &Path) -> Option<PresetManifest> {
    let bytes = fs::read(presets_index_cache_path(cache)).ok()?;
    parse_presets_manifest(&bytes).ok()
}

fn load_snapshot_from_with(cache: &Path, lx_dir: Option<&Path>) -> CatalogSnapshot {
    let meta = read_meta(cache);
    let mut snap = CatalogSnapshot {
        models_error: meta.models_error.clone(),
        presets_error: meta.presets_error.clone(),
        preset_errors: meta.preset_errors.clone(),
        last_sync_at: meta.last_sync_at.clone(),
        ..Default::default()
    };
    if let Ok(bytes) = fs::read(models_cache_path(cache)) {
        if let Ok((models, updated_at)) = parse_models_manifest(&bytes) {
            snap.models = models;
            snap.models_updated_at = if meta.models_updated_at.trim().is_empty() {
                updated_at
            } else {
                meta.models_updated_at.clone()
            };
            snap.models_source = if meta.models_source.trim().is_empty() {
                "cache".to_string()
            } else {
                meta.models_source.clone()
            };
        }
    }
    if let Some(manifest) = read_presets_manifest_from(cache) {
        snap.presets_updated_at = if meta.presets_updated_at.trim().is_empty() {
            manifest.updated_at.clone()
        } else {
            meta.presets_updated_at.clone()
        };
        snap.presets_source = if meta.presets_source.trim().is_empty() {
            "cache".to_string()
        } else {
            meta.presets_source.clone()
        };
        let lx_ok = lx_dir.map(|p| !p.as_os_str().is_empty()).unwrap_or(false);
        for entry in manifest.presets {
            let cache_file = presets_files_dir(cache).join(&entry.file);
            let cached = verify_file(&cache_file, entry.size, &entry.sha256);
            let installed = if cached && lx_ok {
                let lx = lx_dir.unwrap();
                verify_file(&lx.join(&entry.target), entry.size, &entry.sha256)
            } else {
                false
            };
            let source = if cached {
                meta.preset_sources
                    .get(&entry.id)
                    .cloned()
                    .unwrap_or_else(|| "cache".to_string())
            } else {
                String::new()
            };
            snap.presets.push(PresetRuntimeEntry {
                id: entry.id,
                name: entry.name,
                description: entry.description,
                file: entry.file,
                target: entry.target,
                size: entry.size,
                sha256: entry.sha256,
                cached,
                installed,
                source,
            });
        }
    }
    snap
}

/// 读取本地缓存的仓库在线目录快照（不发起网络请求）。
pub fn load_snapshot(lx_dir: Option<&Path>) -> CatalogSnapshot {
    load_snapshot_from_with(&cache_dir(), lx_dir)
}

fn source_label(source: &str) -> &str {
    match source {
        "github" => "GitHub",
        "cnb" => "CNB",
        _ => "本地缓存",
    }
}

fn fetch_validated_with<F, V>(
    rel_path: &str,
    validate: &V,
    fetch_one: &F,
) -> Result<(Vec<u8>, &'static str), String>
where
    F: Fn(&str, &str) -> Result<Vec<u8>, String>,
    V: Fn(&[u8]) -> Result<(), String>,
{
    let candidates = [
        ("github", GITHUB_RAW_BASE),
        ("cnb", CNB_RAW_BASE),
    ];
    let mut errors = Vec::new();
    for (source, base) in candidates {
        let url = format!("{base}{rel_path}");
        match fetch_one(&url, source) {
            Ok(bytes) => match validate(&bytes) {
                Ok(()) => return Ok((bytes, source)),
                Err(err) => errors.push(format!("{} 内容校验失败：{err}", source_label(source))),
            },
            Err(err) => errors.push(format!("{}：{err}", source_label(source))),
        }
    }
    Err(errors.join("；"))
}

fn curl_fetch(url: &str, source: &str) -> Result<Vec<u8>, String> {
    let (connect_timeout, max_time) = if source == "github" {
        ("4", "8")
    } else {
        ("5", "20")
    };
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let mut cmd = Command::new(curl);
    cmd.args([
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        "--connect-timeout",
        connect_timeout,
        "--max-time",
        max_time,
        "--speed-limit",
        "1024",
        "--speed-time",
        "4",
        "-A",
        REQUEST_UA,
        "-H",
        "Cache-Control: no-cache",
        url,
    ]);
    hide_console(&mut cmd);
    let out = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("无法运行 curl：{e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("网络请求失败（curl 退出码 {}）", out.status.code().unwrap_or(-1))
        } else {
            err
        });
    }
    if out.stdout.is_empty() {
        return Err("返回空响应".to_string());
    }
    Ok(out.stdout)
}

#[cfg(windows)]
fn hide_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(crate::process::CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_cmd: &mut Command) {}

/// 从 GitHub 优先、CNB 托底拉取清单与预设；失败时保留旧缓存并返回快照中的错误信息。
pub fn sync_repository_catalog_to_with<F>(
    cache: &Path,
    lx_dir: Option<&Path>,
    fetch_one: &F,
) -> CatalogSnapshot
where
    F: Fn(&str, &str) -> Result<Vec<u8>, String>,
{
    let _ = fs::create_dir_all(presets_files_dir(cache));
    let mut meta = read_meta(cache);

    // 1) 模型清单
    meta.models_error.clear();
    let validate_models = |bytes: &[u8]| parse_models_manifest(bytes).map(|_| ());
    match fetch_validated_with(MODELS_REL, &validate_models, fetch_one) {
        Ok((bytes, source)) => {
            let (models, updated_at) =
                parse_models_manifest(&bytes).expect("validated models manifest must parse");
            let count = models.len();
            match atomic_write(&models_cache_path(cache), &bytes) {
                Ok(()) => {
                    meta.models_source = source.to_string();
                    meta.models_updated_at = updated_at;
                    crate::log::app_log(&format!(
                        "catalog: 模型清单已从 {} 在线获取（{} 项）",
                        source_label(source),
                        count
                    ));
                }
                Err(err) => {
                    meta.models_error = format!("模型清单写入缓存失败：{err}");
                    crate::log::app_log(&format!("catalog: {}", meta.models_error));
                }
            }
        }
        Err(err) => {
            meta.models_source = "cache".to_string();
            meta.models_error = format!("模型清单在线获取失败：{err}");
            crate::log::app_log(&format!(
                "catalog: {}（使用本地缓存或等待重试）",
                meta.models_error
            ));
        }
    }

    // 2) 预设清单 + 缺失/更新的预设文件
    meta.presets_error.clear();
    meta.preset_errors.clear();
    let validate_presets = |bytes: &[u8]| parse_presets_manifest(bytes).map(|_| ());
    let manifest_opt = match fetch_validated_with(PRESETS_INDEX_REL, &validate_presets, fetch_one) {
        Ok((bytes, source)) => {
            let parsed = parse_presets_manifest(&bytes).expect("validated presets manifest must parse");
            match atomic_write(&presets_index_cache_path(cache), &bytes) {
                Ok(()) => {
                    meta.presets_source = source.to_string();
                    meta.presets_updated_at = parsed.updated_at.clone();
                    crate::log::app_log(&format!(
                        "catalog: 预设清单已从 {} 在线获取（{} 项）",
                        source_label(source),
                        parsed.presets.len()
                    ));
                }
                Err(err) => {
                    meta.presets_error = format!("预设清单写入缓存失败：{err}");
                    crate::log::app_log(&format!("catalog: {}", meta.presets_error));
                }
            }
            Some(parsed)
        }
        Err(err) => {
            meta.presets_source = "cache".to_string();
            meta.presets_error = format!("预设清单在线获取失败：{err}");
            crate::log::app_log(&format!(
                "catalog: {}（尝试使用本地缓存）",
                meta.presets_error
            ));
            read_presets_manifest_from(cache)
        }
    };

    if let Some(manifest) = manifest_opt {
        let expected_ids: BTreeSet<String> = manifest.presets.iter().map(|p| p.id.clone()).collect();
        for entry in &manifest.presets {
            let cache_file = presets_files_dir(cache).join(&entry.file);
            if verify_file(&cache_file, entry.size, &entry.sha256) {
                if !meta.preset_sources.contains_key(&entry.id) {
                    meta.preset_sources.insert(entry.id.clone(), "cache".to_string());
                }
                continue;
            }
            let rel = format!("presets/{}", entry.file);
            let validate_file = |bytes: &[u8]| {
                if !verify_bytes(bytes, entry.size, &entry.sha256) {
                    return Err(format!(
                        "文件大小或 SHA-256 不匹配（期望 {} B / {}）",
                        entry.size, entry.sha256
                    ));
                }
                serde_json::from_slice::<Value>(bytes)
                    .map_err(|e| format!("不是合法 JSON：{e}"))?;
                Ok(())
            };
            match fetch_validated_with(&rel, &validate_file, fetch_one) {
                Ok((bytes, source)) => match atomic_write(&cache_file, &bytes) {
                    Ok(()) => {
                        meta.preset_sources.insert(entry.id.clone(), source.to_string());
                        crate::log::app_log(&format!(
                            "catalog: 预设 {} 已从 {} 下载并校验（{} B）",
                            entry.id,
                            source_label(source),
                            entry.size
                        ));
                    }
                    Err(err) => {
                        meta.preset_errors.push(format!("{}：写入缓存失败：{err}", entry.name));
                    }
                },
                Err(err) => {
                    meta.preset_errors.push(format!("{}：{err}", entry.name));
                    crate::log::app_log(&format!(
                        "catalog: 预设 {} 在线获取失败：{}",
                        entry.name, err
                    ));
                }
            }
        }
        meta.preset_sources.retain(|k, _| expected_ids.contains(k));
    }
    if !meta.preset_errors.is_empty() && meta.presets_error.is_empty() {
        meta.presets_error = format!("部分预设获取失败（{} 项）", meta.preset_errors.len());
    }

    meta.last_sync_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    if let Err(err) = write_meta(cache, &meta) {
        crate::log::app_log(&format!("catalog: 写入同步元数据失败：{err}"));
    }

    if let Some(lx) = lx_dir {
        if !lx.as_os_str().is_empty() {
            let installed = install_cached_presets_into(cache, lx);
            if installed > 0 {
                crate::log::app_log(&format!(
                    "catalog: 已将 {} 个已下载预设同步到引擎配置目录",
                    installed
                ));
            }
        }
    }
    load_snapshot_from_with(cache, lx_dir)
}

pub fn sync_repository_catalog_to(cache: &Path, lx_dir: Option<&Path>) -> CatalogSnapshot {
    let _guard = SYNC_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    sync_repository_catalog_to_with(cache, lx_dir, &curl_fetch)
}

/// 每次启动由前端调用的在线同步入口。
pub fn sync_repository_catalog(lx_dir: Option<&Path>) -> CatalogSnapshot {
    sync_repository_catalog_to(&cache_dir(), lx_dir)
}

/// 将已下载并校验通过的预设写入引擎目录（按清单 target 相对路径，仅覆盖不一致文件）。
/// 返回最终可用（已存在且 SHA-256 一致或本次成功写入）的预设数量。
pub fn install_cached_presets_into(cache: &Path, lx: &Path) -> usize {
    if !lx.is_dir() || !(lx.join("lightx2v").is_dir() || lx.join("configs").is_dir()) {
        return 0;
    }
    let Some(manifest) = read_presets_manifest_from(cache) else {
        return 0;
    };
    let mut ok = 0usize;
    for entry in manifest.presets {
        let cache_file = presets_files_dir(cache).join(&entry.file);
        let Ok(bytes) = fs::read(&cache_file) else {
            continue;
        };
        if !verify_bytes(&bytes, entry.size, &entry.sha256) {
            continue;
        }
        if serde_json::from_slice::<Value>(&bytes).is_err() {
            continue;
        }
        let target = lx.join(&entry.target);
        if fs::read(&target).ok().as_deref() == Some(bytes.as_slice()) {
            ok += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            if fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        if atomic_write(&target, &bytes).is_ok() {
            ok += 1;
        }
    }
    ok
}

/// 使用默认缓存目录安装预设到引擎。
pub fn install_cached_presets_into_default(lx: &Path) -> usize {
    install_cached_presets_into(&cache_dir(), lx)
}

/// Singularity V3 预设是否已有有效本地缓存（用于区分“未在线获取”与“写入引擎失败”）。
pub fn singularity_preset_cached(cache: &Path) -> bool {
    let Some(manifest) = read_presets_manifest_from(cache) else {
        return false;
    };
    manifest
        .presets
        .into_iter()
        .find(|p| p.id == SINGULARITY_PRESET_ID)
        .map(|p| verify_file(&presets_files_dir(cache).join(&p.file), p.size, &p.sha256))
        .unwrap_or(false)
}

pub fn singularity_preset_cached_default() -> bool {
    singularity_preset_cached(&cache_dir())
}

#[cfg(test)]
pub fn set_test_cache_dir(dir: &Path) {
    let mut guard = TEST_CACHE_DIR
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(dir.to_path_buf());
}

#[cfg(test)]
pub fn use_repo_cache_for_tests() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let root = std::env::temp_dir().join(format!(
            "lxstudio-catalog-test-cache-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(presets_files_dir(&root)).unwrap();
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let manifest = fs::read(repo.join("presets").join("index.json")).unwrap();
        let parsed = parse_presets_manifest(&manifest).unwrap();
        atomic_write(&presets_index_cache_path(&root), &manifest).unwrap();
        for p in parsed.presets {
            let bytes = fs::read(repo.join("presets").join(&p.file)).unwrap();
            atomic_write(&presets_files_dir(&root).join(&p.file), &bytes).unwrap();
        }
        set_test_cache_dir(&root);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_cache(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lxstudio-catalog-{}-{}",
            tag,
            uuid::Uuid::new_v4()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_models_json() -> Vec<u8> {
        serde_json::json!({
            "schema": 1,
            "updatedAt": "2027-01-02",
            "models": [{
                "name": "Demo",
                "hf": "owner/demo",
                "ms": null,
                "folder": "Demo",
                "tag": "T2V",
                "sizeGb": 1.5,
                "reserveGb": 2,
                "note": "demo model"
            }]
        })
        .to_string()
        .into_bytes()
    }

    fn sample_preset_bytes() -> Vec<u8> {
        br#"{"model_cls":"minimax_h3","model_variant":"ref2av"}"#.to_vec()
    }

    fn sample_presets_json(file_bytes: &[u8]) -> Vec<u8> {
        let sha = sha256_bytes(file_bytes);
        serde_json::json!({
            "schema": 1,
            "updatedAt": "2027-01-02",
            "presets": [{
                "id": SINGULARITY_PRESET_ID,
                "name": "Demo Preset",
                "description": "demo",
                "file": "demo.json",
                "target": SINGULARITY_PRESET_TARGET,
                "size": file_bytes.len(),
                "sha256": sha
            }]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn repository_manifests_are_valid() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let models = fs::read(repo.join("models").join("index.json")).unwrap();
        let (list, updated) = parse_models_manifest(&models).unwrap();
        assert!(list.len() >= 28);
        assert_eq!(updated, "2027-01-02");
        let presets = fs::read(repo.join("presets").join("index.json")).unwrap();
        let parsed = parse_presets_manifest(&presets).unwrap();
        let entry = parsed
            .presets
            .iter()
            .find(|p| p.id == SINGULARITY_PRESET_ID)
            .expect("singularity preset entry");
        assert_eq!(entry.target, SINGULARITY_PRESET_TARGET);
        let bytes = fs::read(repo.join("presets").join(&entry.file)).unwrap();
        assert!(bytes.len() as u64 == entry.size);
        assert!(sha256_bytes(&bytes).eq(&entry.sha256));
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["model_cls"], "minimax_h3");
        assert_eq!(value["use_adaln_cache"], true);
    }

    #[test]
    fn manifests_reject_unsafe_or_malformed_entries() {
        let bad_target = serde_json::json!({
            "schema": 1,
            "presets": [{
                "id": "p", "name": "P", "file": "p.json",
                "target": "configs/../evil.json", "size": 1,
                "sha256": "a".repeat(64)
            }]
        });
        assert!(parse_presets_manifest(bad_target.to_string().as_bytes()).is_err());
        let bad_file = serde_json::json!({
            "schema": 1,
            "presets": [{
                "id": "p", "name": "P", "file": "../p.json",
                "target": SINGULARITY_PRESET_TARGET, "size": 1,
                "sha256": "a".repeat(64)
            }]
        });
        assert!(parse_presets_manifest(bad_file.to_string().as_bytes()).is_err());
        let bad_sha = serde_json::json!({
            "schema": 1,
            "presets": [{
                "id": "p", "name": "P", "file": "p.json",
                "target": SINGULARITY_PRESET_TARGET, "size": 1,
                "sha256": "xyz"
            }]
        });
        assert!(parse_presets_manifest(bad_sha.to_string().as_bytes()).is_err());
        let bad_hf = serde_json::json!({
            "schema": 1,
            "models": [{"name": "X", "hf": "../escape", "folder": "X"}]
        });
        assert!(parse_models_manifest(bad_hf.to_string().as_bytes()).is_err());
        let dup_hf = serde_json::json!({
            "schema": 1,
            "models": [
                {"name": "X", "hf": "a/b", "folder": "X"},
                {"name": "Y", "hf": "a/b", "folder": "Y"}
            ]
        });
        assert!(parse_models_manifest(dup_hf.to_string().as_bytes()).is_err());
        let bad_folder = serde_json::json!({
            "schema": 1,
            "models": [{"name": "X", "hf": "a/b", "folder": "../X"}]
        });
        assert!(parse_models_manifest(bad_folder.to_string().as_bytes()).is_err());
    }

    #[test]
    fn sync_prefers_github_and_falls_back_to_cnb_on_failure_or_invalid_content() {
        let cache = temp_cache("fallback");
        let models = sample_models_json();
        let preset = sample_preset_bytes();
        let presets = sample_presets_json(&preset);
        let calls = AtomicUsize::new(0);
        let fetched = |url: &str, source: &str| -> Result<Vec<u8>, String> {
            calls.fetch_add(1, Ordering::SeqCst);
            if url.ends_with(MODELS_REL) {
                if source == "github" {
                    return Err("timed out".to_string());
                }
                return Ok(models.clone());
            }
            if url.ends_with(PRESETS_INDEX_REL) {
                if source == "github" {
                    // 模拟 GitHub 返回坏内容（触发校验失败后走 CNB）
                    return Ok(b"<html>portal</html>".to_vec());
                }
                return Ok(presets.clone());
            }
            if url.ends_with("presets/demo.json") {
                if source == "github" {
                    return Err("slow".to_string());
                }
                return Ok(preset.clone());
            }
            Err("unexpected url".to_string())
        };
        let snap = sync_repository_catalog_to_with(&cache, None, &fetched);
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models_source, "cnb");
        assert!(snap.models_error.is_empty(), "{}", snap.models_error);
        assert_eq!(snap.presets_source, "cnb");
        assert!(snap.presets_error.is_empty(), "{}", snap.presets_error);
        assert_eq!(snap.presets.len(), 1);
        assert!(snap.presets[0].cached);
        assert_eq!(snap.presets[0].source, "cnb");
        assert!(cache.join("models.json").is_file());
        assert!(cache.join("presets").join("demo.json").is_file());

        // 第二次：GitHub 可用时应重新切回 GitHub 优先，且已缓存预设无需重复下载。
        let verified_downloads = AtomicUsize::new(0);
        let fetched2 = |url: &str, source: &str| -> Result<Vec<u8>, String> {
            if source != "github" {
                return Err("cnb should not be called".to_string());
            }
            if url.ends_with(MODELS_REL) {
                return Ok(models.clone());
            }
            if url.ends_with(PRESETS_INDEX_REL) {
                return Ok(presets.clone());
            }
            verified_downloads.fetch_add(1, Ordering::SeqCst);
            Ok(preset.clone())
        };
        let snap2 = sync_repository_catalog_to_with(&cache, None, &fetched2);
        assert_eq!(snap2.models_source, "github");
        assert_eq!(snap2.presets_source, "github");
        assert_eq!(snap2.presets[0].source, "cnb");
        assert_eq!(verified_downloads.load(Ordering::SeqCst), 0);
        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn sync_keeps_cache_when_both_sources_offline_and_installs_presets_when_available() {
        let cache = temp_cache("offline");
        let models = sample_models_json();
        let preset = sample_preset_bytes();
        let presets = sample_presets_json(&preset);
        let online = |url: &str, _source: &str| -> Result<Vec<u8>, String> {
            if url.ends_with(MODELS_REL) {
                Ok(models.clone())
            } else if url.ends_with(PRESETS_INDEX_REL) {
                Ok(presets.clone())
            } else {
                Ok(preset.clone())
            }
        };
        let snap = sync_repository_catalog_to_with(&cache, None, &online);
        assert_eq!(snap.models_source, "github");
        assert!(snap.presets[0].cached);

        let engine = temp_cache("offline-engine");
        fs::create_dir_all(engine.join("lightx2v")).unwrap();
        let offline = |_url: &str, _source: &str| -> Result<Vec<u8>, String> {
            Err("offline".to_string())
        };
        let snap_offline = sync_repository_catalog_to_with(&cache, Some(&engine), &offline);
        assert_eq!(snap_offline.models.len(), 1, "cached models must survive offline sync");
        assert_eq!(snap_offline.models_source, "cache");
        assert!(snap_offline.models_error.contains("在线获取失败"));
        assert!(snap_offline.presets[0].cached);
        assert!(snap_offline.presets[0].installed, "cached preset should install offline");
        assert!(engine.join(SINGULARITY_PRESET_TARGET).is_file());
        assert!(verify_file(
            &engine.join(SINGULARITY_PRESET_TARGET),
            preset.len() as u64,
            &sha256_bytes(&preset)
        ));
        let _ = fs::remove_dir_all(&cache);
        let _ = fs::remove_dir_all(&engine);
    }

    #[test]
    fn install_refuses_bad_cache_and_updates_stale_engine_preset() {
        let cache = temp_cache("install");
        let preset = sample_preset_bytes();
        let presets = sample_presets_json(&preset);
        let fetched = |url: &str, _source: &str| -> Result<Vec<u8>, String> {
            if url.ends_with(MODELS_REL) {
                Ok(sample_models_json())
            } else if url.ends_with(PRESETS_INDEX_REL) {
                Ok(presets.clone())
            } else {
                Ok(preset.clone())
            }
        };
        sync_repository_catalog_to_with(&cache, None, &fetched);
        let engine = temp_cache("install-engine");
        fs::create_dir_all(engine.join("lightx2v")).unwrap();
        let target = engine.join(SINGULARITY_PRESET_TARGET);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, b"{}").unwrap();
        assert_eq!(install_cached_presets_into(&cache, &engine), 1);
        assert_eq!(fs::read(&target).unwrap(), preset);
        // 缓存被篡改后不再安装/覆盖引擎文件
        fs::write(cache.join("presets").join("demo.json"), b"tampered").unwrap();
        fs::write(&target, b"keep").unwrap();
        assert_eq!(install_cached_presets_into(&cache, &engine), 0);
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert!(!singularity_preset_cached(&cache));
        let _ = fs::remove_dir_all(&cache);
        let _ = fs::remove_dir_all(&engine);
    }
}
