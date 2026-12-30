//! 任务栏进度指示（UX-SYS-05）——走 Windows 原生 `ITaskbarList3`（任务栏按钮本身就是进度条）
//!
//! 早期实现把窗口图标（HICON）重绘成「图标下方加一条自绘进度条」再 `WM_SETICON` 替换；
//! 这不符合系统规范：会变形图标、且只影响图标位图。规范做法是调用 Shell 的 `ITaskbarList3`：
//! - `SetProgressState(hwnd, TBPFLAG)`：`TBPF_NORMAL`(0x2，绿色，从左到右增长) / `TBPF_ERROR`(0x4，红色) /
//!   `TBPF_PAUSED`(0x8，黄色，仅暂停语义) / `TBPF_INDETERMINATE`(0x1，循环) / `TBPF_NOPROGRESS`(0，清除恢复)；
//! - `SetProgressValue(hwnd, completed, total)`：更新已完成比例。
//! 由 Explorer 任务栏把**任务栏按钮本身**画成进度指示器（图标保持原样，进度色绘制在按钮底面上），
//! 窗口最小化 / 隐藏到托盘时系统自动收起、恢复显示时保持状态（前端在 `window-shown` 时补发一次）。
//!
//! 语义映射（与前端 `taskbarProgressState()` 对齐）：
//! - `running`（有运行 / 排队）→ `TBPF_NORMAL` + `percent/100`（绿色正常进度）
//! - `success`（全部完成）    → `TBPF_NORMAL` + `100/100`（满格绿色）
//! - `error`（有失败 / 取消） → `TBPF_ERROR`  + `100/100`（红色，表示出错）
//! - `idle`（空闲）           → `TBPF_NOPROGRESS`（清除进度覆盖）
//!
//! 纯映射函数 `progress_call` 可单测；COM 细节封装在 `win` 模块里。

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProgressState {
    Idle,
    Running,
    Success,
    Error,
}

/// `TBPFLAG` 常量（shobjidl_core.h）。
pub const TBPF_NOPROGRESS: u32 = 0x0;
#[allow(dead_code)]
pub const TBPF_INDETERMINATE: u32 = 0x1;
pub const TBPF_NORMAL: u32 = 0x2;
pub const TBPF_ERROR: u32 = 0x4;
#[allow(dead_code)]
pub const TBPF_PAUSED: u32 = 0x8;

pub fn parse_state(s: &str) -> ProgressState {
    match s.trim().to_ascii_lowercase().as_str() {
        "running" => ProgressState::Running,
        "success" => ProgressState::Success,
        "error" => ProgressState::Error,
        _ => ProgressState::Idle,
    }
}

/// 一次原生任务栏进度更新要发给 `ITaskbarList3` 的参数。
#[derive(Debug, PartialEq, Eq)]
pub struct ProgressCall {
    /// `TBPFLAG`
    pub flag: u32,
    /// `SetProgressValue` 的 `ullCompleted`
    pub completed: u64,
    /// `SetProgressValue` 的 `ullTotal`
    pub total: u64,
    /// 是否需要调用 `SetProgressValue`（`idle` 只调 `SetProgressState(NOPROGRESS)`）
    pub set_value: bool,
}

/// 把前端语义状态映射为原生调用参数。`percent` 仅在 `running` 时生效，钳制到 0..=100。
pub fn progress_call(state: ProgressState, percent: u32) -> ProgressCall {
    match state {
        ProgressState::Running => ProgressCall {
            flag: TBPF_NORMAL,
            completed: percent.min(100) as u64,
            total: 100,
            set_value: true,
        },
        ProgressState::Success => ProgressCall {
            flag: TBPF_NORMAL,
            completed: 100,
            total: 100,
            set_value: true,
        },
        ProgressState::Error => ProgressCall {
            flag: TBPF_ERROR,
            completed: 100,
            total: 100,
            set_value: true,
        },
        ProgressState::Idle => ProgressCall {
            flag: TBPF_NOPROGRESS,
            completed: 0,
            total: 0,
            set_value: false,
        },
    }
}

