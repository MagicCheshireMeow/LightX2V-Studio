mod backend;
mod catalog;
mod command;
mod config;
mod constants;
mod dl_source;
mod downloads;
mod engine;
mod hardware;
mod installer;
mod locale;
mod log;
mod prep;
mod process;
mod queue;
mod runtime;
mod skills;
mod taskbar;
mod update;
mod util;
mod works;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State, WebviewWindow};

use command::GenerationRequest;
use config::{Config, EnvConfig, InstallPrefs};
use installer::Installer;
use runtime::Runtime;

/// 关闭确认放行标记：只有用户在应用自建确认框里选择「退出并关闭」后才会置 true。
static ALLOW_CLOSE: AtomicBool = AtomicBool::new(false);

pub struct AppState {
    pub config: std::sync::Mutex<Config>,
    pub runtime: Arc<Runtime>,
    pub installer: Arc<Installer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    app_name: String,
    version: String,
    tagline: String,
    data_dir: String,
    config_path: String,
    queue_path: String,
    logs_dir: String,
    outputs_dir: String,
    skills_dir: String,
    exe_dir: String,
    config_exists: bool,
}

#[tauri::command(rename = "getAppInfo")]
fn get_app_info() -> AppInfo {
    AppInfo {
        app_name: constants::APP_NAME.to_string(),
        version: constants::VERSION.to_string(),
        tagline: constants::TAGLINE.to_string(),
        data_dir: constants::data_dir().to_string_lossy().to_string(),
        config_path: constants::config_path().to_string_lossy().to_string(),
        queue_path: constants::queue_path().to_string_lossy().to_string(),
        logs_dir: constants::logs_dir().to_string_lossy().to_string(),
        outputs_dir: constants::outputs_dir().to_string_lossy().to_string(),
        skills_dir: constants::skills_dir().to_string_lossy().to_string(),
        exe_dir: constants::exe_dir().to_string_lossy().to_string(),
        config_exists: constants::config_path().exists(),
    }
}

#[tauri::command(rename = "loadConfig")]
fn load_config(state: State<AppState>) -> Config {
    state
        .config
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

#[tauri::command(rename = "saveConfig")]
fn save_config(cfg: Config, state: State<AppState>) -> Result<Config, String> {
    let saved = config::save(&cfg)?;
    {
        let mut guard = state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = saved.clone();
    }
    // 2.9.2：下载并发上限修改后立即生效，并拉起等待中的排队任务
    state.runtime.set_download_concurrency(saved.ui.dl_concurrency);
    // 2.9.2 追加修正：修改 Python / 引擎目录等配置后同步刷新续传上下文，避免排队 / 中断任务仍用旧环境。
    let (py, _) = engine::resolve_python(&saved.env);
    state.runtime.set_resume_ctx(py.to_string_lossy().to_string(), saved.env.lightx2v_dir.clone());
    let rt = state.runtime.clone();
    tauri::async_runtime::spawn(async move {
        rt.schedule_downloads().await;
    });
    log::app_log("config: saved");
    Ok(saved)
}

#[tauri::command(rename = "pickFolder")]
async fn pick_folder(title: Option<String>, start: Option<String>) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(t) = title {
            if !t.trim().is_empty() {
                dialog = dialog.set_title(t);
            }
        }
        if let Some(s) = start {
            let p = PathBuf::from(s.trim());
            if p.is_dir() {
                dialog = dialog.set_directory(p);
            }
        }
        dialog.pick_folder().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command(rename = "pickFile")]
