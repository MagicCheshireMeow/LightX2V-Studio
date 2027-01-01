use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::command::{self, EnvVar, GenerationRequest};
use crate::constants;
use crate::dl_source;
use crate::downloads::{self, DownloadJob};
use crate::log;
use crate::prep;
use crate::process::{self, hide_console};
use crate::queue::{self, QueueTask};
use crate::util::{self, now_ms, quote_win_arg, safe_id};

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub seq: u64,
    pub ts: i64,
    pub stream: String,
    pub line: String,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CurrentRun {
    pub task_id: String,
    /// generate | download | prep
    pub kind: String,
    pub name: String,
    pub pid: Option<u32>,
    pub started_at: i64,
    pub output_path: String,
    #[serde(skip)]
    stop_requested: bool,
}

#[derive(Clone, Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunStatePayload {
    /// started | success | failed | cancelled
    pub state: String,
    pub task_id: String,
    pub kind: String,
    pub name: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i32>,
    pub error: String,
    pub output_path: String,
    pub output_exists: bool,
    pub output_size: u64,
    pub cancelled: bool,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RunLogPayload {
    pub task_id: String,
    pub seq: u64,
    pub ts: i64,
    pub stream: String,
    pub line: String,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct QueuePayload {
    pub tasks: Vec<QueueTask>,
    pub current: Option<CurrentRun>,
    pub queued_count: usize,
    pub running_count: usize,
}

#[derive(Clone, Serialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct PrepProgressPayload {
    /// convert | cache | done
    pub stage: String,
    pub percent: u32,
    pub detail: String,
    pub task_id: String,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RunStateView {
    pub current: Option<CurrentRun>,
    pub log_tail: Vec<LogLine>,
    pub seq: u64,
}

struct Inner {
    tasks: Vec<QueueTask>,
    current: Option<CurrentRun>,
    log_tail: Vec<LogLine>,
    next_seq: u64,
    /// 2.6.0：模型下载任务（持久化到 download-tasks.json）
    downloads: Vec<DownloadJob>,
    /// 2.9.2：正在启动 / 运行中的下载任务（不落盘；值为进程与停止标记）
    dl_active: HashMap<String, ActiveDownload>,
}

/// 2.9.2：单个下载任务的运行时状态（每个任务独立进程、独立日志，可并行多个）。
struct ActiveDownload {
    pid: Option<u32>,
    stop_requested: bool,
    /// 2.9.2 追加修正：HF 输出 `Fetching 1 files` 时为 true（无 API 总字节时用重建条百分比）
    single_file: bool,
    /// 2.9.2 追加修正：已观察到的单文件字节进度（文件名 -> 已下载字节），用于汇总为整模型字节进度
    file_bytes: HashMap<String, u64>,
    /// 正在写入的目标目录键（用于调度器按目标目录互斥）
    target_key: String,
    /// 上次进度落盘时间（毫秒时间戳，节流到约 1 秒一次）
    last_persist_ms: i64,
}

/// 2.9.2：下载任务落盘串行器。所有持久化写入按序号经阻塞线程执行，
/// 旧序号快照不会覆盖更新序号（避免进度异步落盘晚于暂停/完成状态写回）。
struct DownloadPersist {
    path: PathBuf,
    seq: AtomicU64,
    written: std::sync::Mutex<u64>,
}

impl DownloadPersist {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            seq: AtomicU64::new(0),
            written: std::sync::Mutex::new(0),
        }
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn save(&self, seq: u64, jobs: &[DownloadJob]) {
        let mut written = self
            .written
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if seq <= *written {
            return;
        }
        match downloads::save(&self.path, jobs) {
            Ok(()) => *written = seq,
            Err(err) => log::app_log(&format!("downloads: 保存失败 {}", err)),
        }
    }
}

struct LaunchSpec {
    task_id: String,
    kind: String,
    name: String,
    program: String,
    args: Vec<String>,
    cwd: String,
    envs: Vec<EnvVar>,
    display: String,
    output_path: String,
}

pub struct Runtime {
    app: AppHandle,
    data_dir: PathBuf,
    queue_path: PathBuf,
    /// 2.9.2：下载任务持久化串行器（状态切换同步写、进度节流并异步写）
    dl_persist: Arc<DownloadPersist>,
    /// 启动时解析好的 Python / 引擎目录，供自动续传使用
    resume_ctx: std::sync::Mutex<(String, String)>,
    /// 供退出时同步结束子进程使用的当前 PID 副本。
    current_pid: std::sync::Mutex<Option<u32>>,
    /// 2.9.2：模型下载并发上限与全部下载进程 PID（退出时统一结束）
    dl_limit: AtomicUsize,
    download_pids: std::sync::Mutex<Vec<u32>>,
    inner: tokio::sync::Mutex<Inner>,
}

impl Runtime {
    pub fn new(app: AppHandle) -> Arc<Runtime> {
        let queue_path = constants::queue_path();
        let downloads_path = downloads::downloads_path();
        let data_dir = constants::data_dir().clone();
        let tasks = queue::restore_interrupted(&queue_path);
        let download_jobs = downloads::restore_interrupted(&downloads_path);
        let dl_persist = Arc::new(DownloadPersist::new(downloads_path));
        Arc::new(Runtime {
            app,
            data_dir,
            queue_path,
            dl_persist,
            resume_ctx: std::sync::Mutex::new((String::new(), String::new())),
            current_pid: std::sync::Mutex::new(None),
            dl_limit: AtomicUsize::new(downloads::DEFAULT_CONCURRENCY),
            download_pids: std::sync::Mutex::new(Vec::new()),
            inner: tokio::sync::Mutex::new(Inner {
                tasks,
                current: None,
                log_tail: Vec::new(),
                next_seq: 1,
                downloads: download_jobs,
                dl_active: HashMap::new(),
            }),
        })
    }

    pub fn set_resume_ctx(&self, python: String, lx_dir: String) {
        if let Ok(mut g) = self.resume_ctx.lock() {
            *g = (python, lx_dir);
        }
    }