// ---------------------------------------------------------------- Windows 平台实现
#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};

    /// CLSID_TaskbarList {56FDF344-FD6D-11D0-958A-006097C9A090}
    const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56FD_F344_FD6D_11D0_958A_0060_97C9_A090);
    /// IID_ITaskbarList3 {EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}
    const IID_ITASKBAR_LIST3: GUID = GUID::from_u128(0xEA1A_FB91_9E28_4B86_90E9_9E9F_8A5E_EFAF);

    // ITaskbarList3 vtable 索引（含 IUnknown 0..2；ITaskbarList 3..7；ITaskbarList2 8）：
    // 0 QueryInterface / 1 AddRef / 2 Release / 3 HrInit / 4 AddTab / 5 DeleteTab / 6 ActivateTab / 7 SetActiveAlt /
    // 8 MarkFullscreenWindow / 9 SetProgressValue / 10 SetProgressState / ...
    const VT_RELEASE: usize = 2;
    const VT_HR_INIT: usize = 3;
    const VT_SET_PROGRESS_VALUE: usize = 9;
    const VT_SET_PROGRESS_STATE: usize = 10;

    type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;
    type FnHrInit = unsafe extern "system" fn(*mut c_void) -> i32;
    type FnSetProgressValue = unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> i32;
    type FnSetProgressState = unsafe extern "system" fn(*mut c_void, HWND, i32) -> i32;

    struct ComScope {
        need_uninit: bool,
    }
    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.need_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// 确保当前线程有 COM 单元（主线程上 WebView2 通常已初始化为 STA → 返回 S_FALSE 也算成功并需要配对 CoUninitialize）。
    fn com_init() -> ComScope {
        unsafe {
            let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            if hr == S_OK || hr == S_FALSE {
                ComScope { need_uninit: true }
            } else if hr == RPC_E_CHANGED_MODE {
                // 线程已在其它单元（如 MTA）：CoCreateInstance 仍可能成功，失败则由调用方报错
                ComScope { need_uninit: false }
            } else {
                ComScope { need_uninit: false }
            }
        }
    }

    /// 安全取 vtable 指定槽位的函数指针（`COM` 对象首字段为 vtable 指针）。
    unsafe fn vtable_slot(ptr: *mut c_void, idx: usize) -> *const c_void {
        let vtbl = *(ptr as *const *const *const c_void);
        *vtbl.add(idx)
    }

    fn hr_msg(what: &str, hr: i32) -> String {
        format!("{} 失败（HRESULT 0x{:08X}）", what, hr as u32)
    }

    /// 调用原生 `ITaskbarList3` 设置任务栏按钮进度。
    pub fn apply(hwnd: HWND, state: ProgressState, percent: u32) -> Result<(), String> {
        if hwnd.is_null() {
            return Err("窗口句柄为空，无法设置任务栏进度".into());
        }
        let call = progress_call(state, percent);
        let _com = com_init();
        unsafe {
            let mut raw: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_ITASKBAR_LIST3,
                &mut raw,
            );
            if hr < 0 || raw.is_null() {
                return Err(hr_msg("CoCreateInstance(ITaskbarList3)", hr));
            }
            // 借 RAII 守卫保证无论中途哪步报错都 Release
            struct ComPtr(*mut c_void);
            impl Drop for ComPtr {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe {
                            let release: FnRelease = std::mem::transmute(vtable_slot(self.0, VT_RELEASE));
                            let _ = release(self.0);
                        }
                    }
                }
            }
            let obj = ComPtr(raw);

            let hr_init: FnHrInit = std::mem::transmute(vtable_slot(obj.0, VT_HR_INIT));
            let hr = hr_init(obj.0);
            if hr < 0 {
                return Err(hr_msg("ITaskbarList3::HrInit", hr));
            }

            let set_state: FnSetProgressState = std::mem::transmute(vtable_slot(obj.0, VT_SET_PROGRESS_STATE));
            let hr = set_state(obj.0, hwnd, call.flag as i32);
            if hr < 0 {
                return Err(hr_msg("ITaskbarList3::SetProgressState", hr));
            }

            if call.set_value {
                let set_value: FnSetProgressValue = std::mem::transmute(vtable_slot(obj.0, VT_SET_PROGRESS_VALUE));
                let hr = set_value(obj.0, hwnd, call.completed, call.total);
                if hr < 0 {
                    return Err(hr_msg("ITaskbarList3::SetProgressValue", hr));
                }
            }
        }
        Ok(())
    }
}