async fn pick_file(
    title: Option<String>,
    start: Option<String>,
    kind: Option<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(t) = title {
            if !t.trim().is_empty() {
                dialog = dialog.set_title(t);
            }
        }
        if let Some(s) = start {
            let p = PathBuf::from(s.trim());
            if p.is_dir() {
                dialog = dialog.set_directory(p);
            } else if let Some(parent) = p.parent() {
                if parent.is_dir() {
                    dialog = dialog.set_directory(parent);
                }
            }
        }
        match kind.as_deref().unwrap_or("") {
            "image" => dialog = dialog.add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"]),
            "audio" => dialog = dialog.add_filter("音频", &["wav", "mp3", "flac", "m4a", "ogg"]),
            "video" => dialog = dialog.add_filter("视频", &["mp4", "mov", "webm", "mkv", "avi"]),
            "lora" => dialog = dialog.add_filter("LoRA 权重", &["safetensors", "pt", "bin", "ckpt"]),
            "json" => dialog = dialog.add_filter("JSON 配置", &["json"]),
            "skilljson" => dialog = dialog.add_filter("LightX2V 技能导出文件", &["json"]),
            "zip" => dialog = dialog.add_filter("ZIP 压缩包", &["zip"]),
            "python" => dialog = dialog.add_filter("Python 解释器", &["exe"]),
            _ => {}
        }
        dialog.pick_file().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command(rename = "scanEnv")]
async fn scan_env(env: EnvConfig) -> engine::EnvReport {
    engine::scan_env(&env).await
}

#[tauri::command(rename = "scanConfigs")]
async fn scan_configs(lightx2v_dir: String) -> Vec<engine::ConfigEntry> {
    tauri::async_runtime::spawn_blocking(move || engine::scan_configs(&lightx2v_dir))
        .await
        .unwrap_or_default()
}

#[tauri::command(rename = "scanModels")]
async fn scan_models(models_dir: String) -> Vec<engine::ModelEntry> {
    // 2.9.2 追加修正：大模型目录递归统计放到阻塞线程池，避免卡住 WebView 主线程。
    tauri::async_runtime::spawn_blocking(move || engine::scan_models(&models_dir))
        .await
        .unwrap_or_default()
}

#[tauri::command(rename = "pickFiles")]
async fn pick_files(
    title: Option<String>,
    start: Option<String>,
    kind: Option<String>,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(t) = title {
            if !t.trim().is_empty() {
                dialog = dialog.set_title(t);
            }
        }
        if let Some(s) = start {
            let p = PathBuf::from(s.trim());
            if p.is_dir() {
                dialog = dialog.set_directory(p);
            }
        }
        match kind.as_deref().unwrap_or("") {
            "image" => dialog = dialog.add_filter("图片", &["png", "jpg", "jpeg", "webp", "bmp"]),
            "audio" => dialog = dialog.add_filter("音频", &["wav", "mp3", "flac", "m4a", "ogg"]),
            "video" => dialog = dialog.add_filter("视频", &["mp4", "mov", "webm", "mkv", "avi"]),
            "lora" => dialog = dialog.add_filter("LoRA 权重", &["safetensors", "pt", "bin", "ckpt"]),
            _ => {}
        }
        dialog
            .pick_files()
            .map(|list| list.into_iter().map(|p| p.to_string_lossy().to_string()).collect())
            .unwrap_or_default()
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command(rename = "pickSaveFile")]
async fn pick_save_file(
    title: Option<String>,
    default_name: Option<String>,
    kind: Option<String>,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new();
        if let Some(t) = title {
            if !t.trim().is_empty() {
                dialog = dialog.set_title(t);
            }
        }
        if let Some(n) = default_name {
            if !n.trim().is_empty() {
                dialog = dialog.set_file_name(n.trim());
            }
        }
        match kind.as_deref().unwrap_or("") {
            "skilljson" => dialog = dialog.add_filter("LightX2V 技能导出文件", &["json"]),
            "json" => dialog = dialog.add_filter("JSON", &["json"]),
            _ => {}
        }
        dialog.save_file().map(|p| p.to_string_lossy().to_string())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command(rename = "scanLoras")]
async fn scan_loras(models_dir: String) -> Vec<engine::LoraFileEntry> {
    tauri::async_runtime::spawn_blocking(move || engine::scan_lora_files(&models_dir))
        .await
        .unwrap_or_default()
}