    fn resume_ctx(&self) -> (String, String) {
        self.resume_ctx
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    fn persist_downloads(&self, jobs: &[DownloadJob]) {
        let seq = self.dl_persist.next_seq();
        self.dl_persist.save(seq, jobs);
    }

    fn emit_downloads(&self, jobs: &[DownloadJob]) {
        let _ = self.app.emit("download-jobs", serde_json::json!({ "jobs": jobs }));
    }

    pub async fn download_jobs(&self) -> Vec<DownloadJob> {
        let inner = self.inner.lock().await;
        inner.downloads.clone()
    }

    /// 2.9.2：同步模型下载并发上限（用于配置修改后立即生效，并自动拉起排队任务）。
    pub fn set_download_concurrency(&self, n: u32) {
        self.dl_limit
            .store(downloads::clamp_concurrency(n as usize), Ordering::SeqCst);
    }

    pub fn download_concurrency(&self) -> usize {
        self.dl_limit.load(Ordering::SeqCst).max(1)
    }

    /// 应用退出时调用：结束仍在运行的子进程树（推理 / 准备 + 全部模型下载）。
    pub fn kill_current_blocking(&self) {
        let pid = self
            .current_pid
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(pid) = pid {
            process::kill_tree(pid);
        }
        let pids: Vec<u32> = {
            let mut guard = self
                .download_pids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.drain(..).collect()
        };
        for pid in pids {
            process::kill_tree(pid);
        }
    }

    fn persist(&self, tasks: &[QueueTask]) {
        if let Err(err) = queue::save(&self.queue_path, tasks) {
            log::app_log(&format!("queue: 保存失败 {}", err));
        }
    }

    fn build_queue_payload(inner: &Inner) -> QueuePayload {
        let mut tasks = inner.tasks.clone();
        queue::refresh_output_meta(&mut tasks);
        QueuePayload {
            queued_count: tasks.iter().filter(|t| t.status == queue::STATUS_QUEUED).count(),
            running_count: tasks.iter().filter(|t| t.status == queue::STATUS_RUNNING).count(),
            tasks,
            current: inner.current.clone(),
        }
    }

    fn emit_queue(&self, inner: &Inner) {
        let payload = Self::build_queue_payload(inner);
        let _ = self.app.emit("queue-updated", payload);
    }

    pub async fn queue_payload(&self) -> QueuePayload {
        let inner = self.inner.lock().await;
        Self::build_queue_payload(&inner)
    }

    pub async fn run_state_view(&self) -> RunStateView {
        let inner = self.inner.lock().await;
        let tail_start = inner.log_tail.len().saturating_sub(400);
        RunStateView {
            current: inner.current.clone(),
            log_tail: inner.log_tail[tail_start..].to_vec(),
            seq: inner.next_seq,
        }
    }

    fn spawn_schedule_next(self: &Arc<Self>) {
        let rt = self.clone();
        let fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                Runtime::schedule_next(rt).await;
            });
        tauri::async_runtime::spawn(fut);
    }

    /// 2.9.2：启动恢复；`schedule_downloads` 为 false 时只恢复 / 上报队列与下载任务而不自动启动下载
    /// （用于启动时存在中断安装任务：先让安装补齐 / 更新 venv，完成后再调度下载，避免并发改环境）。
    pub async fn restore_and_schedule(self: &Arc<Self>, schedule_downloads: bool) {
        {
            let inner = self.inner.lock().await;
            self.emit_queue(&inner);
        }
        Runtime::schedule_next(self.clone()).await;
        if schedule_downloads {
            // 2.9.2：下载队列独立调度（上次中断的下载按并发上限自动续传）
            self.schedule_downloads().await;
        }
    }

    /// 空闲时取出队首 queued 任务并启动。由入队 / 结束 / 启动恢复调用。
    /// 2.6.0：若没有排队任务，则自动续传上次退出时中断（interrupted）的下载（paused 不会被自动恢复）。
    pub async fn schedule_next(self: Arc<Self>) {
        let next: Option<(String, GenerationRequest)> = {
            let mut inner = self.inner.lock().await;
            if inner.current.is_some() {
                return;
            }
            let idx_opt = inner.tasks.iter().position(|t| t.status == queue::STATUS_QUEUED);
            match idx_opt {
                Some(idx) => {
                    let started_at = now_ms();
                    inner.tasks[idx].status = queue::STATUS_RUNNING.to_string();
                    inner.tasks[idx].started_at = Some(started_at);
                    let id = inner.tasks[idx].id.clone();
                    let snap = inner.tasks[idx].snapshot.clone();
                    let name = inner.tasks[idx].name.clone();
                    let output_path = inner.tasks[idx].output_path.clone();
                    // 先占位 current，避免在构建参数 / 启动进程的窗口期内重复派发下一个任务
                    inner.current = Some(CurrentRun {
                        task_id: id.clone(),
                        kind: "generate".to_string(),
                        name,
                        pid: None,
                        started_at,
                        output_path,
                        stop_requested: false,
                    });
                    self.persist(&inner.tasks);
                    self.emit_queue(&inner);
                    Some((id, snap))
                }
                None => None,
            }
        };
        if let Some((task_id, req)) = next {
            self.start_generation(task_id, req).await;
        }
    }

    async fn start_generation(self: Arc<Self>, task_id: String, req: GenerationRequest) {
        let build = command::build(&req, &self.data_dir);
        if !build.ok {
            let msg = build.errors.join("；");
            self.finalize_without_run(&task_id, &msg, &build.output_path).await;
            return;
        }
        let log_file = constants::logs_dir().join(format!("run-{}.log", safe_id(&task_id)));
        log::append_run_line(
            &log_file,
            &format!(
                "[LightX2V Studio] {} | task_id={} | model_cls={} | task={}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
                task_id,
                req.model_cls,
                req.task
            ),
        );
        log::append_run_line(&log_file, &format!("[LightX2V Studio] 命令: {}", build.display));
        log::append_run_line(&log_file, &format!("[LightX2V Studio] 工作目录: {}", build.cwd));
        {
            let mut inner = self.inner.lock().await;
            if let Some(task) = inner.tasks.iter_mut().find(|t| t.id == task_id) {
                task.log_file = log_file.to_string_lossy().to_string();
                task.output_path = build.output_path.clone();
            }
            self.persist(&inner.tasks);
        }
        let name = if build.output_name.is_empty() {
            req.output_name.clone()
        } else {
            build.output_name.clone()
        };
        let spec = LaunchSpec {
            task_id: task_id.clone(),
            kind: "generate".to_string(),
            name,
            program: build.program.clone(),
            args: build.args.clone(),
            cwd: build.cwd.clone(),
            envs: build.env_vars.clone(),
            display: build.display.clone(),
            output_path: build.output_path.clone(),
        };
        if let Err(err) = self.clone().launch(spec).await {
            self.finalize_without_run(&task_id, &format!("启动推理进程失败：{}", err), &build.output_path)
                .await;
        }
    }

    async fn finalize_without_run(self: &Arc<Self>, task_id: &str, error: &str, output_path: &str) {
        {
            let mut inner = self.inner.lock().await;
            let mut emitted: Option<RunStatePayload> = None;
            if let Some(task) = inner.tasks.iter_mut().find(|t| t.id == task_id) {
                task.status = queue::STATUS_FAILED.to_string();
                task.ended_at = Some(now_ms());
                task.error = error.to_string();
                if task.output_path.is_empty() {
                    task.output_path = output_path.to_string();
                }
                emitted = Some(RunStatePayload {
                    state: "failed".to_string(),
                    task_id: task_id.to_string(),
                    kind: "generate".to_string(),
                    name: task.name.clone(),
                    started_at: task.started_at.unwrap_or_else(now_ms),
                    ended_at: Some(now_ms()),
                    exit_code: None,
                    error: error.to_string(),
                    output_path: task.output_path.clone(),
                    output_exists: false,
                    output_size: 0,
                    cancelled: false,
                });
            }
            if inner.current.as_ref().map(|c| c.task_id == task_id).unwrap_or(false) {
                inner.current = None;
            }
            *self
                .current_pid
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
            self.persist(&inner.tasks);
            self.emit_queue(&inner);
            if let Some(payload) = emitted {
                let _ = self.app.emit("run-state", payload);
            }
        }
        self.spawn_schedule_next();
    }

    async fn launch(self: Arc<Self>, spec: LaunchSpec) -> Result<(), String> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if !spec.cwd.is_empty() {
            cmd.current_dir(&spec.cwd);
        }
        for ev in &spec.envs {
            cmd.env(&ev.key, &ev.value);
        }
        hide_console(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("{}: {}", spec.program, e))?;
        let pid = child.id();
        let started_at = now_ms();
        let stdout = child.stdout.take().ok_or_else(|| "无法捕获 stdout".to_string())?;
        let stderr = child.stderr.take().ok_or_else(|| "无法捕获 stderr".to_string())?;

        let stop_requested = {
            let mut inner = self.inner.lock().await;
            let stop_requested = inner
                .current
                .as_ref()
                .map(|c| c.stop_requested)
                .unwrap_or(false);
            inner.current = Some(CurrentRun {
                task_id: spec.task_id.clone(),
                kind: spec.kind.clone(),
                name: spec.name.clone(),
                pid,
                started_at,
                output_path: spec.output_path.clone(),
                stop_requested,
            });
            inner.log_tail.clear();
            inner.next_seq = 1;
            self.emit_queue(&inner);
            stop_requested
        };
        *self
            .current_pid
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = pid;
        if stop_requested {
            // 启动窗口期内用户已点击停止
            if let Some(p) = pid {
                process::kill_tree(p);
            }
        }

        let started_payload = RunStatePayload {
            state: "started".to_string(),
            task_id: spec.task_id.clone(),
            kind: spec.kind.clone(),
            name: spec.name.clone(),
            started_at,
            ended_at: None,
            exit_code: None,
            error: String::new(),
            output_path: spec.output_path.clone(),
            output_exists: false,
            output_size: 0,
            cancelled: false,
        };
        let _ = self.app.emit("run-state", started_payload);
        log::app_log(&format!(
            "run:start kind={} id={} pid={:?} cmd={}",
            spec.kind, spec.task_id, pid, spec.display
        ));

        let rt = self.clone();
        let log_file = constants::logs_dir().join(format!("run-{}.log", safe_id(&spec.task_id)));
        let monitor: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                let task_id = spec.task_id.clone();
                let kind = spec.kind.clone();

                let rt_out = rt.clone();
                let tid_out = task_id.clone();
                let log_out = log_file.clone();
                let out_task = tauri::async_runtime::spawn(async move {
                    pump_reader(stdout, "stdout", tid_out, rt_out, log_out).await;
                });

                let rt_err = rt.clone();
                let tid_err = task_id.clone();
                let log_err = log_file.clone();
                let err_task = tauri::async_runtime::spawn(async move {
                    pump_reader(stderr, "stderr", tid_err, rt_err, log_err).await;
                });

                let wait_res = child.wait().await;
                let _ = out_task.await;
                let _ = err_task.await;
                rt.finish_run(&task_id, &kind, wait_res).await;
            });
        tauri::async_runtime::spawn(monitor);
        Ok(())
    }

    async fn on_log_line(&self, task_id: &str, stream: &str, line: String, log_file: &PathBuf) {
        // 2.6.0 模型下载进度：解析 tqdm 百分比，持久化到下载任务并通知前端。
        // 百分比没有前进的重复进度行直接丢弃，避免日志与界面被刷屏。
        if task_id.starts_with("dl-") {
            if let Some(pct) = downloads::parse_overall_percent(&line) {
                let (advanced, jobs_snap) = {
                    let mut inner = self.inner.lock().await;
                    if let Some(job) = inner.downloads.iter_mut().find(|j| j.task_id == task_id && j.status == downloads::STATUS_RUNNING) {
                        let new_pct = downloads::advance_progress(job.progress, pct);
                        let advanced = new_pct > job.progress;
                        if advanced {
                            job.progress = new_pct;
                            job.detail = line.chars().take(160).collect::<String>();
                            job.updated_at = now_ms();
                            self.persist_downloads(&inner.downloads);
                        }
                        (Some(advanced), if advanced { Some(inner.downloads.clone()) } else { None })
                    } else {
                        (None, None)
                    }
                };
                if let Some(snap) = jobs_snap {
                    self.emit_downloads(&snap);
                }
                if advanced == Some(false) {
                    return;
                }
            }
        }
        // 准备脚本的进度协议行：转换成前端进度事件，不写入运行日志，避免刷屏。
        if let Some((stage, percent, detail)) = parse_prep_progress(&line) {
            let _ = self.app.emit(
                "prep-progress",
                PrepProgressPayload {
                    stage,
                    percent,
                    detail,
                    task_id: task_id.to_string(),
                },
            );
            return;
        }
        if line.starts_with("PREP_STAGE ") || line.starts_with("PREP_DONE ") {
            return;
        }
        log::append_run_line(log_file, &line);
        let ts = now_ms();
        let payload = {
            let mut inner = self.inner.lock().await;
            let seq = inner.next_seq;
            inner.next_seq += 1;
            inner.log_tail.push(LogLine {
                seq,
                ts,
                stream: stream.to_string(),
                line: line.clone(),
            });
            if inner.log_tail.len() > 5000 {
                let drain = inner.log_tail.len() - 5000;
                inner.log_tail.drain(0..drain);
            }
            RunLogPayload {
                task_id: task_id.to_string(),
                seq,
                ts,
                stream: stream.to_string(),
                line,
            }
        };
        let _ = self.app.emit("run-log", payload);
    }

    async fn finish_run(
        self: &Arc<Self>,
        task_id: &str,
        kind: &str,
        wait_res: Result<std::process::ExitStatus, std::io::Error>,
    ) {
        let ended_at = now_ms();
        let (cancelled, name, started_at, output_path_hint) = {
            let inner = self.inner.lock().await;
            match &inner.current {
                Some(cur) => (
                    cur.stop_requested,
                    cur.name.clone(),
                    cur.started_at,
                    cur.output_path.clone(),
                ),
                None => (false, String::new(), ended_at, String::new()),
            }
        };
        let (exit_code, mut error) = match &wait_res {
            Ok(status) => (status.code(), String::new()),
            Err(err) => (None, format!("等待进程结束失败：{}", err)),
        };
        let mut status = if cancelled {
            "cancelled".to_string()
        } else if exit_code == Some(0) && error.is_empty() {
            "success".to_string()
        } else {
            "failed".to_string()
        };
        if status == "cancelled" {
            error = "已手动停止".to_string();
        } else if status == "failed" && error.is_empty() {
            let what = if kind == "prep" {
                "准备流程"
            } else if kind == "download" {
                "下载进程"
            } else {
                "推理进程"
            };
            error = format!(
                "{}退出码 {}（详见运行日志）",
                what,
                exit_code.map(|c| c.to_string()).unwrap_or_else(|| "未知".to_string())
            );
            // 2.9.2：下载任务因缺 Python 包（如 huggingface_hub / modelscope）失败时，
            // 给出可操作的中文提示，而不是只显示「下载进程退出码 1」。
            if kind == "download" {
                let missing = {
                    let inner = self.inner.lock().await;
                    missing_module_from_lines(
                        inner
                            .log_tail
                            .iter()
                            .filter(|l| l.ts >= started_at)
                            .map(|l| l.line.as_str()),
                    )
                };
                if let Some(module) = missing {
                    error = format!(
                        "缺少模型下载依赖 {}：请在「环境与设置」点击安装 / 补齐引擎依赖后重试（详见运行日志）",
                        module
                    );
                }
            }
        }

        let mut output_path = String::new();
        let mut out_exists = false;
        let mut out_size = 0u64;
        // 2.0：生成成功时写作品侧车元数据（资产中心「载入参数」/ 舞台使用）。
        let mut meta_job: Option<(String, String, GenerationRequest)> = None;

        if kind == "generate" {
            {
                let mut inner = self.inner.lock().await;
                if let Some(task) = inner.tasks.iter_mut().find(|t| t.id == task_id) {
                    output_path = if task.output_path.is_empty() {
                        output_path_hint
                    } else {
                        task.output_path.clone()
                    };
                    if let Ok(meta) = fs::metadata(&output_path) {
                        if meta.is_file() {
                            out_exists = true;
                            out_size = meta.len();
                        }
                    }
                    if status == "success" && !out_exists {
                        status = "failed".to_string();
                        error = format!("进程正常退出（退出码 0），但未找到输出文件：{}", output_path);
                    }
                    task.status = status.clone();
                    task.ended_at = Some(ended_at);
                    task.exit_code = exit_code;
                    task.error = error.clone();
                    task.output_exists = out_exists;
                    task.output_size = out_size;
                    if status == "success" && out_exists {
                        meta_job = Some((output_path.clone(), task.name.clone(), task.snapshot.clone()));
                    }
                }
                inner.current = None;
                *self
                    .current_pid
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                self.persist(&inner.tasks);
                self.emit_queue(&inner);
            }
            if let Some((out, name, req)) = meta_job {
                if let Err(err) = crate::works::write_work_meta(&out, &name, &req) {
                    let _ = log::app_log(&format!("works: 写入作品元数据失败 {}: {}", out, err));
                }
            }
        } else {
            output_path = output_path_hint;
            if let Ok(meta) = fs::metadata(&output_path) {
                if meta.is_dir() {
                    out_exists = true;
                }
            }
            let mut dl_snapshot: Option<Vec<DownloadJob>> = None;
            {
                let mut inner = self.inner.lock().await;
                if kind == "download" {
                    if let Some(job) = inner.downloads.iter_mut().find(|j| j.task_id == task_id) {
                        downloads::apply_terminal(job, &status, &error, ended_at);
                        self.persist_downloads(&inner.downloads);
                        dl_snapshot = Some(inner.downloads.clone());
                    }
                }
                inner.current = None;
                *self
                    .current_pid
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                self.emit_queue(&inner);
            }
            if let Some(snap) = dl_snapshot {
                self.emit_downloads(&snap);
            }
        }

        let payload = RunStatePayload {
            state: status,
            task_id: task_id.to_string(),
            kind: kind.to_string(),
            name,
            started_at,
            ended_at: Some(ended_at),
            exit_code,
            error,
            output_path,
            output_exists: out_exists,
            output_size: out_size,
            cancelled,
        };
        let _ = self.app.emit("run-state", payload);
        log::app_log(&format!(
            "run:finish kind={} id={} exit={:?} cancelled={}",
            kind, task_id, exit_code, cancelled
        ));
        self.spawn_schedule_next();
    }

    pub async fn stop_current(&self) -> Result<(), String> {
        let pid = {
            let mut inner = self.inner.lock().await;
            let Some(cur) = inner.current.as_mut() else {
                return Err("当前没有正在运行的任务".to_string());
            };
            cur.stop_requested = true;
            cur.pid
        };
        if let Some(pid) = pid {
            process::kill_tree(pid);
        }
        log::app_log("run:stop requested");
        Ok(())
    }

    pub async fn enqueue(self: &Arc<Self>, req: GenerationRequest, front: bool) -> Result<QueueTask, String> {
        let build = command::build(&req, &self.data_dir);
        if !build.ok {
            return Err(build.errors.join("；"));
        }
        let task = QueueTask {
            id: uuid::Uuid::new_v4().to_string(),
            name: if build.output_name.is_empty() {
                req.output_name.clone()
            } else {
                build.output_name.clone()
            },
            status: queue::STATUS_QUEUED.to_string(),
            snapshot: req,
            created_at: now_ms(),
            started_at: None,
            ended_at: None,
            exit_code: None,
            error: String::new(),
            output_path: build.output_path.clone(),
            log_file: String::new(),
            output_exists: false,
            output_size: 0,
        };
        {
            let mut inner = self.inner.lock().await;
            if front {
                inner.tasks.insert(0, task.clone());
            } else {
                inner.tasks.push(task.clone());
            }
            self.persist(&inner.tasks);
            self.emit_queue(&inner);
        }
        Runtime::schedule_next(self.clone()).await;
        Ok(task)
    }

    pub async fn run_now(self: &Arc<Self>, req: GenerationRequest) -> Result<QueueTask, String> {
        {
            let inner = self.inner.lock().await;
            if let Some(cur) = &inner.current {
                return Err(format!("当前有任务正在运行（{}），请改用「加入队列」", cur.name));
            }
        }
        self.enqueue(req, true).await
    }

    pub async fn cancel_task(self: &Arc<Self>, task_id: &str) -> Result<(), String> {
        let mut kill_pid: Option<u32> = None;
        let mut changed = false;
        {
            let mut inner = self.inner.lock().await;
            let is_current = inner
                .current
                .as_ref()
                .map(|c| c.task_id == task_id)
                .unwrap_or(false);
            if is_current {
                if let Some(cur) = inner.current.as_mut() {
                    cur.stop_requested = true;
                    kill_pid = cur.pid;
                }
            } else if let Some(task) = inner.tasks.iter_mut().find(|t| t.id == task_id) {
                match task.status.as_str() {
                    queue::STATUS_QUEUED => {
                        task.status = queue::STATUS_CANCELLED.to_string();
                        task.ended_at = Some(now_ms());
                        task.error = "已取消".to_string();
                        changed = true;
                    }
                    queue::STATUS_RUNNING => {
                        return Err("任务正在启动，请稍后重试".to_string());
                    }
                    _ => return Err("该任务已结束，无需取消".to_string()),
                }
            } else {
                return Err("任务不存在".to_string());
            }
            if changed {
                self.persist(&inner.tasks);
                self.emit_queue(&inner);
            }
        }
        if let Some(pid) = kill_pid {
            process::kill_tree(pid);
            log::app_log(&format!("run:stop requested id={}", task_id));
        }
        Ok(())
    }

    pub async fn delete_task(self: &Arc<Self>, task_id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if inner
            .current
            .as_ref()
            .map(|c| c.task_id == task_id)
            .unwrap_or(false)
        {
            return Err("运行中的任务请先停止后再删除".to_string());
        }
        let Some(pos) = inner.tasks.iter().position(|t| t.id == task_id) else {
            return Err("任务不存在".to_string());
        };
        if inner.tasks[pos].status == queue::STATUS_RUNNING {
            return Err("运行中的任务请先停止后再删除".to_string());
        }
        inner.tasks.remove(pos);
        self.persist(&inner.tasks);
        self.emit_queue(&inner);
        Ok(())
    }

    pub async fn retry_task(self: &Arc<Self>, task_id: &str) -> Result<QueueTask, String> {
        let new_task = {
            let mut inner = self.inner.lock().await;
            let Some(src) = inner.tasks.iter().find(|t| t.id == task_id).cloned() else {
                return Err("任务不存在".to_string());
            };
            if !matches!(src.status.as_str(), "failed" | "cancelled") {
                return Err("仅失败或已取消的任务可以重试".to_string());
            }
            let task = QueueTask {
                id: uuid::Uuid::new_v4().to_string(),
                name: src.name.clone(),
                status: queue::STATUS_QUEUED.to_string(),
                snapshot: src.snapshot.clone(),
                created_at: now_ms(),
                started_at: None,
                ended_at: None,
                exit_code: None,
                error: String::new(),
                output_path: src.output_path.clone(),
                log_file: String::new(),
                output_exists: false,
                output_size: 0,
            };
            inner.tasks.push(task.clone());
            self.persist(&inner.tasks);
            self.emit_queue(&inner);
            task
        };
        Runtime::schedule_next(self.clone()).await;
        Ok(new_task)
    }

    pub async fn clear_finished(self: &Arc<Self>) -> usize {
        let removed;
        {
            let mut inner = self.inner.lock().await;
            let before = inner.tasks.len();
            inner
                .tasks
                .retain(|t| matches!(t.status.as_str(), "queued" | "running"));
            removed = before - inner.tasks.len();
            if removed > 0 {
                self.persist(&inner.tasks);
                self.emit_queue(&inner);
            }
        }
        removed
    }

    pub async fn task_log(&self, task_id: &str) -> String {
        {
            let inner = self.inner.lock().await;
            if let Some(cur) = &inner.current {
                if cur.task_id == task_id {
                    return inner
                        .log_tail
                        .iter()
                        .map(|l| l.line.clone())
                        .collect::<Vec<_>>()
                        .join("\n");
                }
            }
        }
        let path = constants::logs_dir().join(format!("run-{}.log", safe_id(task_id)));
        match fs::read_to_string(&path) {
            Ok(text) => {
                let lines: Vec<&str> = text.lines().collect();
                let start = lines.len().saturating_sub(4000);
                lines[start..].join("\n")
            }
            Err(_) => String::new(),
        }
    }

    async fn mark_download_failed_now(&self, id: &str, err: &str) {
        let snap = {
            let mut inner = self.inner.lock().await;
            inner.dl_active.remove(id);
            if let Some(job) = inner.downloads.iter_mut().find(|j| j.id == id) {
                if job.status != downloads::STATUS_PAUSED {
                    job.status = downloads::STATUS_FAILED.to_string();
                    job.error = err.to_string();
                    job.detail = err.to_string();
                    job.updated_at = now_ms();
                }
            }
            self.persist_downloads(&inner.downloads);
            inner.downloads.clone()
        };
        self.emit_downloads(&snap);
    }

    /// 暂停模型下载：排队中的任务直接取消排队；运行中的任务结束进程树并释放并发槽位。
    /// 已下载部分保留，可随时「继续下载」从断点续传。
    pub async fn pause_download(&self, id: &str) -> Result<(), String> {
        let (kill_pid, snap) = {
            let mut inner = self.inner.lock().await;
            let Some(job) = inner.downloads.iter_mut().find(|j| j.id == id) else {
                return Err("下载任务不存在".to_string());
            };
            match job.status.as_str() {
                downloads::STATUS_PAUSED => return Ok(()),
                downloads::STATUS_COMPLETED => return Err("该下载任务已完成，无需暂停".to_string()),
                downloads::STATUS_QUEUED
                | downloads::STATUS_RUNNING
                | downloads::STATUS_INTERRUPTED
                | downloads::STATUS_FAILED => {}
                _ => return Err("该下载任务当前无法暂停".to_string()),
            }
            let was_queued = job.status == downloads::STATUS_QUEUED;
            job.status = downloads::STATUS_PAUSED.to_string();
            job.error.clear();
            job.detail = if was_queued {
                "已取消排队，可随时继续下载".to_string()
            } else {
                "已暂停，已下载部分保留，可继续下载".to_string()
            };
            job.updated_at = now_ms();
            let mut kill_pid = None;
            if let Some(act) = inner.dl_active.get_mut(id) {
                act.stop_requested = true;
                kill_pid = act.pid;
            }
            self.persist_downloads(&inner.downloads);
            (kill_pid, inner.downloads.clone())
        };
        self.emit_downloads(&snap);
        if let Some(pid) = kill_pid {
            process::kill_tree(pid);
        }
        log::app_log(&format!("downloads: pause requested id={}", id));
        Ok(())
    }

    /// 继续 / 重试一个已暂停、中断或失败的下载任务（从断点续传）。
    /// 2.9.2：有空闲并发槽位时立即开始，否则进入队列，由调度器自动拉起。
    pub async fn resume_download(
        self: &Arc<Self>,
        id: &str,
        python_exe: &str,
        lx_dir: &str,
    ) -> Result<(), String> {
        let py = python_exe.trim();
        if py.is_empty() {
            return Err("未找到 Python 解释器：请先在「环境与设置」中配置 LightX2V 环境".to_string());
        }
        self.set_resume_ctx(py.to_string(), lx_dir.to_string());
        let snap = {
            let mut inner = self.inner.lock().await;
            let Some(job) = inner.downloads.iter_mut().find(|j| j.id == id) else {
                return Err("下载任务不存在".to_string());
            };
            match job.status.as_str() {
                downloads::STATUS_RUNNING => return Err("该模型正在下载中".to_string()),
                downloads::STATUS_QUEUED => return Err("该模型已在下载队列中".to_string()),
                downloads::STATUS_COMPLETED => {
                    return Err("该下载已完成；如需重新下载请点击「重新下载」".to_string())
                }
                downloads::STATUS_PAUSED | downloads::STATUS_INTERRUPTED | downloads::STATUS_FAILED => {}
                _ => return Err("该下载任务当前无法继续".to_string()),
            }
            job.status = downloads::STATUS_QUEUED.to_string();
            job.task_id = job.id.clone();
            job.error.clear();
            job.detail = if job.progress > 0 {
                "已加入下载队列，等待从断点续传…".to_string()
            } else {
                "已加入下载队列，等待开始…".to_string()
            };
            job.updated_at = now_ms();
            self.persist_downloads(&inner.downloads);
            inner.downloads.clone()
        };
        self.emit_downloads(&snap);
        log::app_log(&format!("downloads: enqueue resume id={}", id));
        self.schedule_downloads().await;
        Ok(())
    }

    /// 移除一条下载记录（运行中 / 排队中的任务需先暂停或取消排队）。
    pub async fn remove_download(&self, id: &str) -> Result<(), String> {
        let snap = {
            let mut inner = self.inner.lock().await;
            let Some(idx) = inner.downloads.iter().position(|j| j.id == id) else {
                return Err("下载任务不存在".to_string());
            };
            let st = inner.downloads[idx].status.clone();
            if st == downloads::STATUS_RUNNING || st == downloads::STATUS_QUEUED {
                return Err("该下载任务正在运行或排队中，请先暂停 / 取消排队后再移除".to_string());
            }
            inner.downloads.remove(idx);
            self.persist_downloads(&inner.downloads);
            inner.downloads.clone()
        };
        self.emit_downloads(&snap);
        log::app_log(&format!("downloads: removed id={}", id));
        Ok(())
    }

    /// 2.9.2：下载调度器。按并发上限从队列（queued，其次 interrupted）启动任务；
    /// 每个任务独立子进程、独立日志，暂停 / 结束只影响对应任务并立即补位下一个；
    /// 同一目标目录同一时间只允许一个任务写入（旧进程退出未完成时，重下任务等待其释放）。
    pub async fn schedule_downloads(self: &Arc<Self>) {
        let mut to_launch: Vec<String> = Vec::new();
        let mut snap_opt: Option<Vec<DownloadJob>> = None;
        {
            let mut inner = self.inner.lock().await;
            let limit = self.download_concurrency();
            loop {
                if inner.dl_active.len() >= limit {
                    break;
                }
                let exclude: Vec<String> = inner.dl_active.keys().cloned().collect();
                let mut busy_targets: Vec<String> = inner
                    .dl_active
                    .values()
                    .map(|a| a.target_key.clone())
                    .filter(|k| !k.is_empty())
                    .collect();
                let Some(idx) = downloads::next_startable_index_with_busy_targets(&inner.downloads, &exclude, &busy_targets) else {
                    break;
                };
                let id = inner.downloads[idx].id.clone();
                let target_key = downloads::target_dir_key(&inner.downloads[idx].target_dir);
                let was_interrupted = inner.downloads[idx].status == downloads::STATUS_INTERRUPTED;
                let now = now_ms();
                let job = &mut inner.downloads[idx];
                job.status = downloads::STATUS_RUNNING.to_string();
                job.task_id = job.id.clone();
                job.error.clear();
                job.detail = if was_interrupted {
                    "正在自动续传上次中断的下载…".to_string()
                } else if job.progress > 0 {
                    "正在从断点继续下载…".to_string()
                } else {
                    "正在启动下载…".to_string()
                };
                job.updated_at = now;
                if !target_key.is_empty() {
                    busy_targets.push(target_key.clone());
                }
                inner.dl_active.insert(
                    id.clone(),
                    ActiveDownload {
                        pid: None,
                        stop_requested: false,
                        single_file: false,
                        file_bytes: HashMap::new(),
                        target_key,
                        last_persist_ms: 0,
                    },
                );
                to_launch.push(id);
            }
            if !to_launch.is_empty() {
                self.persist_downloads(&inner.downloads);
                snap_opt = Some(inner.downloads.clone());
            }
        }
        if let Some(snap) = snap_opt {
            self.emit_downloads(&snap);
        }
        for id in to_launch {
            let rt = self.clone();
            let fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
                Box::pin(async move {
                    rt.run_scheduled_download(&id).await;
                });
            tauri::async_runtime::spawn(fut);
        }
    }

    fn spawn_schedule_downloads(self: &Arc<Self>) {
        let rt = self.clone();
        let fut: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                rt.schedule_downloads().await;
            });
        tauri::async_runtime::spawn(fut);
    }

    async fn run_scheduled_download(self: Arc<Self>, id: &str) {
        let (python, lx_dir) = self.resume_ctx();
        let py = python.trim().to_string();
        if py.is_empty() {
            self.mark_download_failed_now(id, "未找到 Python 解释器：请先在「环境与设置」中配置 LightX2V 环境")
                .await;
            self.spawn_schedule_downloads();
            return;
        }
        let job = {
            let inner = self.inner.lock().await;
            inner.downloads.iter().find(|j| j.id == id).cloned()
        };
        let Some(job) = job else {
            self.inner.lock().await.dl_active.remove(id);
            self.spawn_schedule_downloads();
            return;
        };
        if job.repo.trim().is_empty() {
            self.mark_download_failed_now(id, "仓库名不能为空").await;
            self.spawn_schedule_downloads();
            return;
        }
        if job.target_dir.trim().is_empty() {
            self.mark_download_failed_now(id, "目标目录不能为空：请先在「环境与设置」中填写模型根目录")
                .await;
            self.spawn_schedule_downloads();
            return;
        }
        let requested_norm = dl_source::normalize_source(&job.source);
        let mut resolved_now: Option<dl_source::ResolvedSource> = None;
        let source_norm = if requested_norm == dl_source::SOURCE_AUTO {
            let cached = job.resolved_source.trim().to_lowercase();
            if cached != dl_source::SOURCE_AUTO && dl_source::is_valid_source(&cached) {
                cached
            } else {
                // 2.9.2 追加修正：旧 venv 没装 modelscope 时自动探测不选 ModelScope，避免 ModuleNotFoundError。
                let ms_ready = if dl_source::modelscope_eligible(&job.ms_repo, &job.include) {
                    python_has_modelscope(&py).await
                } else {
                    false
                };
                let probe_ms_repo = if ms_ready { job.ms_repo.as_str() } else { "" };
                let resolved = dl_source::resolve_source(&job.repo, probe_ms_repo, &job.include).await;
                let src = resolved.source.clone();
                resolved_now = Some(resolved);
                src
            }
        } else {
            requested_norm.clone()
        };
        if let Some(resolved) = resolved_now {
            let snap = {
                let mut inner = self.inner.lock().await;
                if let Some(j) = inner.downloads.iter_mut().find(|j| j.id == id) {
                    j.resolved_source = resolved.source.clone();
                    j.updated_at = now_ms();
                }
                self.persist_downloads(&inner.downloads);
                inner.downloads.clone()
            };
            self.emit_downloads(&snap);
            log::app_log(&format!(
                "downloads: auto source id={} repo={} -> {}（{}）",
                id, job.repo, resolved.source, resolved.reason
            ));
        }
        let hf_cli = if source_norm == "modelscope" {
            ""
        } else {
            resolve_hf_cli_module(&py).await
        };
        // 解析 CLI 模块（子进程探测）期间用户可能已点暂停 / 取消排队
        let stopped_before_launch = {
            let inner = self.inner.lock().await;
            let stopped = inner.dl_active.get(id).map(|a| a.stop_requested).unwrap_or(false);
            let job_status = inner
                .downloads
                .iter()
                .find(|j| j.id == id)
                .map(|j| j.status.clone())
                .unwrap_or_default();
            stopped || job_status == downloads::STATUS_PAUSED || !inner.dl_active.contains_key(id)
        };
        if stopped_before_launch {
            let snap = {
                let mut inner = self.inner.lock().await;
                inner.dl_active.remove(id);
                if let Some(j) = inner.downloads.iter_mut().find(|j| j.id == id) {
                    if j.status == downloads::STATUS_RUNNING {
                        j.status = downloads::STATUS_PAUSED.to_string();
                        j.detail = "已暂停，已下载部分保留，可继续下载".to_string();
                        j.updated_at = now_ms();
                    }
                }
                self.persist_downloads(&inner.downloads);
                inner.downloads.clone()
            };
            self.emit_downloads(&snap);
            self.spawn_schedule_downloads();
            return;
        }
        let effective_repo = if source_norm == dl_source::SOURCE_MODELSCOPE && !job.ms_repo.trim().is_empty() {
            job.ms_repo.trim().to_string()
        } else {
            job.repo.clone()
        };
        // 2.9.2 追加修正：下载前获取完整模型总字节数（持久化），用于把单文件 / 重建字节进度换算为整模型百分比；
        // 获取失败（0）时由 on_download_line 自动回退到文件计数汇总进度。
        if job.total_bytes == 0 {
            let total = dl_source::fetch_total_bytes(&source_norm, &effective_repo, &job.include).await;
            if total > 0 {
                let snap = {
                    let mut inner = self.inner.lock().await;
                    if let Some(j) = inner.downloads.iter_mut().find(|j| j.id == id) {
                        j.total_bytes = total;
                        j.updated_at = now_ms();
                    }
                    self.persist_downloads(&inner.downloads);
                    inner.downloads.clone()
                };
                self.emit_downloads(&snap);
                log::app_log(&format!(
                    "downloads: total bytes id={} repo={} source={} total={}",
                    id, effective_repo, source_norm, total
                ));
            }
        }
        let (args, _display_name) = build_download_command(&effective_repo, &source_norm, &job.target_dir, &job.include, hf_cli);
        let _ = fs::create_dir_all(&job.target_dir);
        let log_file = constants::logs_dir().join(format!("run-{}.log", safe_id(id)));
        let mut envs: Vec<EnvVar> = Vec::new();
        envs.push(EnvVar { key: "PYTHONUNBUFFERED".into(), value: "1".into() });
        envs.push(EnvVar { key: "PYTHONIOENCODING".into(), value: "utf-8".into() });
        envs.push(EnvVar { key: "PYTHONUTF8".into(), value: "1".into() });
        if source_norm != "modelscope" {
            // 强制 tqdm 在非 TTY 管道下也输出进度；配合新版 HF CLI `--format human`。
            envs.push(EnvVar { key: "TQDM_POSITION".into(), value: "-1".into() });
        }
        let mut env_remove: Vec<&str> = Vec::new();
        match source_norm.as_str() {
            "hf-mirror" => {
                envs.push(EnvVar { key: "HF_ENDPOINT".into(), value: "https://hf-mirror.com".into() });
                envs.push(EnvVar { key: "HF_HUB_DISABLE_TELEMETRY".into(), value: "1".into() });
            }
            "huggingface" => {
                // 2.9.2 追加修正：显式官方源必须覆盖用户环境继承的 HF_ENDPOINT（避免实际走到镜像）。
                envs.push(EnvVar { key: "HF_ENDPOINT".into(), value: "https://huggingface.co".into() });
            }
            _ => {
                env_remove.push("HF_ENDPOINT");
            }
        }
        if !lx_dir.trim().is_empty() {
            envs.push(EnvVar { key: "PYTHONPATH".into(), value: lx_dir.trim().to_string() });
        }
        let display = format!(
            "{} {}",
            quote_win_arg(&py),
            args.iter().map(|a| quote_win_arg(a)).collect::<Vec<_>>().join(" ")
        );
        let phase = if job.progress > 0 { "模型下载（断点续传）" } else { "模型下载" };
        let include_note = if job.include.is_empty() {
            String::new()
        } else {
            format!("\n[LightX2V Studio] 仅下载: {}", job.include.join(", "))
        };
        let source_note = if requested_norm == dl_source::SOURCE_AUTO {
            format!("auto→{}", source_norm)
        } else {
            source_norm.clone()
        };
        let header = format!(
            "[LightX2V Studio] {} | {} | {} | {}（{}）\n[LightX2V Studio] 仓库: {} | 目标: {}{}\n[LightX2V Studio] 命令: {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            phase,
            job.title,
            job.repo,
            source_note,
            effective_repo,
            job.target_dir,
            include_note,
            display
        );
        if let Some(parent) = log_file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&log_file, format!("{}\n", header));

        let mut cmd = Command::new(&py);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if std::path::Path::new(lx_dir.trim()).is_dir() {
            cmd.current_dir(lx_dir.trim());
        }
        for ev in &envs {
            cmd.env(&ev.key, &ev.value);
        }
        for key in &env_remove {
            cmd.env_remove(key);
        }
        hide_console(&mut cmd);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.mark_download_failed_now(id, &format!("启动下载进程失败：{}: {}", py, e)).await;
                self.spawn_schedule_downloads();
                return;
            }
        };
        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let stop_now = {
            let mut inner = self.inner.lock().await;
            if let Some(act) = inner.dl_active.get_mut(id) {
                act.pid = pid;
                act.stop_requested
            } else {
                true
            }
        };
        if let Some(p) = pid {
            self.download_pids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(p);
        }
        if stop_now {
            if let Some(p) = pid {
                process::kill_tree(p);
            }
        }
        log::app_log(&format!(
            "run:start kind=download id={} pid={:?} cmd={}",
            id, pid, display
        ));
        let rt_out = self.clone();
        let tid_out = id.to_string();
        let log_out = log_file.clone();
        let out_task = tauri::async_runtime::spawn(async move {
            if let Some(out) = stdout {
                pump_download_reader(out, "stdout", tid_out, rt_out, log_out).await;
            }
        });
        let rt_err = self.clone();
        let tid_err = id.to_string();
        let log_err = log_file.clone();
        let err_task = tauri::async_runtime::spawn(async move {
            if let Some(err) = stderr {
                pump_download_reader(err, "stderr", tid_err, rt_err, log_err).await;
            }
        });
        let wait_res = child.wait().await;
        let _ = out_task.await;
        let _ = err_task.await;
        self.finish_download(id, wait_res, &log_file).await;
        self.spawn_schedule_downloads();
    }

    /// 2.9.2：单个下载任务的进度行处理（不写入推理日志缓冲，避免多条下载互相覆盖）。
    /// 2.9.2 追加修正：整体进度改为「字节优先、文件计数回退」——
    /// - 已知完整模型总字节时：HF 用 Reconstructing 累计字节 / 总字节；ModelScope 与旧版 HF 汇总单文件已下载字节 / 总字节；
    /// - 总字节未知时：单文件（Fetching 1 files / 仅 include 单个文件）用重建条或单文件条自身百分比，
    ///   多文件回退到完整模型文件计数汇总条（HF `Fetching N files` / ModelScope `Downloading: n/N`）；
    /// - 任何来源都经 `advance_progress` 单调不回退（不再用首帧覆盖旧进度），运行中最高 99%，退出码 0 才置 100%。
    /// 2.9.2 优化：整体进度落盘节流到约 1 秒一次，并通过阻塞线程 + 序号写锁异步写入，不在读取循环里同步写盘。
    async fn on_download_line(&self, id: &str, _stream: &str, line: String, log_file: &PathBuf) {
        let mut should_write_log = true;
        // HF 单文件「Reconstruction complete: 100%」只是单个文件校验完成，写入日志，不参与进度。
        let per_file_complete = line.contains("Reconstruction complete");
        let has_percent = downloads::parse_percent(&line).is_some();
        if has_percent && !per_file_complete {
            should_write_log = false;
            let new_detail: String = line.chars().take(160).collect();
            let now = now_ms();
            let mut snap_opt: Option<Vec<downloads::DownloadJob>> = None;
            let mut persist_opt: Option<(u64, Vec<downloads::DownloadJob>)> = None;
            let mut pct_changed = false;
            let mut detail_changed = false;
            {
                let mut inner = self.inner.lock().await;
                let Inner { downloads, dl_active, .. } = &mut *inner;
                if let Some(job) = downloads.iter_mut().find(|j| j.id == id) {
                    if job.status == downloads::STATUS_RUNNING {
                        let resolved_src = {
                            let r = job.resolved_source.trim();
                            if dl_source::is_valid_source(r) && r.to_lowercase() != dl_source::SOURCE_AUTO {
                                dl_source::normalize_source(r)
                            } else {
                                dl_source::normalize_source(&job.source)
                            }
                        };
                        let divisor = if resolved_src == dl_source::SOURCE_MODELSCOPE { 1024.0 } else { 1000.0 };
                        let total_bytes = job.total_bytes;
                        let overall_pct = downloads::parse_overall_percent(&line);
                        let fetching_total = downloads::parse_fetching_files_total(&line);
                        let reconstruct = downloads::parse_hf_reconstruct_bytes(&line);
                        let file_prog = downloads::parse_file_progress(&line, divisor);
                        if let Some(act) = dl_active.get_mut(id) {
                            if fetching_total == Some(1) {
                                act.single_file = true;
                            }
                            if let Some((name, done, _)) = &file_prog {
                                act.file_bytes.insert(name.clone(), *done);
                            }
                        }
                        let (single_file, tracked_sum, tracked_files) = dl_active
                            .get(id)
                            .map(|a| {
                                let sum = a.file_bytes.values().copied().fold(0u64, |acc, v| acc.saturating_add(v));
                                (a.single_file, Some(sum), a.file_bytes.len())
                            })
                            .unwrap_or((false, None, 0));
                        let observed = if let Some((done, _)) = reconstruct {
                            if total_bytes > 0 {
                                downloads::byte_progress_percent(done, total_bytes)
                            } else if single_file {
                                downloads::parse_percent(&line)
                            } else {
                                None
                            }
                        } else if let Some((_, done, _)) = &file_prog {
                            if total_bytes > 0 {
                                downloads::byte_progress_percent(tracked_sum.unwrap_or(*done), total_bytes)
                            } else if single_file || (job.include.len() == 1 && tracked_files == 1) {
                                downloads::parse_percent(&line)
                            } else {
                                None
                            }
                        } else if let Some(obs) = overall_pct {
                            if total_bytes == 0 { Some(obs) } else { None }
                        } else {
                            None
                        };
                        let new_pct = match observed {
                            Some(obs) => downloads::advance_progress(job.progress, obs),
                            None => job.progress,
                        };
                        // 整体百分比未变时也以 ≤2Hz 刷新 detail（例如当前文件字节数持续增长）。
                        let allow_detail = new_detail != job.detail
                            && (new_pct != job.progress || now.saturating_sub(job.updated_at) >= 500);
                        if new_pct != job.progress || allow_detail {
                            pct_changed = new_pct != job.progress;
                            detail_changed = new_detail != job.detail;
                            job.progress = new_pct;
                            job.detail = new_detail;
                            job.updated_at = now;
                            if pct_changed {
                                let should_persist = match dl_active.get_mut(id) {
                                    Some(act) => {
                                        if act.last_persist_ms == 0 || now.saturating_sub(act.last_persist_ms) >= 1000 {
                                            act.last_persist_ms = now;
                                            true
                                        } else {
                                            false
                                        }
                                    }
                                    None => false,
                                };
                                if should_persist {
                                    let seq = self.dl_persist.next_seq();
                                    persist_opt = Some((seq, downloads.clone()));
                                }
                            }
                            if pct_changed || detail_changed {
                                snap_opt = Some(downloads.clone());
                            }
                        }
                        if pct_changed || detail_changed {
                            should_write_log = true;
                        }
                    }
                }
            }
            if let Some(snap) = snap_opt {
                self.emit_downloads(&snap);
            }
            if let Some((seq, jobs)) = persist_opt {
                let persist = self.dl_persist.clone();
                let _ = tauri::async_runtime::spawn_blocking(move || persist.save(seq, &jobs)).await;
            }
        }
        if should_write_log {
            log::append_run_line(log_file, &line);
        }
    }

    async fn finish_download(
        self: &Arc<Self>,
        id: &str,
        wait_res: Result<std::process::ExitStatus, std::io::Error>,
        log_file: &PathBuf,
    ) {
        let ended_at = now_ms();
        let (exit_code, raw_error) = match &wait_res {
            Ok(status) => (status.code(), String::new()),
            Err(err) => (None, format!("等待下载进程结束失败：{}", err)),
        };
        // 2.9.2 追加修正：只读日志末尾 64KB 检测缺依赖，避免在异步运行时线程同步读整份大日志。
        let log_tail = crate::util::read_file_tail(log_file, 64 * 1024);
        let missing = missing_module_from_lines(log_tail.lines());
        let removed_pid: Option<u32>;
        let (run_state, final_error, snap) = {
            let mut inner = self.inner.lock().await;
            let active = inner.dl_active.remove(id);
            removed_pid = active.as_ref().and_then(|a| a.pid);
            let stop_requested = active.map(|a| a.stop_requested).unwrap_or(false);
            let paused_by_user = inner
                .downloads
                .iter()
                .find(|j| j.id == id)
                .map(|j| j.status == downloads::STATUS_PAUSED)
                .unwrap_or(false);
            let (run_state, err_msg) = if stop_requested || paused_by_user {
                ("cancelled".to_string(), String::new())
            } else if exit_code == Some(0) && raw_error.is_empty() {
                ("success".to_string(), String::new())
            } else {
                let mut msg = raw_error.clone();
                if msg.is_empty() {
                    msg = format!(
                        "下载进程退出码 {}（详见运行日志）",
                        exit_code
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "未知".to_string())
                    );
                }
                if let Some(module) = &missing {
                    msg = format!(
                        "缺少模型下载依赖 {}：请在「环境与设置」点击安装 / 补齐引擎依赖后重试（详见运行日志）",
                        module
                    );
                }
                ("failed".to_string(), msg)
            };
            if let Some(job) = inner.downloads.iter_mut().find(|j| j.id == id) {
                downloads::apply_terminal_if_current(job, &run_state, &err_msg, ended_at);
            }
            self.persist_downloads(&inner.downloads);
            (run_state, err_msg, inner.downloads.clone())
        };
        if let Some(pid) = removed_pid {
            self.download_pids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .retain(|p| *p != pid);
        }
        self.emit_downloads(&snap);
        log::app_log(&format!(
            "run:finish kind=download id={} exit={:?} state={} {}",
            id, exit_code, run_state, final_error
        ));
    }

    /// 启动模型下载（加入下载队列；有空闲槽位立即开始，否则排队）。
    /// 2.9.2：多个模型下载可并行（默认 3 个，可在模型库「同时下载」调整），与推理 / 准备互不阻塞；
    /// source=auto 时在入队前按模型仓库与各源连通性解析实际源并锁定（断点续传沿用同一源）；
    /// 同仓库 / 目录 / include 的未完成任务（暂停 / 中断 / 失败 / 已完成）会复用并断点续传；
    /// 旧配置遗留的具体源暂停/失败任务在 auto 请求下会复用并迁移为 auto + 锁定旧实际源，保留断点。
    pub async fn start_download(
        self: &Arc<Self>,
        python_exe: &str,
        lx_dir: &str,
        repo: &str,
        source: &str,
        ms_repo: &str,
        target_dir: &str,
        include: &[String],
        title: Option<&str>,
    ) -> Result<String, String> {
        let repo = repo.trim();
        if repo.is_empty() {
            return Err("仓库名不能为空".to_string());
        }
        let target_dir = target_dir.trim();
        if target_dir.is_empty() {
            return Err("目标目录不能为空：请先在「环境与设置」中填写模型根目录".to_string());
        }
        let py = python_exe.trim();
        if py.is_empty() {
            return Err("未找到 Python 解释器：请先在「环境与设置」中配置 LightX2V 环境".to_string());
        }
        self.set_resume_ctx(py.to_string(), lx_dir.to_string());
        let source_norm = dl_source::normalize_source(source);
        let ms_repo_clean = ms_repo.trim().to_string();
        let includes: Vec<String> = include
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let title_clean = title.unwrap_or("").trim().to_string();
        // 自动探测：已完成 / 重下才重新探测；暂停 / 中断 / 失败续传（包含 0% 失败任务）沿用已锁定源或
        // 旧版具体源，避免在 HuggingFace 与 ModelScope 的缓存格式之间切换导致断点失效；
        // 先检查是否已在下载 / 排队，避免无谓的探测与网络等待。
        let existing_snapshot = {
            let inner = self.inner.lock().await;
            downloads::find_download_job_index(&inner.downloads, repo, &ms_repo_clean, &source_norm, target_dir, &includes).map(
                |idx| {
                    let j = &inner.downloads[idx];
                    (j.status.clone(), j.progress, downloads::concrete_job_source(j))
                },
            )
        };
        if let Some((st, _, _)) = &existing_snapshot {
            if st == downloads::STATUS_RUNNING {
                return Err("该模型正在下载中（可在下载任务中查看进度或暂停）".to_string());
            }
            if st == downloads::STATUS_QUEUED {
                return Err("该模型已在下载队列中".to_string());
            }
        }
        let mut auto_resolved: Option<dl_source::ResolvedSource> = None;
        let chosen_source = if source_norm == dl_source::SOURCE_AUTO {
            let reuse = existing_snapshot.as_ref().and_then(|(st, progress, cached)| {
                let resumable = *st != downloads::STATUS_COMPLETED && *progress < 100;
                if resumable {
                    cached.clone()
                } else {
                    None
                }
            });
            match reuse {
                Some(cached) => cached,
                None => {
                    // 2.9.2 追加修正：ModelScope 参与自动探测前先确认当前 Python 已安装 modelscope，
                    // 旧 venv 缺依赖时跳过 ModelScope，避免选中后以 ModuleNotFoundError 失败。
                    let ms_eligible = dl_source::modelscope_eligible(&ms_repo_clean, &includes);
                    let ms_ready = if ms_eligible { python_has_modelscope(py).await } else { false };
                    if ms_eligible && !ms_ready {
                        log::app_log(&format!(
                            "downloads: auto probe skips ModelScope (modelscope not installed) python={}",
                            py
                        ));
                    }
                    let probe_ms_repo = if ms_ready { ms_repo_clean.as_str() } else { "" };
                    let resolved = dl_source::resolve_source(repo, probe_ms_repo, &includes).await;
                    let chosen = resolved.source.clone();
                    auto_resolved = Some(resolved);
                    chosen
                }
            }
        } else {
            source_norm.clone()
        };
        let job_id: String;
        let snap: Vec<DownloadJob>;
        {
            let mut inner = self.inner.lock().await;
            let existing = downloads::find_download_job_index(&inner.downloads, repo, &ms_repo_clean, &source_norm, target_dir, &includes);
            let now = now_ms();
            if let Some(idx) = existing {
                let st = inner.downloads[idx].status.clone();
                if st == downloads::STATUS_RUNNING {
                    return Err("该模型正在下载中（可在下载任务中查看进度或暂停）".to_string());
                }
                if st == downloads::STATUS_QUEUED {
                    return Err("该模型已在下载队列中".to_string());
                }
                let job = &mut inner.downloads[idx];
                job.task_id = job.id.clone();
                job.status = downloads::STATUS_QUEUED.to_string();
                job.error.clear();
                // 旧版 ModelScope 任务用 ms_repo 作为 repo 时迁移为当前请求的 HF repo，保留断点与锁定源。
                job.repo = repo.to_string();
                job.source = source_norm.clone();
                if source_norm == dl_source::SOURCE_AUTO {
                    job.resolved_source = chosen_source.clone();
                } else {
                    job.resolved_source.clear();
                }
                if !ms_repo_clean.is_empty() {
                    job.ms_repo = ms_repo_clean.clone();
                }
                if job.progress >= 100 {
                    job.progress = 0;
                    job.total_bytes = 0;
                    job.detail = "已加入下载队列，等待开始下载…".to_string();
                } else {
                    job.detail = "已加入下载队列，等待从断点续传…".to_string();
                }
                if !title_clean.is_empty() {
                    job.title = title_clean.clone();
                }
                job.updated_at = now;
                job_id = job.id.clone();
            } else {
                let id_full = uuid::Uuid::new_v4().to_string().replace('-', "");
                let id = format!("dl-{}", &id_full[..12]);
                let job = DownloadJob {
                    id: id.clone(),
                    kind: "model".to_string(),
                    title: if title_clean.is_empty() { repo.to_string() } else { title_clean.clone() },
                    repo: repo.to_string(),
                    source: source_norm.clone(),
                    ms_repo: ms_repo_clean.clone(),
                    resolved_source: if source_norm == dl_source::SOURCE_AUTO { chosen_source.clone() } else { String::new() },
                    target_dir: target_dir.to_string(),
                    include: includes.clone(),
                    status: downloads::STATUS_QUEUED.to_string(),
                    progress: 0,
                    total_bytes: 0,
                    detail: "已加入下载队列，等待开始下载…".to_string(),
                    error: String::new(),
                    task_id: id.clone(),
                    created_at: now,
                    updated_at: now,
                };
                inner.downloads.push(job);
                // 仅保留最近 100 条历史（优先丢弃最早完成的）
                while inner.downloads.len() > 100 {
                    if let Some(pos) = inner.downloads.iter().position(|j| j.status == downloads::STATUS_COMPLETED) {
                        inner.downloads.remove(pos);
                    } else {
                        break;
                    }
                }
                job_id = id;
            }
            self.persist_downloads(&inner.downloads);
            snap = inner.downloads.clone();
        }
        self.emit_downloads(&snap);
        if let Some(resolved) = &auto_resolved {
            log::app_log(&format!(
                "downloads: auto resolved id={} repo={} ms_repo={} -> {}（{}）",
                job_id, repo, ms_repo_clean, resolved.source, resolved.reason
            ));
        }
        log::app_log(&format!(
            "downloads: enqueue id={} repo={} source={} resolved={} target={} python={}",
            job_id, repo, source_norm, chosen_source, target_dir, py
        ));
        self.schedule_downloads().await;
        Ok(chosen_source)
    }