/// 设置窗口对应任务栏按钮的进度（`window` 为主窗口；隐藏到托盘时系统自动收起，恢复显示后前端会补发）。
#[cfg(windows)]
pub fn set_window_progress(window: &tauri::WebviewWindow, state: ProgressState, percent: u32) -> Result<(), String> {
    use windows_sys::Win32::Foundation::HWND;
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    win::apply(hwnd.0 as HWND, state, percent)
}

#[cfg(not(windows))]
pub fn set_window_progress(_window: &tauri::WebviewWindow, _state: ProgressState, _percent: u32) -> Result<(), String> {
    Ok(())
}

/// 托盘隐藏的双保险：直接按 HWND 隐藏窗口 —— 单实例唤醒用 Win32 ShowWindow 显示已有窗口后，
/// tao 的可见性标记可能与实际状态失步导致 `window.hide()` 空操作，这里保证托盘隐藏始终生效。
#[cfg(windows)]
pub fn force_hide_window(window: &tauri::WebviewWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    if let Ok(h) = window.hwnd() {
        unsafe {
            ShowWindow(h.0 as windows_sys::Win32::Foundation::HWND, SW_HIDE);
        }
    }
}

#[cfg(not(windows))]
pub fn force_hide_window(_window: &tauri::WebviewWindow) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_parser() {
        assert_eq!(parse_state("running"), ProgressState::Running);
        assert_eq!(parse_state("success"), ProgressState::Success);
        assert_eq!(parse_state("error"), ProgressState::Error);
        assert_eq!(parse_state("idle"), ProgressState::Idle);
        assert_eq!(parse_state("anything"), ProgressState::Idle);
        assert_eq!(parse_state("  Running "), ProgressState::Running);
        assert_eq!(parse_state("RUNNING"), ProgressState::Running);
    }

    #[test]
    fn running_maps_to_normal_progress_and_clamps_percent() {
        let c = progress_call(ProgressState::Running, 33);
        assert_eq!(c, ProgressCall { flag: TBPF_NORMAL, completed: 33, total: 100, set_value: true });
        let c0 = progress_call(ProgressState::Running, 0);
        assert_eq!((c0.flag, c0.completed, c0.total, c0.set_value), (TBPF_NORMAL, 0, 100, true));
        let over = progress_call(ProgressState::Running, 250);
        assert_eq!((over.completed, over.total), (100, 100), "percent 钳制到 100");
    }

    #[test]
    fn success_error_idle_flags() {
        let s = progress_call(ProgressState::Success, 0);
        assert_eq!(s, ProgressCall { flag: TBPF_NORMAL, completed: 100, total: 100, set_value: true });
        let e = progress_call(ProgressState::Error, 40);
        assert_eq!(e, ProgressCall { flag: TBPF_ERROR, completed: 100, total: 100, set_value: true });
        let i = progress_call(ProgressState::Idle, 80);
        assert_eq!(i, ProgressCall { flag: TBPF_NOPROGRESS, completed: 0, total: 0, set_value: false });
    }

    #[test]
    fn tbpflag_values_match_win32_header() {
        assert_eq!(TBPF_NOPROGRESS, 0x0);
        assert_eq!(TBPF_INDETERMINATE, 0x1);
        assert_eq!(TBPF_NORMAL, 0x2);
        assert_eq!(TBPF_ERROR, 0x4);
        assert_eq!(TBPF_PAUSED, 0x8);
    }
}