/// 2.0 资产中心 · 作品：扫描输出目录一级媒体文件 + 侧车元数据（按修改时间倒序）。
#[tauri::command(rename = "listWorks")]
async fn list_works(dirs: Vec<String>, limit: Option<usize>) -> Vec<works::WorkEntry> {
    let limit = limit.unwrap_or(300).min(1000);
    tauri::async_runtime::spawn_blocking(move || works::scan_works(&dirs, limit))
        .await
        .unwrap_or_default()
}

/// 2.0 资产中心 · 作品：删除白名单输出目录内的作品（含侧车 `.meta.json`）。
#[tauri::command(rename = "removeWork")]
fn remove_work(path: String, roots: Vec<String>) -> Result<(), String> {
    works::remove_work(&path, &roots)
}

#[tauri::command(rename = "engineStatus")]
async fn engine_status(env: EnvConfig, install: InstallPrefs, state: State<'_, AppState>) -> Result<installer::EngineStatus, String> {
    Ok(installer::engine_status(&env, &install, &state.installer).await)
}

#[tauri::command(rename = "engineInstall")]
async fn engine_install(opts: installer::InstallOptions, state: State<'_, AppState>) -> Result<String, String> {
    let cfg = state
        .config
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    state.installer.start(cfg, opts).await
}

#[tauri::command(rename = "engineInstallState")]
async fn engine_install_state(state: State<'_, AppState>) -> Result<installer::InstallStateView, String> {
    Ok(state.installer.state_view().await)
}

#[tauri::command(rename = "engineInstallStop")]
async fn engine_install_stop(state: State<'_, AppState>) -> Result<(), String> {
    state.installer.stop().await
}

#[tauri::command(rename = "skillList")]
fn skill_list(lightx2v_dir: String) -> Vec<skills::SkillInfo> {
    skills::list_skills(&lightx2v_dir)
}

#[tauri::command(rename = "skillCreate")]
fn skill_create(payload: skills::SkillCreatePayload) -> Result<skills::SkillInfo, String> {
    skills::create_skill(payload)
}

#[tauri::command(rename = "skillDelete")]
fn skill_delete(id: String) -> Result<(), String> {
    skills::delete_skill(&id)
}

#[tauri::command(rename = "skillImportFolder")]
fn skill_import_folder(path: String) -> Result<skills::ImportResult, String> {
    skills::import_folder(&path)
}

#[tauri::command(rename = "skillImportFile")]
fn skill_import_file(path: String) -> Result<skills::SkillInfo, String> {
    skills::import_file(&path)
}

#[tauri::command(rename = "skillImportZip")]
fn skill_import_zip(path: String) -> Result<skills::ImportResult, String> {
    skills::import_zip(&path)
}

#[tauri::command(rename = "skillInstallUrl")]
async fn skill_install_url(url: String) -> Result<skills::ImportResult, String> {
    tauri::async_runtime::spawn_blocking(move || skills::install_from_url(&url))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command(rename = "skillExport")]
fn skill_export(id: String, dest: String, lightx2v_dir: String) -> Result<(), String> {
    skills::export_skill(&id, &dest, &lightx2v_dir)
}

#[tauri::command(rename = "skillDraftBody")]
fn skill_draft_body(title: String, description: String, task: String, model_cls: String, config: String) -> String {
    skills::draft_body(&title, &description, &task, &model_cls, &config)
}

#[tauri::command(rename = "buildPreview")]
fn build_preview(req: GenerationRequest) -> command::BuildResult {
    command::build(&req, constants::data_dir())
}

#[tauri::command(rename = "runGenerate")]
async fn run_generate(req: GenerationRequest, state: State<'_, AppState>) -> Result<queue::QueueTask, String> {
    state.runtime.run_now(req).await
}

#[tauri::command(rename = "queueEnqueue")]
async fn queue_enqueue(req: GenerationRequest, state: State<'_, AppState>) -> Result<queue::QueueTask, String> {
    state.runtime.enqueue(req, false).await
}