/// 启动 Singularity V3 一键准备（转换原生格式 + 生成 AdaLN 缓存，与推理/下载互斥）。
    pub async fn start_prep(
        self: &Arc<Self>,
        python_exe: &str,
        models_dir: &str,
        lx_dir: &str,
        force: bool,
        cuda_devices: &str,
        device_backend: &str,
    ) -> Result<(), String> {
        let py = python_exe.trim();
        if py.is_empty() {
            return Err("未找到 Python 解释器：请先在「引擎与运行环境」安装/配置 LightX2V 引擎环境".to_string());
        }
        let plan = prep::plan_prep(models_dir, lx_dir, force)?;
        {
            let inner = self.inner.lock().await;
            if let Some(cur) = &inner.current {
                return Err(format!("当前有任务正在运行（{}），请稍后再开始准备", cur.name));
            }
        }
        let _ = fs::create_dir_all(constants::logs_dir());
        let _ = fs::create_dir_all(&self.data_dir);
        let script = prep::ensure_script(&self.data_dir)?;
        let link_note = prep::ensure_canonical_source(&plan);

        let id_full = uuid::Uuid::new_v4().to_string().replace('-', "");
        let task_id = format!("prep-{}", &id_full[..12]);
        let mut args: Vec<String> = vec![
            script.to_string_lossy().to_string(),
            "--source".into(),
            plan.source_path.to_string_lossy().to_string(),
            "--output".into(),
            plan.converted_path.to_string_lossy().to_string(),
            "--original-name".into(),
            prep::SOURCE_NAME.to_string(),
            "--model-path".into(),
            plan.h3_root.to_string_lossy().to_string(),
            "--config-json".into(),
            plan.config_path.to_string_lossy().to_string(),
            "--lightx2v-dir".into(),
            plan.lightx2v_dir.to_string_lossy().to_string(),
        ];
        if plan.skip_convert {
            args.push("--skip-convert".into());
        }
        if plan.force_convert {
            args.push("--force-convert".into());
        }

        let mut envs: Vec<EnvVar> = Vec::new();
        envs.push(EnvVar { key: "PYTHONUNBUFFERED".into(), value: "1".into() });
        envs.push(EnvVar { key: "PYTHONIOENCODING".into(), value: "utf-8".into() });
        envs.push(EnvVar { key: "PYTHONUTF8".into(), value: "1".into() });
        envs.push(EnvVar { key: "TOKENIZERS_PARALLELISM".into(), value: "false".into() });
        let mut pp_parts: Vec<PathBuf> = vec![plan.lightx2v_dir.clone()];
        if let Some(existing) = std::env::var_os("PYTHONPATH") {
            for p in std::env::split_paths(&existing) {
                if !p.as_os_str().is_empty() {
                    pp_parts.push(p);
                }
            }
        }
        let pythonpath = std::env::join_paths(&pp_parts)
            .map(|os| os.to_string_lossy().to_string())
            .unwrap_or_else(|_| plan.lightx2v_dir.to_string_lossy().to_string());
        envs.push(EnvVar { key: "PYTHONPATH".into(), value: pythonpath });
        for (key, value) in crate::backend::device_env_vars(device_backend, cuda_devices) {
            envs.push(EnvVar { key: key.to_string(), value });
        }

        let display = format!(
            "{} {}",
            quote_win_arg(py),
            args.iter().map(|a| quote_win_arg(a)).collect::<Vec<_>>().join(" ")
        );
        let log_file = constants::logs_dir().join(format!("run-{}.log", safe_id(&task_id)));
        let mut header = format!(
            "[LightX2V Studio] {} | Singularity V3 准备（{}）\n[LightX2V Studio] 源权重: {}\n[LightX2V Studio] 转换输出: {}\n[LightX2V Studio] 模型根目录: {}\n[LightX2V Studio] 命令: {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            if plan.skip_convert { "仅生成 AdaLN 缓存" } else { "转换原生格式 + 生成 AdaLN 缓存" },
            plan.source_path.to_string_lossy(),
            plan.converted_path.to_string_lossy(),
            plan.h3_root.to_string_lossy(),
            display
        );
        if let Some(note) = link_note {
            header.push_str(&format!("\n[LightX2V Studio] {}", note));
        }
        log::append_run_line(&log_file, &header);

        let name = if plan.skip_convert {
            "生成 Singularity V3 AdaLN 缓存".to_string()
        } else {
            "转换并准备 Singularity V3".to_string()
        };
        let spec = LaunchSpec {
            task_id,
            kind: "prep".to_string(),
            name,
            program: py.to_string(),
            args,
            cwd: plan.lightx2v_dir.to_string_lossy().to_string(),
            envs,
            display,
            output_path: plan.h3_root.to_string_lossy().to_string(),
        };
        self.clone().launch(spec).await
    }
}

