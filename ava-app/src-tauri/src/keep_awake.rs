//! 保持电脑唤醒：阻止系统自动睡眠但允许屏幕正常息屏（对齐接入面板语义）。
//!
//! 平台实现：
//! - Windows：`SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`。
//!   该状态与调用线程生命周期绑定，故在专用常驻线程上执行 set/clear；
//! - macOS：IOKit `IOPMAssertionCreateWithName`（extern FFI，无新依赖；断言类型
//!   常量 `kIOPMAssertionTypePreventUserIdleSystemSleep` 在 IOPMLib.h 中是
//!   `CFSTR("PreventUserIdleSystemSleep")` 宏而非框架导出符号，不能声明为
//!   extern static，须运行时构造等价 CFString；选 `PreventUserIdleSystemSleep`
//!   而非设计文档初稿的 `PreventSystemSleep`——后者仅覆盖合盖/接电场景，
//!   前者才是「阻止空闲睡眠、允许息屏」的标准断言）；
//! - Linux：暂为 no-op（避免引入 zbus 重依赖，属已知偏差；后续如需真实抑制
//!   可接 `org.freedesktop.ScreenSaver.Inhibit`）。
//!
//! 开关状态持久化到 `<AVA_HOME 或 ~/.ava-ai>/config.toml` 的 `[keep_awake]` 表，
//! 整体读改写以保留其他键；启动时经 [`restore`] 恢复。

use std::sync::atomic::{AtomicBool, Ordering};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// 当前是否处于「保持唤醒」状态。
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

/// 设置保持唤醒并持久化。运行时状态先行生效，持久化失败仅返回错误
/// （本会话内开关仍然有效）。
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    platform::apply(enabled)?;
    ENABLED.store(enabled, Ordering::Release);
    persist(enabled)?;
    Ok(())
}

/// 启动时恢复持久化的开关状态（失败仅打印告警，不阻断启动）。
pub fn restore() {
    if !load_persisted() {
        return;
    }
    if let Err(e) = platform::apply(true) {
        eprintln!("[keep-awake] restore failed: {e}");
        return;
    }
    ENABLED.store(true, Ordering::Release);
}

/// 持久化到 `<root>/config.toml`：整体解析为 `toml::Value` 后改写 `keep_awake`
/// 键再写回，保留其他键。
fn persist(enabled: bool) -> Result<(), String> {
    let path = config_path();
    let mut root: toml::Value = match std::fs::read_to_string(&path) {
        Ok(s) => s.parse().map_err(|e| format!("解析 config.toml 失败: {e}"))?,
        Err(_) => toml::Value::Table(toml::map::Map::new()),
    };
    let table = root
        .as_table_mut()
        .ok_or_else(|| "config.toml 根不是表".to_string())?;
    let mut section = toml::map::Map::new();
    section.insert("enabled".into(), toml::Value::Boolean(enabled));
    table.insert("keep_awake".into(), toml::Value::Table(section));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据目录失败: {e}"))?;
    }
    std::fs::write(&path, root.to_string()).map_err(|e| format!("写入 config.toml 失败: {e}"))
}

/// 读取持久化状态（文件缺失或解析失败时视为关闭）。
fn load_persisted() -> bool {
    std::fs::read_to_string(config_path())
        .ok()
        .and_then(|s| s.parse::<toml::Value>().ok())
        .and_then(|v| {
            v.get("keep_awake")
                .and_then(|s| s.get("enabled"))
                .and_then(toml::Value::as_bool)
        })
        .unwrap_or(false)
}

fn config_path() -> std::path::PathBuf {
    ava_harness::transcript::data_dir().join("config.toml")
}

#[cfg(windows)]
mod platform {
    use std::sync::mpsc;
    use std::sync::OnceLock;

    use windows_sys::Win32::System::Power::SetThreadExecutionState;

    const ES_CONTINUOUS: u32 = 0x8000_0000;
    const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

    /// 专用线程命令通道：电源状态与调用线程绑定，set/clear 须在同一线程执行。
    static CMD_TX: OnceLock<mpsc::Sender<bool>> = OnceLock::new();

    fn set_thread_state(enable: bool) {
        // 仅 ES_CONTINUOUS（无其他标志）即清除既有要求。
        let flags = if enable {
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED
        } else {
            ES_CONTINUOUS
        };
        // SAFETY: SetThreadExecutionState 仅设置线程级电源状态标志，无其他副作用。
        let prev = unsafe { SetThreadExecutionState(flags) };
        if prev == 0 {
            eprintln!("[keep-awake] SetThreadExecutionState failed");
        }
    }

    pub fn apply(enabled: bool) -> Result<(), String> {
        let tx = CMD_TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<bool>();
            let _ = std::thread::Builder::new().name("keep-awake".into()).spawn(move || {
                let mut current = false;
                for req in rx {
                    if req != current {
                        set_thread_state(req);
                        current = req;
                    }
                }
            });
            tx
        });
        tx.send(enabled).map_err(|e| format!("keep-awake 线程不可用: {e}"))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::os::raw::c_char;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// kIOPMAssertionLevelOn。
    const ASSERTION_LEVEL_ON: u32 = 255;
    /// kCFStringEncodingUTF8。
    const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    static ASSERTION_ID: AtomicU32 = AtomicU32::new(0);

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(
            assertion_type: *const c_void,
            level: u32,
            reason: *const c_void,
            assertion_id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(assertion_id: u32) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *mut c_void;
    }

    pub fn apply(enabled: bool) -> Result<(), String> {
        if !enabled {
            let id = ASSERTION_ID.swap(0, Ordering::AcqRel);
            if id != 0 {
                // SAFETY: id 由 IOPMAssertionCreateWithName 返回且未被重复释放
                // （swap 清零保证只释放一次）。
                unsafe {
                    IOPMAssertionRelease(id);
                }
            }
            return Ok(());
        }
        if ASSERTION_ID.load(Ordering::Acquire) != 0 {
            return Ok(());
        }
        // SAFETY: FFI 调用参数均为有效常量/出参指针；两个 CFString 在断言创建
        // 期间全程有效（IOPMAssertionCreateWithName 按惯例保留所需值）。
        let kr = unsafe {
            // 等价于 IOPMLib.h 的 CFSTR 宏常量（非导出符号，不能 extern 引用）。
            let assertion_type = CFStringCreateWithCString(
                std::ptr::null(),
                c"PreventUserIdleSystemSleep".as_ptr(),
                CF_STRING_ENCODING_UTF8,
            );
            let reason = CFStringCreateWithCString(
                std::ptr::null(),
                c"ava keep awake".as_ptr(),
                CF_STRING_ENCODING_UTF8,
            );
            let mut id: u32 = 0;
            let kr =
                IOPMAssertionCreateWithName(assertion_type, ASSERTION_LEVEL_ON, reason, &mut id);
            if kr == 0 {
                ASSERTION_ID.store(id, Ordering::Release);
            }
            kr
        };
        if kr == 0 {
            Ok(())
        } else {
            Err(format!("IOPMAssertionCreateWithName failed: {kr}"))
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    /// Linux 暂为 no-op（设计文档规划 D-Bus Inhibit，为避免 zbus 重依赖暂缓，
    /// 属已知偏差；开关仍可持久化，前端行为一致）。
    pub fn apply(_enabled: bool) -> Result<(), String> {
        eprintln!("[keep-awake] linux not implemented yet (no-op)");
        Ok(())
    }
}