#[tauri::command(rename = "queueList")]
async fn queue_list(state: State<'_, AppState>) -> Result<runtime::QueuePayload, String> {
    Ok(state.runtime.queue_payload().await)
}

#[tauri::command(rename = "queueCancel")]
async fn queue_cancel(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.runtime.cancel_task(&task_id).await
}

#[tauri::command(rename = "queueRetry")]
async fn queue_retry(task_id: String, state: State<'_, AppState>) -> Result<queue::QueueTask, String> {
    state.runtime.retry_task(&task_id).await
}

#[tauri::command(rename = "queueDelete")]
async fn queue_delete(task_id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.runtime.delete_task(&task_id).await
}

#[tauri::command(rename = "queueClearFinished")]
async fn queue_clear_finished(state: State<'_, AppState>) -> Result<usize, String> {
    Ok(state.runtime.clear_finished().await)
}

#[tauri::command(rename = "stopRun")]
async fn stop_run(state: State<'_, AppState>) -> Result<(), String> {
    state.runtime.stop_current().await
}

#[tauri::command(rename = "getRunState")]
async fn get_run_state(state: State<'_, AppState>) -> Result<runtime::RunStateView, String> {
    Ok(state.runtime.run_state_view().await)
}

#[tauri::command(rename = "getTaskLog")]
async fn get_task_log(task_id: String, state: State<'_, AppState>) -> Result<String, String> {
    Ok(state.runtime.task_log(&task_id).await)
}

#[tauri::command(rename = "startDownload")]
async fn start_download(
    repo: String,
    source: String,
    ms_repo: Option<String>,
    target_dir: String,
    include: Option<Vec<String>>,
    title: Option<String>,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let env = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .clone()
    };
    let (python, _) = engine::resolve_python(&env);
    state
        .runtime
        .start_download(
            &python.to_string_lossy(),
            &env.lightx2v_dir,
            &repo,
            &source,
            ms_repo.as_deref().unwrap_or(""),
            &target_dir,
            &include.unwrap_or_default(),
            title.as_deref(),
        )
        .await
}

#[tauri::command(rename = "previewDownloadSource")]
async fn preview_download_source(
    state: State<'_, AppState>,
    repo: String,
    ms_repo: Option<String>,
    include: Option<Vec<String>>,
) -> Result<dl_source::ResolvedSource, String> {
    let ms = ms_repo.unwrap_or_default();
    let inc = include.unwrap_or_default();
    let mut probe_ms = ms.as_str();
    if dl_source::modelscope_eligible(&ms, &inc) {
        let env = {
            state
                .config
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .env
                .clone()
        };
        let (py, _) = engine::resolve_python(&env);
        let py_str = py.to_string_lossy().to_string();
        if py_str.trim().is_empty() || !runtime::python_has_modelscope(&py_str).await {
            probe_ms = "";
        }
    }
    Ok(dl_source::resolve_source(&repo, probe_ms, &inc).await)
}

/// 2.9.2：供前端复制下载命令时解析当前 venv 实际使用的新版 / 旧版 huggingface_hub CLI 模块。
#[tauri::command(rename = "resolveHfCliModule")]
async fn resolve_hf_cli_module(state: State<'_, AppState>) -> Result<String, String> {
    let env = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .clone()
    };
    let (python, _) = engine::resolve_python(&env);
    Ok(runtime::resolve_hf_cli_module(&python.to_string_lossy()).await.to_string())
}

#[tauri::command(rename = "downloadJobs")]
async fn download_jobs(state: State<'_, AppState>) -> Result<Vec<downloads::DownloadJob>, String> {
    Ok(state.runtime.download_jobs().await)
}

#[tauri::command(rename = "pauseDownload")]
async fn pause_download(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.runtime.pause_download(&id).await
}

#[tauri::command(rename = "resumeDownload")]
async fn resume_download(id: String, state: State<'_, AppState>) -> Result<(), String> {
    let env = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .clone()
    };
    let (python, _) = engine::resolve_python(&env);
    state
        .runtime
        .resume_download(&id, &python.to_string_lossy(), &env.lightx2v_dir)
        .await
}