/// 解析内嵌准备脚本的进度协议行：`PREP_PROGRESS stage=<s> percent=<n> detail=<text...>`。
pub(crate) fn parse_prep_progress(line: &str) -> Option<(String, u32, String)> {
    let rest = line.strip_prefix("PREP_PROGRESS ")?;
    let mut parts = rest.splitn(3, ' ');
    let stage = parts.next()?.strip_prefix("stage=")?.trim().to_string();
    let percent = parts.next()?.strip_prefix("percent=")?.trim().parse::<u32>().ok()?;
    let detail = parts
        .next()
        .unwrap_or("")
        .strip_prefix("detail=")
        .unwrap_or("")
        .to_string();
    if stage.is_empty() {
        return None;
    }
    Some((stage, percent.min(100), detail))
}

async fn pump_reader<R: AsyncRead + Unpin>(
    mut reader: R,
    stream: &'static str,
    task_id: String,
    rt: Arc<Runtime>,
    log_file: PathBuf,
) {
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
                            let line = util::strip_ansi(&raw);
                            if !line.trim().is_empty() {
                                rt.on_log_line(&task_id, stream, line, &log_file).await;
                            }
                        }
                    } else {
                        buf.push(b);
                    }
                }
                // 防止单行超长（无换行输出）无限增长
                if buf.len() > 64 * 1024 {
                    let raw = String::from_utf8_lossy(&buf).to_string();
                    buf.clear();
                    let line = util::strip_ansi(&raw);
                    rt.on_log_line(&task_id, stream, line, &log_file).await;
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        let line = util::strip_ansi(&String::from_utf8_lossy(&buf));
        if !line.trim().is_empty() {
            rt.on_log_line(&task_id, stream, line, &log_file).await;
        }
    }
    let _ = stream;
}

