//! 快捷指令：用户自定义斜杠指令 + 提示词模板 CRUD。
//!
//! 核心概念：一条指令由触发词 `name`（如 `/translate`）、展示名 `title`（如「英译中」）
//! 与提示词模板 `template`（`{+}` 为参数占位）构成。输入区以 `/` 触发候选，
//! 选中后模板**展开进输入框**（`{+}` 处留空并把光标落于该位置），
//! 因此发送链路无需二次解释——「所见即所发」，消息内容与输入内容完全一致。
//!
//! 存储：统一存于 `user.db` 的 `quick_commands` 表（v16 迁移），与 agents/tasks 等同库。

use std::path::Path;
use std::sync::Arc;

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::db::DbPool;

/// 内置斜杠命令命名空间：快捷指令不得占用（`goal-*` 前缀一并保留）。
const RESERVED_NAMES: [&str; 4] = ["goal", "swarm", "plan", "compact"];

/// 触发词长度上限（字符数）。
const MAX_NAME_LEN: usize = 32;
/// 展示名长度上限（字符数）。
const MAX_TITLE_LEN: usize = 40;
/// 提示词模板长度上限（字符数）。
const MAX_TEMPLATE_LEN: usize = 8_000;

/// 快捷指令实体（对外 DTO）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuickCommand {
    pub id: String,
    /// 触发词（小写，不含 `/`）。
    pub name: String,
    /// 展示名（候选列表主文案）。
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 提示词模板，`{+}` 为参数占位。
    pub template: String,
    /// 停用后不出现在输入区候选，但配置保留。
    pub enabled: bool,
    pub sort_order: i64,
}

/// 创建/更新快捷指令的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct QuickCommandInput {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub template: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
}

fn default_enabled() -> bool {
    true
}

/// 内置模板种子：仅首次（表为空）写入，避免用户删除后被反复恢复。
const BUILTIN_SEEDS: [(&str, &str, &str, &str); 10] = [
    (
        "minutes",
        "会议纪要",
        "整理会议纪要，含决议与待办",
        "请根据以下内容整理会议纪要，包含：\n1. 会议主题与背景\n2. 核心决议事项\n3. 待办事项（Action Items）及负责人\n4. 下步计划\n\n{+}",
    ),
    (
        "email",
        "邮件润色",
        "把要点改写为正式邮件",
        "请把以下要点改写成一封正式、得体的邮件，包含称呼、正文与结尾，语气专业简洁：\n\n{+}",
    ),
    (
        "weekly",
        "周报生成",
        "整理本周进展与下周计划",
        "请根据我本周完成的以下任务，生成一份结构清晰的周报，包含：本周工作进展、遇到的问题及解决方案、下周工作计划：\n\n{+}",
    ),
    (
        "ppt",
        "PPT 大纲",
        "生成演示文稿大纲",
        "请围绕以下主题生成一份 10 页左右的演示文稿大纲，每页给出标题与 3-5 条要点：\n\n{+}",
    ),
    (
        "outline",
        "文章大纲",
        "生成结构化写作大纲",
        "请围绕以下主题生成一份结构化写作大纲，包含引言、3-5 个分论点与结论：\n\n{+}",
    ),
    (
        "rewrite",
        "风格转换",
        "按指定风格重写内容",
        "请保持原意不变，把以下内容改写为更清晰、更简洁的表达：\n\n{+}",
    ),
    (
        "grammar",
        "语法纠错",
        "修正错误并说明原因",
        "请修正以下文本中的语法、拼写与标点错误，先给出修正后的完整文本，再逐条说明修改原因：\n\n{+}",
    ),
    (
        "social",
        "社交文案",
        "生成短平台推广文案",
        "请为以下内容写 3 条适合社交平台发布的短文案，风格轻松有吸引力，每条不超过 80 字：\n\n{+}",
    ),
    (
        "translate",
        "英译中",
        "翻译为地道中文",
        "请将以下内容翻译成地道的中文，确保术语准确且符合中文表达习惯：\n\n{+}",
    ),
    (
        "summary",
        "深度总结",
        "提炼核心观点",
        "请深度阅读并总结以下内容，提炼 3-5 个核心观点，并用一句话概括全文主旨：\n\n{+}",
    ),
];

/// 快捷指令管理：基于 `user.db` 的 `quick_commands` 表。
pub struct QuickCommandManager {
    pool: DbPool,
    /// 座位槽：请求期分区解析按座位（未绑定回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
}

impl QuickCommandManager {
    /// 打开（或创建）`user.db`；表为空时写入内置模板种子。
    pub fn new(data_dir: &Path) -> Self {
        let pool =
            crate::db::init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        let mgr = Self {
            pool,
            seat: crate::seat::SeatSlot::new(),
        };
        if let Err(e) = mgr.seed_builtin_if_empty() {
            eprintln!("seed quick commands failed: {e}");
        }
        mgr
    }

    /// 绑定座位槽（装配期注入；未绑定时各操作落公共根库）。
    pub fn with_seat(mut self, seat: Arc<crate::seat::SeatSlot>) -> Self {
        self.seat = seat;
        self
    }

    /// 列出全部快捷指令（按 sort_order、name 升序）。
    pub fn list(&self) -> Vec<QuickCommand> {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let mut stmt = match conn.prepare(
            "SELECT id, name, title, description, template, enabled, sort_order
             FROM quick_commands ORDER BY sort_order, name",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let list: Vec<QuickCommand> = match stmt.query_map([], Self::row_to_cmd) {
            Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
            Err(_) => Vec::new(),
        };
        list
    }