#[tauri::command(rename = "removeDownload")]
async fn remove_download(id: String, state: State<'_, AppState>) -> Result<(), String> {
    state.runtime.remove_download(&id).await
}

#[tauri::command(rename = "diskFree")]
fn disk_free(path: Option<String>, state: State<'_, AppState>) -> u64 {
    let given = path.unwrap_or_default();
    let dir = if given.trim().is_empty() {
        let env = state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .clone();
        if !env.models_dir.trim().is_empty() {
            PathBuf::from(env.models_dir)
        } else {
            constants::data_dir().clone()
        }
    } else {
        PathBuf::from(given.trim())
    };
    installer::disk_free_bytes(&dir)
}

#[tauri::command(rename = "singularityStatus")]
fn singularity_status(models_dir: String, lightx2v_dir: String) -> prep::SingularityStatus {
    prep::status(&models_dir, &lightx2v_dir)
}

/// 读取本地缓存的仓库在线目录快照（模型清单 / 预设状态；不发起网络请求）。
#[tauri::command(rename = "repositoryCatalog")]
fn repository_catalog(state: State<'_, AppState>) -> catalog::CatalogSnapshot {
    let lx = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .lightx2v_dir
            .clone()
    };
    if lx.trim().is_empty() {
        catalog::load_snapshot(None)
    } else {
        catalog::load_snapshot(Some(Path::new(lx.trim())))
    }
}

/// 每次启动在线拉取模型清单与预设（GitHub 优先、CNB 托底），并同步预设到引擎配置目录。
#[tauri::command(rename = "syncRepositoryCatalog")]
async fn sync_repository_catalog(
    state: State<'_, AppState>,
) -> Result<catalog::CatalogSnapshot, String> {
    let lx = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .lightx2v_dir
            .clone()
    };
    tauri::async_runtime::spawn_blocking(move || {
        let trimmed = lx.trim();
        if trimmed.is_empty() {
            catalog::sync_repository_catalog(None)
        } else {
            catalog::sync_repository_catalog(Some(Path::new(trimmed)))
        }
    })
    .await
    .map_err(|e| format!("在线同步仓库清单失败：{e}"))
}

#[tauri::command(rename = "startSingularityPrep")]
async fn start_singularity_prep(
    models_dir: Option<String>,
    lightx2v_dir: Option<String>,
    force: Option<bool>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let env = {
        state
            .config
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .env
            .clone()
    };
    let (python, _) = engine::resolve_python(&env);
    let models = models_dir
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| env.models_dir.clone());
    let lx = lightx2v_dir
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| env.lightx2v_dir.clone());
    let effective_backend = {
        let gpus = engine::probe_gpus_for(&env.device_backend).await;
        backend::resolve_backend(&env.device_backend, &gpus)
    };
    state
        .runtime
        .start_prep(
            &python.to_string_lossy(),
            &models,
            &lx,
            force.unwrap_or(false),
            &env.cuda_devices,
            &effective_backend,
        )
        .await
}

/// 2.9.2：图片预览读取改为异步阻塞任务，避免整图读取 + base64 编码占用 WebView IPC / 主线程。
#[tauri::command(rename = "readImageDataUrl")]
async fn read_image_data_url(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || read_image_data_url_blocking(path))
        .await
        .map_err(|e| format!("读取图片失败：{}", e))?
}

fn read_image_data_url_blocking(path: String) -> Result<String, String> {
    let p = PathBuf::from(path.trim());
    if !p.is_file() {
        return Err("图片文件不存在".to_string());
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "gif" => "image/gif",
        _ => return Err("不支持的图片格式（支持 png / jpg / webp / bmp / gif）".to_string()),
    };
    let meta = std::fs::metadata(&p).map_err(|e| e.to_string())?;
    if meta.len() > 16 * 1024 * 1024 {
        return Err("图片超过 16MB，已跳过预览".to_string());
    }
    let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
    Ok(format!("data:{};base64,{}", mime, util::base64_encode(&bytes)))
}