/// 2.9.2：下载任务专用的读取循环（与通用 pump_reader 相同地按 CR/LF 分帧、剥离 ANSI，
/// 但路由到 on_download_line 以按任务独立更新进度）。
async fn pump_download_reader<R: AsyncRead + Unpin>(
    mut reader: R,
    stream: &'static str,
    task_id: String,
    rt: Arc<Runtime>,
    log_file: PathBuf,
) {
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
                            let line = util::strip_ansi(&raw);
                            if !line.trim().is_empty() {
                                rt.on_download_line(&task_id, stream, line, &log_file).await;
                            }
                        }
                    } else {
                        buf.push(b);
                    }
                }
                if buf.len() > 64 * 1024 {
                    let raw = String::from_utf8_lossy(&buf).to_string();
                    buf.clear();
                    let line = util::strip_ansi(&raw);
                    rt.on_download_line(&task_id, stream, line, &log_file).await;
                }
            }
            Err(_) => break,
        }
    }
    if !buf.is_empty() {
        let line = util::strip_ansi(&String::from_utf8_lossy(&buf));
        if !line.trim().is_empty() {
            rt.on_download_line(&task_id, stream, line, &log_file).await;
        }
    }
    let _ = stream;
}

/// 从运行日志中提取 Python `ModuleNotFoundError: No module named 'x'` 的模块名。
/// 下载任务失败时用于把裸退出码换成可操作的提示（2.9.2）。
fn missing_module_from_lines<'a>(lines: impl Iterator<Item = &'a str>) -> Option<String> {
    const MARK: &str = "No module named '";
    for line in lines {
        if let Some(pos) = line.find(MARK) {
            let rest = &line[pos + MARK.len()..];
            if let Some(end) = rest.find('\'') {
                let module = rest[..end].trim();
                if !module.is_empty() {
                    return Some(module.to_string());
                }
            }
        }
    }
    None
}

