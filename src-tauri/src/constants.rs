use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const APP_NAME: &str = "LightX2V Studio";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const TAGLINE: &str = "LightX2V · 极简 / 工作台双模式创作工具";
pub const CONFIG_FILE_NAME: &str = "LightX2V Studio.conf";
pub const QUEUE_FILE_NAME: &str = "generation-queue.json";
pub const APP_LOG_FILE_NAME: &str = "app.log";

/// 程序所在目录（单 exe 直接运行时的“程序根目录”）。
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

fn dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".lx2v-write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 数据目录：优先便携模式（exe 同目录），不可写时回退 `%APPDATA%\LightX2V Studio`。
pub fn data_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let exe = exe_dir();
        if dir_writable(&exe) {
            return exe;
        }
        let fallback = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(APP_NAME);
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    })
}

pub fn config_path() -> PathBuf {
    data_dir().join(CONFIG_FILE_NAME)
}

pub fn queue_path() -> PathBuf {
    data_dir().join(QUEUE_FILE_NAME)
}

pub fn logs_dir() -> PathBuf {
    data_dir().join("logs")
}

pub fn app_log_path() -> PathBuf {
    logs_dir().join(APP_LOG_FILE_NAME)
}

pub fn outputs_dir() -> PathBuf {
    data_dir().join("outputs")
}

/// 默认的「独立运行环境」根目录：<数据目录>\runtime
pub fn runtime_dir_default() -> PathBuf {
    data_dir().join("runtime")
}

/// 默认的 LightX2V 引擎源码目录：<数据目录>\runtime\LightX2V
pub fn engine_dir_default() -> PathBuf {
    runtime_dir_default().join("LightX2V")
}

/// 默认模型根目录（未在设置里填写时使用）：<数据目录>\models
pub fn models_dir_default() -> PathBuf {
    data_dir().join("models")
}

/// 技能（Skill）目录：<数据目录>\skills
pub fn skills_dir() -> PathBuf {
    data_dir().join("skills")
}

/// 环境安装日志：logs\install.log
pub fn install_log_path() -> PathBuf {
    logs_dir().join("install.log")
}