#[tauri::command(rename = "readAppLog")]
fn read_app_log(limit: Option<usize>) -> Vec<String> {
    log::read_app_log(limit.unwrap_or(500))
}

#[tauri::command(rename = "clearAppLog")]
fn clear_app_log() {
    log::clear_app_log();
}

#[tauri::command(rename = "openPath")]
fn open_path(path: String) -> Result<(), String> {
    let p = Path::new(path.trim());
    if path.trim().is_empty() {
        return Err("路径为空".to_string());
    }
    if !p.exists() {
        return Err(format!("路径不存在：{}", path));
    }
    process::reveal_in_explorer(p)
}

/// 允许由 `openUrl` 交给系统处理的外部地址：http/https 链接与 mailto 邮件地址。
/// 拒绝空串、含空白 / 控制字符的地址，以及 file: / javascript: 等其它协议。
fn external_url_allowed(url: &str) -> bool {
    let u = url.trim();
    if u.is_empty() || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let lower = u.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
}

#[tauri::command(rename = "openUrl")]
fn open_url(url: String) -> Result<(), String> {
    let u = url.trim();
    if !external_url_allowed(u) {
        return Err("仅支持打开 http/https/mailto 链接".to_string());
    }
    process::open_url(u)
}

/// 2.8.0 自更新：查询 GitHub Releases 最新版本（后台线程运行 curl，避免阻塞界面）。
#[tauri::command(rename = "checkUpdate")]
async fn check_update() -> Result<update::UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(update::check_update)
        .await
        .map_err(|e| e.to_string())?
}

/// 2.8.0 自更新：下载最新 exe → 校验 SHA-256 → 启动替换脚本并退出重启。
#[tauri::command(rename = "installUpdate")]
async fn install_update(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || update::install_update_blocking(&app))
        .await
        .map_err(|e| e.to_string())?
}

/// 2.9.0 硬件监控：左侧导航栏硬件卡片每 3 秒轮询一次（GPU / VRAM / CPU / RAM）。
#[tauri::command(rename = "hwSnapshot")]
async fn hw_snapshot(device: Option<u32>, backend: Option<String>) -> hardware::HwSnapshot {
    hardware::snapshot(device, backend.as_deref()).await
}

#[tauri::command(rename = "winMinimize")]
fn win_minimize(window: WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command(rename = "winToggleMaximize")]
fn win_toggle_maximize(window: WebviewWindow) -> Result<bool, String> {
    let maximized = window.is_maximized().map_err(|e| e.to_string())?;
    if maximized {
        window.unmaximize().map_err(|e| e.to_string())?;
    } else {
        window.maximize().map_err(|e| e.to_string())?;
    }
    Ok(!maximized)
}

#[tauri::command(rename = "winClose")]
fn win_close(window: WebviewWindow) -> Result<(), String> {
    // 2.1：标题栏 X 先弹关闭确认框；此命令作为已确认的退出路径（兼容旧调用）
    ALLOW_CLOSE.store(true, Ordering::SeqCst);
    window.close().map_err(|e| e.to_string())
}

#[tauri::command(rename = "winIsMaximized")]
fn win_is_maximized(window: WebviewWindow) -> Result<bool, String> {
    window.is_maximized().map_err(|e| e.to_string())
}

// ---------------------------- 2.1 系统集成：托盘 / 关闭确认 / 任务栏进度 / 外挂语言包 ----------------------------

/// 外挂语言包：动态扫描 `<数据目录>/locales` 与 `<exe>/locales` 下的 `.json.br` / `.json`（简中内置）。
#[tauri::command(rename = "listLocales")]
fn list_locales() -> Vec<locale::LocaleEntry> {
    locale::list_locales()
}

#[tauri::command(rename = "loadLocale")]
fn load_locale(lang: String) -> Result<serde_json::Value, String> {
    locale::load_locale(lang)
}