/// 2.9.2：按 venv 实际安装的 huggingface_hub 版本选择可用的下载 CLI 模块。
/// huggingface_hub >= 1.0 已移除 `huggingface_hub.commands.huggingface_cli`，改为 `python -m huggingface_hub.cli.hf`；
/// 旧版 0.x 只有旧模块。探测失败（如未安装）时返回新模块，由运行日志给出缺依赖提示。
pub(crate) const HF_CLI_NEW_MODULE: &str = "huggingface_hub.cli.hf";
pub(crate) const HF_CLI_OLD_MODULE: &str = "huggingface_hub.commands.huggingface_cli";

/// 探测脚本：逐个用 try/except 包住嵌套 `find_spec`。旧版 0.x 没有 `huggingface_hub.cli` 父包时，
/// `find_spec("huggingface_hub.cli.hf")` 会抛 ModuleNotFoundError，不能让整个探针异常退出。
pub(crate) fn hf_cli_probe_script() -> &'static str {
    "import importlib.util as u\ndef has(m):\n    try:\n        return u.find_spec(m) is not None\n    except Exception:\n        return False\nprint('NEW' if has('huggingface_hub.cli.hf') else ('OLD' if has('huggingface_hub.commands.huggingface_cli') else 'MISSING'))"
}

/// 解析探针输出：只有明确返回 OLD 才使用旧模块，其余（NEW / MISSING / 空输出）回落新模块。
pub(crate) fn hf_cli_module_from_probe_output(stdout: &str) -> &'static str {
    if stdout.trim() == "OLD" {
        HF_CLI_OLD_MODULE
    } else {
        HF_CLI_NEW_MODULE
    }
}

