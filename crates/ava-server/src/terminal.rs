//! 终端（Terminal）服务：为 ava-app 提供持久化交互式 shell 会话（PTY）。
//!
//! 通过 ava-toolkit 的交互式 PTY 会话拉起真实控制台（Windows ConPTY / Unix PTY），
//! 保留原生 ANSI 输出与键盘流输入；前端 xterm.js 负责终端模拟——`cls`/`color`/
//! 交互式程序/Ctrl+C 等行为与原生命令行窗口一致。headless（无可用 PTY）环境
//! 创建会话直接报错。本服务不依赖 tauri，供 `/v1/terminal/*` 端点使用。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use ava_toolkit::pty_interactive::{
    is_available, spawn_interactive, InteractivePtySession, InteractiveStatus,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

/// 终端初始尺寸（后续由前端 resize 同步）。
const INITIAL_COLS: u16 = 80;
const INITIAL_ROWS: u16 = 24;

/// 单个终端会话。
struct TerminalSession {
    session: Arc<InteractivePtySession>,
    cwd: PathBuf,
}

/// 终端会话元信息（对外暴露）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: String,
    pub cwd: String,
    pub running: bool,
}

/// 终端读取结果（对外暴露）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TerminalRead {
    pub output: String,
    pub running: bool,
    pub exit_code: Option<u32>,
}

/// 终端服务：管理多个持久交互 shell 会话。
pub struct TerminalService {
    sessions: Mutex<HashMap<String, Arc<Mutex<TerminalSession>>>>,
}

impl Default for TerminalService {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalService {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    async fn get(&self, id: &str) -> Result<Arc<Mutex<TerminalSession>>, String> {
        self.sessions
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| format!("terminal session not found: {id}"))
    }

    /// 创建工作目录下的新终端会话（PTY），返回会话 id。
    pub async fn create(&self, cwd: PathBuf) -> Result<String, String> {
        if !is_available() {
            return Err("当前环境不支持交互式终端（无可用 PTY）".into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (program, args): (&str, Vec<String>) = if cfg!(windows) {
            ("powershell.exe", vec!["-NoLogo".into()])
        } else {
            ("/bin/bash", vec!["-i".into()])
        };
        let session = spawn_interactive(
            program,
            &args,
            &cwd,
            /*cols*/ INITIAL_COLS,
            /*rows*/ INITIAL_ROWS,
        )?;
        self.sessions.lock().await.insert(
            id.clone(),
            Arc::new(Mutex::new(TerminalSession { session, cwd })),
        );
        Ok(id)
    }

    /// 向会话写入原始键盘流（不追加换行——回车由前端发送 `\r`）。
    pub async fn write(&self, id: &str, input: &str) -> Result<(), String> {
        let session = self.get(id).await?;
        let s = session.lock().await;
        s.session.write(input.as_bytes())
    }

    /// 读取并清空会话输出（原始 ANSI 字节流，UTF-8 边界安全），附带状态快照。
    pub async fn read(&self, id: &str) -> Result<TerminalRead, String> {
        let session = self.get(id).await?;
        let s = session.lock().await;
        let status = s.session.status();
        let output = String::from_utf8_lossy(&s.session.take_output()).into_owned();
        Ok(TerminalRead {
            output,
            running: status == InteractiveStatus::Running,
            exit_code: match status {
                InteractiveStatus::Exited { code } => code,
                InteractiveStatus::Running => None,
            },
        })
    }

    /// 调整会话终端尺寸（前端容器变化时同步）。
    pub async fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let session = self.get(id).await?;
        let s = session.lock().await;
        s.session.resize(cols, rows)
    }

    /// 关闭并移除会话（杀整棵进程树）。
    pub async fn close(&self, id: &str) -> Result<(), String> {
        let session = self.sessions.lock().await.remove(id);
        if let Some(session) = session {
            session.lock().await.session.kill();
        }
        Ok(())
    }

    /// 列出所有会话。
    pub async fn list(&self) -> Vec<TerminalInfo> {
        let sessions: Vec<(String, _)> = {
            let sessions = self.sessions.lock().await;
            sessions
                .iter()
                .map(|(id, s)| (id.clone(), Arc::clone(s)))
                .collect()
        };
        let mut out = Vec::with_capacity(sessions.len());
        for (id, session) in sessions {
            let s = session.lock().await;
            out.push(TerminalInfo {
                running: s.session.status() == InteractiveStatus::Running,
                cwd: s.cwd.to_string_lossy().to_string(),
                id,
            });
        }
        out
    }
}