/// 最小化到托盘：隐藏主窗口，后台任务继续运行（UX-SYS-03）。
#[tauri::command(rename = "hideToTray")]
fn hide_to_tray(window: WebviewWindow) -> Result<(), String> {
    let r = window.hide();
    // 双保险：单实例唤醒用 Win32 ShowWindow 直接显示了已有窗口，可能让 tao 的可见性标记与实际状态失步，
    // 此时 window.hide() 不产生 diff（空操作）；这里再按 HWND 直接隐藏，保证托盘隐藏始终生效。
    taskbar::force_hide_window(&window);
    if r.is_ok() {
        log::app_log("tray: 已最小化到托盘（窗口隐藏，后台任务继续）");
    }
    r.map_err(|e| e.to_string())
}

/// 关闭确认里选择「退出并关闭」：放行 CloseRequested 并关闭窗口。
#[tauri::command(rename = "forceClose")]
fn force_close(window: WebviewWindow) -> Result<(), String> {
    ALLOW_CLOSE.store(true, Ordering::SeqCst);
    window.close().map_err(|e| e.to_string())
}

/// 任务栏进度指示（UX-SYS-05）：走 Windows 原生 `ITaskbarList3`，把**任务栏按钮本身**变成进度条
/// （`SetProgressState` + `SetProgressValue`）；由前端按真实队列状态计算后调用，空闲清除恢复。
#[tauri::command(rename = "setTaskbarProgress")]
fn set_taskbar_progress(state: String, percent: u32, window: WebviewWindow) -> Result<(), String> {
    let st = taskbar::parse_state(&state);
    taskbar::set_window_progress(&window, st, percent.min(100))
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        let _ = w.emit("window-shown", ());
    }
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_i = MenuItem::with_id(app, "tray-show", "显示主窗口", true, None::<&str>)?;
    let quit_i = MenuItem::with_id(app, "tray-quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_i, &quit_i])?;
    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("LightX2V Studio")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray-show" => show_main_window(app),
            "tray-quit" => {
                // 托盘「退出」不绕过关闭确认：显示主窗口并弹同一确认框
                show_main_window(app);
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.emit("app-close-requested", ());
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// 单实例（UX-SYS-03）：已有实例在运行时聚焦其窗口并让当前进程直接退出。
#[cfg(windows)]
fn is_primary_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let name: Vec<u16> = "Local\\LightX2V-Studio-SingleInstance\0".encode_utf16().collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return true;
        }
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return true;
        }
        let title: Vec<u16> = format!("{} {}\0", constants::APP_NAME, constants::VERSION)
            .encode_utf16()
            .collect();
        for _ in 0..30 {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(120));
        }
        false
    }
}

#[cfg(not(windows))]
fn is_primary_instance() -> bool {
    true
}