pub(crate) async fn resolve_hf_cli_module(py: &str) -> &'static str {
    let code = hf_cli_probe_script();
    let args = vec![
        "-I".to_string(),
        "-B".to_string(),
        "-X".to_string(),
        "utf8".to_string(),
        "-c".to_string(),
        code.to_string(),
    ];
    match process::run_capture(py, &args, None, &[], std::time::Duration::from_secs(20)).await {
        Ok(out) => hf_cli_module_from_probe_output(&out.stdout),
        Err(_) => HF_CLI_NEW_MODULE,
    }
}

/// 2.9.2 追加修正：检测当前 Python 是否安装 modelscope（自动探测下载源前调用）。
pub(crate) const MODELSCOPE_PROBE_SCRIPT: &str =
    "import importlib.util as u\nprint('YES' if u.find_spec('modelscope') is not None else 'NO')";

pub(crate) async fn python_has_modelscope(py: &str) -> bool {
    let args = vec![
        "-I".to_string(),
        "-B".to_string(),
        "-X".to_string(),
        "utf8".to_string(),
        "-c".to_string(),
        MODELSCOPE_PROBE_SCRIPT.to_string(),
    ];
    match process::run_capture(py, &args, None, &[], std::time::Duration::from_secs(12)).await {
        Ok(out) => out.code == 0 && out.stdout.trim() == "YES",
        Err(_) => false,
    }
}

