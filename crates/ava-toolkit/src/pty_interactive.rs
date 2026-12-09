//! 交互式 PTY 会话（终端面板用）：原始字节流、master 可写、可 resize。
//!
//! 与后台命令任务（`background`，模型可见路径，ANSI 剥离 + 输出环）的差异：
//! 终端面板需要**原生 ANSI 序列**直达前端终端模拟器（xterm.js），因此不做
//! ANSI 剥离；输入是键盘流（xterm `onData` 的原始字节，含 `\r`、`\x03` 等
//! 控制字符），因此保留 master writer 并支持 resize。
//!
//! 并发模型：`std::sync::Mutex` 短临界区、每会话一个 reader 线程（阻塞读
//! master，EOF 后 `child.wait()` 记录退出码）、killer 与 reader 互不干扰。

use std::io::Read;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize};

/// 会话输出缓冲上限（字节）。前端 xterm 自带 scrollback，超限从头裁剪。
const MAX_BUFFER_BYTES: usize = 1024 * 1024;

/// 交互会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InteractiveStatus {
    Running,
    Exited { code: Option<u32> },
}

/// 单个交互式 PTY 会话。
pub struct InteractivePtySession {
    buf: Mutex<Vec<u8>>,
    writer: Mutex<Option<Box<dyn std::io::Write + Send>>>,
    killer: Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    pid: Mutex<Option<u32>>,
    status: Mutex<InteractiveStatus>,
}

/// 锁辅助：poison 时取内层守卫（终端 I/O 不因单点 panic 而瘫痪）。
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl InteractivePtySession {
    /// 向会话写入原始字节（键盘流，不追加换行——回车由前端发送 `\r`）。
    pub fn write(&self, data: &[u8]) -> Result<(), String> {
        let mut guard = lock(&self.writer);
        let Some(w) = guard.as_mut() else {
            return Err("终端会话已退出".into());
        };
        w.write_all(data).map_err(|e| format!("write failed: {e}"))?;
        w.flush().map_err(|e| format!("flush failed: {e}"))
    }

    /// 调整终端尺寸（前端容器变化时同步给伪终端）。
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let guard = lock(&self.master);
        let Some(m) = guard.as_ref() else {
            return Err("终端会话已退出".into());
        };
        m.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("resize failed: {e}"))
    }

    /// 取走全部已缓冲输出（原始字节，含 ANSI 序列）。
    ///
    /// 尾部不完整的 UTF-8 序列保留在缓冲中，等后续字节补齐后再交付，
    /// 避免轮询拆散多字节字符。
    pub fn take_output(&self) -> Vec<u8> {
        let mut buf = lock(&self.buf);
        let keep = trailing_incomplete_utf8(&buf);
        let len = buf.len();
        buf.drain(..len - keep).collect()
    }

    /// 当前状态。
    pub fn status(&self) -> InteractiveStatus {
        *lock(&self.status)
    }

    /// 终止会话（幂等）：Windows 杀整棵进程树 + killer 兜底 + 释放 master
    /// （Unix 触发 SIGHUP）。返回是否实际执行了 kill。
    pub fn kill(&self) -> bool {
        let mut killer = lock(&self.killer);
        let Some(mut killer) = killer.take() else {
            return false;
        };
        if let Some(pid) = lock(&self.pid).as_ref() {
            crate::background::kill_process_tree(*pid);
        }
        let _ = killer.kill();
        *lock(&self.master) = None;
        *lock(&self.writer) = None;
        true
    }

    fn push_bytes(&self, bytes: &[u8]) {
        let mut buf = lock(&self.buf);
        buf.extend_from_slice(bytes);
        if buf.len() > MAX_BUFFER_BYTES {
            let overflow = buf.len() - MAX_BUFFER_BYTES;
            let cut = char_boundary_at_or_after(&buf, overflow);
            buf.drain(..cut);
        }
    }
}

/// 探测当前环境是否可创建 PTY（openpty 试开即弃，headless/受限环境返回 false）。
pub fn is_available() -> bool {
    portable_pty::native_pty_system()
        .openpty(PtySize { rows: 2, cols: 80, pixel_width: 0, pixel_height: 0 })
        .is_ok()
}

/// 在工作目录下拉起一个交互式 PTY 会话，返回会话句柄。
pub fn spawn_interactive(
    program: &str,
    args: &[String],
    cwd: &Path,
    cols: u16,
    rows: u16,
) -> Result<Arc<InteractivePtySession>, String> {
    let pty_system = portable_pty::native_pty_system();
    let pair = pty_system
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| format!("openpty failed: {e}"))?;
    let mut cmd = CommandBuilder::new(program);
    cmd.args(args.iter());
    cmd.cwd(cwd);
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| format!("spawn failed: {e}"))?;
    // spawn 后立即释放 slave（官方示例惯例，避免 Unix 下会话被 slave 句柄钉住）。
    drop(pair.slave);
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| format!("clone reader failed: {e}"))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| format!("take writer failed: {e}"))?;
    let killer = child.clone_killer();
    let pid = child.process_id();

    let session = Arc::new(InteractivePtySession {
        buf: Mutex::new(Vec::new()),
        writer: Mutex::new(Some(writer)),
        killer: Mutex::new(Some(killer)),
        master: Mutex::new(Some(pair.master)),
        pid: Mutex::new(pid),
        status: Mutex::new(InteractiveStatus::Running),
    });

    let reader_session = Arc::clone(&session);
    std::thread::Builder::new()
        .name("ava-iterm-reader".into())
        .spawn(move || reader_loop(reader, child, reader_session))
        .map_err(|e| format!("spawn reader thread failed: {e}"))?;
    Ok(session)
}

/// reader 线程主体：阻塞读 master → 原样追加进缓冲；EOF 后 wait 记录退出码。
fn reader_loop(
    mut reader: Box<dyn Read + Send>,
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    session: Arc<InteractivePtySession>,
) {
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => session.push_bytes(&chunk[..n]),
        }
    }
    let code = child.wait().ok().map(|s| s.exit_code());
    *lock(&session.status) = InteractiveStatus::Exited { code };
    tracing::info!(code = ?code, "interactive pty exited");
}

/// 返回缓冲尾部不完整 UTF-8 序列的字节数（0 表示尾部完整或无多字节序列）。
fn trailing_incomplete_utf8(bytes: &[u8]) -> usize {
    let start = bytes.len().saturating_sub(3);
    for i in (start..bytes.len()).rev() {
        let b = bytes[i];
        if b & 0x80 == 0 {
            return 0; // ASCII，完整
        }
        if b & 0xC0 == 0xC0 {
            // lead byte：按期望长度判断是否被截断
            let need = if b >= 0xF0 { 4 } else if b >= 0xE0 { 3 } else { 2 };
            let have = bytes.len() - i;
            return if have < need { have } else { 0 };
        }
    }
    0 // 全是 continuation byte（非法序列）或为空，原样交付
}

/// 返回 `from` 起第一个 UTF-8 字符边界（跳过 continuation byte）。
fn char_boundary_at_or_after(bytes: &[u8], from: usize) -> usize {
    let mut cut = from.min(bytes.len());
    while cut < bytes.len() && bytes[cut] & 0xC0 == 0x80 {
        cut += 1;
    }
    cut
}

#[cfg(test)]
#[path = "pty_interactive_tests.rs"]
mod tests;