pub fn run() {
    // 单实例：二次启动只唤醒已有窗口，不创建第二个托盘/窗口
    if !is_primary_instance() {
        return;
    }
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let cfg = config::load();
            let runtime = Runtime::new(handle.clone());
            let installer = Installer::new(handle.clone());
            let (boot_python, _) = engine::resolve_python(&cfg.env);
            runtime.set_resume_ctx(boot_python.to_string_lossy().to_string(), cfg.env.lightx2v_dir.clone());
            runtime.set_download_concurrency(cfg.ui.dl_concurrency);
            let resume_install = installer.take_resume_opts();
            let boot_cfg = cfg.clone();
            app.manage(AppState {
                config: std::sync::Mutex::new(cfg),
                runtime: runtime.clone(),
                installer: installer.clone(),
            });
            let created = skills::ensure_builtin();
            if created > 0 {
                log::app_log(&format!("skills: 已写入 {} 个内置示例技能", created));
            }
            if let Err(err) = setup_tray(app) {
                log::app_log(&format!("tray: 托盘图标创建失败: {err}"));
            }
            log::app_log(&format!(
                "app: LightX2V Studio {} 启动 | 数据目录: {}",
                constants::VERSION,
                constants::data_dir().display()
            ));
            let boot_installer = installer.clone();
            tauri::async_runtime::spawn(async move {
                if let Some(opts) = resume_install {
                    // 2.9.2 追加修正：先恢复状态并继续安装，安装期间不自动拉起下载（避免 pip 改 venv 时下载进程同时运行）；
                    // 等安装结束后再调度下载队列。
                    runtime.restore_and_schedule(false).await;
                    log::app_log("install: 检测到上次退出时中断的安装任务，自动继续（已下载文件断点续传）");
                    if let Err(err) = boot_installer.start(boot_cfg, opts).await {
                        log::app_log(&format!("install: 自动继续失败 {}", err));
                    }
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        if !boot_installer.is_running().await {
                            break;
                        }
                    }
                    runtime.schedule_downloads().await;
                } else {
                    runtime.restore_and_schedule(true).await;
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            // 关闭确认（UX-SYS-03）：标题栏 X / Alt+F4 / 任务栏关闭全部先弹应用自建确认框
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if !ALLOW_CLOSE.load(Ordering::SeqCst) {
                    api.prevent_close();
                    if let Some(w) = window.app_handle().get_webview_window("main") {
                        if !w.is_visible().unwrap_or(true) {
                            let _ = w.show();
                        }
                        let _ = w.unminimize();
                        let _ = w.set_focus();
                        let _ = w.emit("app-close-requested", ());
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            load_config,
            save_config,
            pick_folder,
            pick_file,
            pick_files,
            pick_save_file,
            scan_env,
            scan_configs,
            scan_models,
            scan_loras,
            list_works,
            remove_work,
            engine_status,
            engine_install,
            engine_install_state,
            engine_install_stop,
            skill_list,
            skill_create,
            skill_delete,
            skill_import_folder,
            skill_import_file,
            skill_import_zip,
            skill_install_url,
            skill_export,
            skill_draft_body,
            build_preview,
            run_generate,
            queue_enqueue,
            queue_list,
            queue_cancel,
            queue_retry,
            queue_delete,
            queue_clear_finished,
            stop_run,
            get_run_state,
            get_task_log,
            start_download,
            preview_download_source,
            resolve_hf_cli_module,
            download_jobs,
            pause_download,
            resume_download,
            remove_download,
            disk_free,
            singularity_status,
            repository_catalog,
            sync_repository_catalog,
            start_singularity_prep,
            read_image_data_url,
            read_app_log,
            clear_app_log,
            open_path,
            open_url,
            check_update,
            install_update,
            hw_snapshot,
            win_minimize,
            win_toggle_maximize,
            win_close,
            win_is_maximized,
            list_locales,
            load_locale,
            hide_to_tray,
            force_close,
            set_taskbar_progress,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LightX2V Studio")
        .run(|app_handle, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app_handle.try_state::<AppState>() {
                    state.runtime.kill_current_blocking();
                    state.installer.kill_current_blocking();
                }
                log::app_log("app: exit");
            }
        });
}

#[cfg(test)]
mod external_url_tests {
    use super::external_url_allowed;

    #[test]
    fn allows_http_https_and_mailto() {
        assert!(external_url_allowed("https://github.com/ModelTC/LightX2V"));
        assert!(external_url_allowed("http://127.0.0.1:8080/docs"));
        assert!(external_url_allowed("mailto:i@codev5.net"));
        assert!(external_url_allowed("  MAILTO:i@codev5.net  "));
    }

    #[test]
    fn rejects_other_schemes_and_unsafe_input() {
        assert!(!external_url_allowed(""));
        assert!(!external_url_allowed("file:///C:/Windows/System32/calc.exe"));
        assert!(!external_url_allowed("javascript:alert(1)"));
        assert!(!external_url_allowed("mailto:i@codev5.net?subject=hello world"));
        assert!(!external_url_allowed("https://example.com/\ncalc"));
    }
}