/// 组装模型下载命令：HuggingFace / hf-mirror 支持 `--include <glob>` 只下载指定文件（如只取大仓库里的 BF16 权重）；
/// ModelScope 使用 `modelscope.cli.cli download --model … --local_dir …`（暂不支持 include）。
/// `hf_cli_module` 由 [`resolve_hf_cli_module`] 按 huggingface_hub 版本解析（新：`huggingface_hub.cli.hf`，旧：`huggingface_hub.commands.huggingface_cli`）。
pub(crate) fn build_download_command(
    repo: &str,
    source_norm: &str,
    target_dir: &str,
    include: &[String],
    hf_cli_module: &str,
) -> (Vec<String>, String) {
    let includes: Vec<String> = include
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if source_norm == "modelscope" {
        return (
            vec![
                "-m".into(),
                "modelscope.cli.cli".into(),
                "download".into(),
                "--model".into(),
                repo.to_string(),
                "--local_dir".into(),
                target_dir.to_string(),
            ],
            format!("下载 {}（ModelScope）", repo),
        );
    }
    let label = if source_norm == "hf-mirror" { "HuggingFace · hf-mirror 镜像" } else { "HuggingFace" };
    let module = if hf_cli_module.trim().is_empty() { "huggingface_hub.cli.hf" } else { hf_cli_module.trim() };
    let mut args: Vec<String> = vec![
        "-m".into(),
        module.into(),
        "download".into(),
    ];
    // 2.9.2：新版 `hf download` 在非 TTY 管道下默认切到 agent 输出模式并禁用进度条；
    // 显式 `--format human` + 环境变量 TQDM_POSITION=-1 让 tqdm 进度实时输出到 stderr。
    if module == HF_CLI_NEW_MODULE {
        args.push("--format".into());
        args.push("human".into());
    }
    args.push(repo.to_string());
    for pat in &includes {
        args.push("--include".into());
        args.push(pat.clone());
    }
    args.push("--local-dir".into());
    args.push(target_dir.to_string());
    (args, format!("下载 {}（{}）", repo, label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn download_command_plain_and_include() {
        let (args, name) = build_download_command("Wan-AI/Wan2.1-T2V-1.3B", "hf-mirror", "D:\\models\\wan", &[], "huggingface_hub.cli.hf");
        assert_eq!(args[0], "-m");
        assert_eq!(args[1], "huggingface_hub.cli.hf");
        assert!(name.contains("hf-mirror"));
        assert!(args.windows(2).any(|w| w == ["--format", "human"]), "new HF CLI forces human progress output");
        assert!(args.windows(2).any(|w| w == ["--format", "human"]) && args.iter().any(|a| a == "Wan-AI/Wan2.1-T2V-1.3B"));
        assert!(!args.iter().any(|a| a == "--include"));
        assert_eq!(args[args.len() - 2], "--local-dir");
        assert_eq!(args[args.len() - 1], "D:\\models\\wan");

        let inc = vec!["Minimax-h3_Singularity_ref2va_v3_bf16.safetensors".to_string(), "  ".to_string()];
        let (args2, _) = build_download_command(
            "DataifyResearch/Minimax-h3_Singularity_V3",
            "hf-mirror",
            "D:\\models\\MiniMax-H3-Singularity-V3\\editing",
            &inc,
            "huggingface_hub.cli.hf",
        );
        let inc_pos = args2.iter().position(|a| a == "--include").expect("--include present");
        assert_eq!(args2[inc_pos + 1], "Minimax-h3_Singularity_ref2va_v3_bf16.safetensors");
        assert_eq!(args2.iter().filter(|a| *a == "--include").count(), 1, "blank patterns are dropped");
        assert_eq!(args2[args2.len() - 1], "D:\\models\\MiniMax-H3-Singularity-V3\\editing");
    }

    #[test]
    fn download_command_modelscope_ignores_include() {
        let inc = vec!["x.safetensors".to_string()];
        let (args, name) = build_download_command("MiniMax/MiniMax-H3", "modelscope", "D:\\models\\h3", &inc, "");
        assert!(name.contains("ModelScope"));
        assert!(args.windows(2).any(|w| w == ["--model", "MiniMax/MiniMax-H3"]));
        assert!(args.iter().any(|a| a == "--local_dir"));
        assert!(!args.iter().any(|a| a == "--include"));
    }

    #[test]
    fn download_command_uses_requested_hf_cli_module_with_legacy_fallback() {
        // 2.9.2：新版 huggingface_hub 用 `huggingface_hub.cli.hf`，旧版 0.x 仍回退旧模块。
        let inc: Vec<String> = Vec::new();
        let (args_new, _) = build_download_command("org/repo", "huggingface", "D:\\models\\x", &inc, "huggingface_hub.cli.hf");
        assert_eq!(args_new[1], "huggingface_hub.cli.hf");
        let (args_old, _) = build_download_command("org/repo", "hf-mirror", "D:\\models\\x", &inc, "huggingface_hub.commands.huggingface_cli");
        assert_eq!(args_old[1], "huggingface_hub.commands.huggingface_cli");
        assert!(!args_old.iter().any(|a| a == "--format"), "legacy HF 0.x CLI has no --format flag");
        let (args_empty, _) = build_download_command("org/repo", "huggingface", "D:\\models\\x", &inc, "");
        assert_eq!(args_empty[1], "huggingface_hub.cli.hf");
        let (args_ms, _) = build_download_command("org/repo", "modelscope", "D:\\models\\x", &inc, "ignored");
        assert_eq!(args_ms[1], "modelscope.cli.cli");
    }

    #[test]
    fn hf_cli_probe_guards_missing_parent_package_and_parses_output() {
        let script = hf_cli_probe_script();
        assert!(script.contains("try:") && script.contains("except Exception:"), "nested find_spec must be guarded for legacy huggingface_hub 0.x");
        assert!(script.contains("huggingface_hub.commands.huggingface_cli"));
        assert_eq!(hf_cli_module_from_probe_output("OLD\r\n"), HF_CLI_OLD_MODULE);
        assert_eq!(hf_cli_module_from_probe_output("NEW\n"), HF_CLI_NEW_MODULE);
        assert_eq!(hf_cli_module_from_probe_output("MISSING\n"), HF_CLI_NEW_MODULE);
        assert_eq!(hf_cli_module_from_probe_output(""), HF_CLI_NEW_MODULE);
    }

    #[test]
    fn missing_module_parser_extracts_python_module() {
        let lines = [
            "Traceback (most recent call last):",
            "ModuleNotFoundError: No module named 'modelscope'",
        ];
        assert_eq!(missing_module_from_lines(lines.iter().copied()), Some("modelscope".to_string()));
        let lines2 = ["... No module named 'huggingface_hub' ..."];
        assert_eq!(missing_module_from_lines(lines2.iter().copied()), Some("huggingface_hub".to_string()));
        let none: [&str; 2] = ["ok", "done"];
        assert_eq!(missing_module_from_lines(none.iter().copied()), None);
        assert_eq!(missing_module_from_lines(["No module named ''"].iter().copied()), None);
    }

    #[test]
    fn prep_progress_protocol_parsing() {
        let parsed = parse_prep_progress("PREP_PROGRESS stage=convert percent=37 detail=23.50 GB / 66.30 GB")
            .expect("should parse");
        assert_eq!(parsed.0, "convert");
        assert_eq!(parsed.1, 37);
        assert_eq!(parsed.2, "23.50 GB / 66.30 GB");

        let parsed2 = parse_prep_progress("PREP_PROGRESS stage=cache percent=80 detail=block 42/50").unwrap();
        assert_eq!(parsed2.0, "cache");
        assert_eq!(parsed2.1, 80);
        assert_eq!(parsed2.2, "block 42/50");

        assert!(parse_prep_progress("PREP_STAGE convert").is_none());
        assert!(parse_prep_progress("ordinary log line stage=x percent=1 detail=y").is_none());
        assert!(parse_prep_progress("PREP_PROGRESS stage=convert percent=abc detail=x").is_none());
    }
}