    /// 创建快捷指令（id 按纳秒时间戳生成，触发词唯一）。
    pub fn create(&self, input: QuickCommandInput) -> Result<QuickCommand, String> {
        let name = Self::validate(&input)?;
        if self.name_taken(&name, None) {
            return Err(format!("触发词 /{name} 已存在"));
        }
        let cmd = QuickCommand {
            id: format!("qc_{}", Self::uuid()),
            name,
            title: input.title.trim().to_string(),
            description: input.description.trim().to_string(),
            template: input.template,
            enabled: input.enabled,
            sort_order: input.sort_order,
        };
        self.upsert(&cmd)?;
        Ok(cmd)
    }

    /// 更新快捷指令（触发词改动同样走唯一性与保留字校验）。
    pub fn update(&self, id: &str, input: QuickCommandInput) -> Result<QuickCommand, String> {
        let name = Self::validate(&input)?;
        if self.name_taken(&name, Some(id)) {
            return Err(format!("触发词 /{name} 已存在"));
        }
        let existing = self.find(id).ok_or_else(|| format!("未知快捷指令: {id}"))?;
        let cmd = QuickCommand {
            id: existing.id,
            name,
            title: input.title.trim().to_string(),
            description: input.description.trim().to_string(),
            template: input.template,
            enabled: input.enabled,
            sort_order: input.sort_order,
        };
        self.upsert(&cmd)?;
        Ok(cmd)
    }

    /// 删除快捷指令；返回是否命中。
    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let conn = self
            .pool
            .get_seated(&self.seat)
            .map_err(|e| format!("获取连接失败: {e}"))?;
        let affected = conn
            .execute("DELETE FROM quick_commands WHERE id = ?1", params![id])
            .map_err(|e| format!("删除快捷指令失败: {e}"))?;
        Ok(affected > 0)
    }

    /// 按 id 查找（内部使用，避免为单条查询重复拉全表顺序问题）。
    fn find(&self, id: &str) -> Option<QuickCommand> {
        self.list().into_iter().find(|c| c.id == id)
    }

    /// 触发词是否已被占用（`exclude` 为更新场景的自身 id）。
    fn name_taken(&self, name: &str, exclude: Option<&str>) -> bool {
        self.list()
            .iter()
            .any(|c| c.name == name && Some(c.id.as_str()) != exclude)
    }

    /// 写入（`INSERT OR REPLACE`，新增与更新共用）。
    fn upsert(&self, cmd: &QuickCommand) -> Result<(), String> {
        let conn = self
            .pool
            .get_seated(&self.seat)
            .map_err(|e| format!("获取连接失败: {e}"))?;
        conn.execute(
            "INSERT OR REPLACE INTO quick_commands
                (id, name, title, description, template, enabled, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                cmd.id,
                cmd.name,
                cmd.title,
                cmd.description,
                cmd.template,
                i64::from(cmd.enabled),
                cmd.sort_order
            ],
        )
        .map_err(|e| format!("写入快捷指令失败: {e}"))?;
        Ok(())
    }

    /// 首次启动种子：表为空时写入内置模板（幂等，不覆盖用户改动）。
    fn seed_builtin_if_empty(&self) -> Result<(), String> {
        if !self.list().is_empty() {
            return Ok(());
        }
        for (i, (name, title, description, template)) in BUILTIN_SEEDS.iter().enumerate() {
            let cmd = QuickCommand {
                id: format!("qc_builtin_{name}"),
                name: (*name).to_string(),
                title: (*title).to_string(),
                description: (*description).to_string(),
                template: (*template).to_string(),
                enabled: true,
                sort_order: (i as i64) * 10,
            };
            self.upsert(&cmd)?;
        }
        Ok(())
    }

    /// 校验并归一化触发词：去空白与前导 `/`、转小写；返回规范名。
    fn validate(input: &QuickCommandInput) -> Result<String, String> {
        let name = input.name.trim().trim_start_matches('/').to_lowercase();
        if name.is_empty() {
            return Err("触发词不能为空".into());
        }
        if name.chars().count() > MAX_NAME_LEN {
            return Err(format!("触发词长度不能超过 {MAX_NAME_LEN} 个字符"));
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err("触发词仅允许小写字母、数字、- 与 _".into());
        }
        if RESERVED_NAMES.contains(&name.as_str()) || name.starts_with("goal-") {
            return Err(format!("触发词 /{name} 与内置命令冲突"));
        }
        if input.title.trim().is_empty() {
            return Err("展示名不能为空".into());
        }
        if input.title.chars().count() > MAX_TITLE_LEN {
            return Err(format!("展示名长度不能超过 {MAX_TITLE_LEN} 个字符"));
        }
        if input.template.trim().is_empty() {
            return Err("提示词模板不能为空".into());
        }
        if input.template.chars().count() > MAX_TEMPLATE_LEN {
            return Err(format!("提示词模板长度不能超过 {MAX_TEMPLATE_LEN} 个字符"));
        }
        Ok(name)
    }

    fn row_to_cmd(row: &rusqlite::Row<'_>) -> rusqlite::Result<QuickCommand> {
        Ok(QuickCommand {
            id: row.get(0)?,
            name: row.get(1)?,
            title: row.get(2)?,
            description: row.get(3)?,
            template: row.get(4)?,
            enabled: row.get::<_, i64>(5)? != 0,
            sort_order: row.get(6)?,
        })
    }

    fn uuid() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("{nanos:x}")
    }
}

#[cfg(test)]
#[path = "quick_commands_tests.rs"]
mod tests;
