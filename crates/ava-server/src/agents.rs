//! 智能体广场：智能体 CRUD + `user.db` 持久化 + 内置 seed + 系统提示词编译。
//!
//! 核心概念：子智能体与主智能体无本质差别，都是「不同系统提示词 +
//! 可选工具集」。本模块以结构化字段（name/role/background/traits）
//! 承载系统提示词的**静态段**，`compile_system_prompt` 将其编译为系统提示词文本，
//! 供会话激活时注入。
//!
//! 存储：统一存于 `user.db` 的 `agents` 表（v4 迁移），`source` 区分
//! builtin（内置，不可删除）/ user（用户自定义）/ project（预留）。

use std::path::Path;
use std::sync::Arc;

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::db::DbPool;

/// 智能体来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    #[serde(rename = "user")]
    #[default]
    User,
    #[serde(rename = "builtin")]
    BuiltIn,
    #[serde(rename = "project")]
    Project,
}

/// 智能体实体（对外 DTO，镜像设计文档 §3.1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDef {
    pub id: String,
    pub agent_type: String,
    pub agent_name: String,
    pub agent_role: String,
    pub agent_background: String,
    pub traits: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub skills: Vec<String>,
    pub tools: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when_to_use: Option<String>,
    pub source: AgentSource,
    pub created_at: String,
}

/// 创建/更新智能体的输入。
#[derive(Debug, Clone, Deserialize)]
pub struct AgentInput {
    pub agent_name: String,
    pub agent_role: String,
    pub agent_background: String,
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub when_to_use: Option<String>,
}

/// 智能体管理：基于 `user.db` 的 `agents` 表。
pub struct AgentManager {
    pool: DbPool,
    /// 座位槽：请求期分区解析按座位（未绑定回退公共根）。
    seat: Arc<crate::seat::SeatSlot>,
}

/// 向指定库补种内置智能体（幂等：`INSERT OR IGNORE`，已有同 `agent_type`
/// 记录保持不动）。
///
/// `AgentManager::new` 只在启动期向公共根库播种；用户分区库在注册 / 切号时
/// 才创建，缺补种会让新账号「智能体广场」为空（UX 报告 N-1）。该函数由
/// `db` 迁移链在每次打开库时调用（启动 / 注册 / 切号 prewarm 全覆盖）。
pub fn seed_builtin_agents_conn(conn: &Connection) -> Result<(), String> {
    for def in AgentManager::builtin_defs() {
        let traits_str = serde_json::to_string(&def.traits).map_err(|e| e.to_string())?;
        let skills_str = serde_json::to_string(&def.skills).map_err(|e| e.to_string())?;
        let tools_str = serde_json::to_string(&def.tools).map_err(|e| e.to_string())?;
        let source = serde_json::to_string(&def.source).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO agents (id, agent_type, agent_name, agent_role, agent_background,
                 traits, domain, avatar, skills, tools, when_to_use, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                def.id,
                def.agent_type,
                def.agent_name,
                def.agent_role,
                def.agent_background,
                traits_str,
                def.domain,
                def.avatar,
                skills_str,
                tools_str,
                def.when_to_use,
                source,
                def.created_at
            ],
        )
        .map_err(|e| format!("补种内置智能体失败: {e}"))?;
    }
    Ok(())
}

impl AgentManager {
    /// 打开（或创建）`user.db` 并加载/seed 内置智能体。
    pub fn new(data_dir: &Path) -> Self {
        let pool =
            crate::db::init_db(data_dir).unwrap_or_else(|e| panic!("初始化 user.db 失败: {e}"));
        let mgr = Self {
            pool,
            seat: crate::seat::SeatSlot::new(),
        };
        // 首次启动 seed 内置智能体（source=builtin，不可删除）。
        if mgr
            .list(None)
            .iter()
            .all(|a| a.source != AgentSource::BuiltIn)
        {
            if let Err(e) = mgr.seed_builtin() {
                eprintln!("seed builtin agents failed: {e}");
            }
        }
        mgr
    }

    /// 绑定座位槽（装配期注入；未绑定时各操作落公共根库）。
    pub fn with_seat(mut self, seat: Arc<crate::seat::SeatSlot>) -> Self {
        self.seat = seat;
        self
    }

    /// 从内置数据文件读取预设智能体。
    fn builtin_presets() -> Vec<Value> {
        let raw = include_str!("data/agents.json");
        serde_json::from_str(raw).unwrap_or_else(|e| {
            eprintln!("parse builtin agents.json failed: {e}");
            Vec::new()
        })
    }

    /// 内置预设 → 智能体定义（启动播种与分区补种共用，保证两处字段口径一致）。
    fn builtin_defs() -> Vec<AgentDef> {
        let mut defs = Vec::new();
        for preset in Self::builtin_presets() {
            let id = preset
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let name = preset
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let role = preset
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let background = preset
                .get("background")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let traits: Vec<String> = preset
                .get("traits")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let domain = preset
                .get("domain")
                .and_then(|v| v.as_str())
                .map(String::from);
            let avatar = preset
                .get("avatar")
                .and_then(|v| v.as_str())
                .map(String::from);
            let agent_type = if id.is_empty() {
                format!("gen-{name}")
            } else {
                id.clone()
            };
            defs.push(AgentDef {
                id,
                agent_type,
                agent_name: name,
                agent_role: role,
                agent_background: background,
                traits,
                domain,
                avatar,
                skills: Vec::new(),
                tools: Vec::new(),
                when_to_use: None,
                source: AgentSource::BuiltIn,
                created_at: Self::now_str(),
            });
        }
        defs
    }

    /// 写入内置智能体（专家智能体预设，id 语义化，source=builtin）。
    fn seed_builtin(&self) -> Result<(), String> {
        for def in Self::builtin_defs() {
            self.insert_raw(&def)?;
        }
        Ok(())
    }

    fn insert_raw(&self, def: &AgentDef) -> Result<(), String> {
        let conn = self.pool.get_seated(&self.seat)?;
        let traits_str = serde_json::to_string(&def.traits).map_err(|e| e.to_string())?;
        let skills_str = serde_json::to_string(&def.skills).map_err(|e| e.to_string())?;
        let tools_str = serde_json::to_string(&def.tools).map_err(|e| e.to_string())?;
        let source = serde_json::to_string(&def.source).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO agents (id, agent_type, agent_name, agent_role, agent_background,
                 traits, domain, avatar, skills, tools, when_to_use, source, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(agent_type) DO UPDATE SET
                agent_name=excluded.agent_name, agent_role=excluded.agent_role,
                agent_background=excluded.agent_background, traits=excluded.traits,
                domain=excluded.domain, avatar=excluded.avatar, skills=excluded.skills,
                tools=excluded.tools, when_to_use=excluded.when_to_use, source=excluded.source",
            params![
                def.id,
                def.agent_type,
                def.agent_name,
                def.agent_role,
                def.agent_background,
                traits_str,
                def.domain,
                def.avatar,
                skills_str,
                tools_str,
                def.when_to_use,
                source,
                def.created_at
            ],
        )
        .map_err(|e| format!("写入智能体失败: {e}"))?;
        Ok(())
    }

    /// 列出智能体（可选按来源过滤）。
    pub fn list(&self, source: Option<AgentSource>) -> Vec<AgentDef> {
        let conn = match self.pool.get_seated(&self.seat) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let sql = match source {
            Some(_) => {
                "SELECT id, agent_type, agent_name, agent_role, agent_background,
                    traits, domain, avatar, skills, tools, when_to_use, source, created_at
                FROM agents WHERE source = ?1"
            }
            None => {
                "SELECT id, agent_type, agent_name, agent_role, agent_background,
                    traits, domain, avatar, skills, tools, when_to_use, source, created_at
                FROM agents"
            }
        };
        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let mut list: Vec<AgentDef> = match source {
            Some(src) => {
                let src_str = serde_json::to_string(&src).unwrap_or_default();
                match stmt.query_map(params![src_str], Self::row_to_def) {
                    Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
                    Err(_) => Vec::new(),
                }
            }
            None => match stmt.query_map([], Self::row_to_def) {
                Ok(rows) => rows.filter_map(std::result::Result::ok).collect(),
                Err(_) => Vec::new(),
            },
        };
        // 内置优先，其余按名称排序。
        list.sort_by(|a, b| {
            let a_builtin = a.source == AgentSource::BuiltIn;
            let b_builtin = b.source == AgentSource::BuiltIn;
            b_builtin
                .cmp(&a_builtin)
                .then_with(|| a.agent_name.cmp(&b.agent_name))
        });
        list
    }

    pub fn get(&self, agent_type: &str) -> Option<AgentDef> {
        self.list(None)
            .into_iter()
            .find(|a| a.agent_type == agent_type)
    }

    /// 创建用户智能体（id=agent_<uuid>，source=user）。
    pub fn create(&self, input: AgentInput) -> Result<AgentDef, String> {
        Self::validate_input(&input)?;
        if self.name_taken(input.agent_name.trim()) {
            return Err("同名智能体已存在".into());
        }
        self.insert_user(input)
    }

    /// 创建用户智能体，同名时自动追加最小可用序号（`林知远` → `林知远2`）。
    ///
    /// 供组队生成等批量落盘场景使用：反复生成不会因重名中断，也不会覆盖已有条目。
    pub fn create_with_unique_name(&self, input: AgentInput) -> Result<AgentDef, String> {
        Self::validate_input(&input)?;
        let name = self.unique_name(input.agent_name.trim());
        self.insert_user(AgentInput {
            agent_name: name,
            ..input
        })
    }

    /// 名称是否已被占用（`agent_type` 为 `agent_<uuid>`，故按 `agent_name` 判重）。
    fn name_taken(&self, name: &str) -> bool {
        self.list(None).iter().any(|a| a.agent_name == name)
    }

    /// 解析唯一智能体名：原名可用则原样返回，否则追加最小可用序号（2、3、…）。
    fn unique_name(&self, base: &str) -> String {
        if !self.name_taken(base) {
            return base.to_string();
        }
        let mut n = 2u64;
        loop {
            let candidate = format!("{base}{n}");
            if !self.name_taken(&candidate) {
                return candidate;
            }
            n += 1;
        }
    }

    /// 落盘用户智能体（调用方已完成校验与重名处理）。
    fn insert_user(&self, input: AgentInput) -> Result<AgentDef, String> {
        let id = format!("agent_{}", Self::uuid());
        let def = AgentDef {
            id: id.clone(),
            agent_type: id,
            agent_name: input.agent_name,
            agent_role: input.agent_role,
            agent_background: input.agent_background,
            traits: input.traits,
            domain: input.domain,
            avatar: input.avatar,
            skills: input.skills,
            tools: input.tools,
            when_to_use: input.when_to_use,
            source: AgentSource::User,
            created_at: Self::now_str(),
        };
        self.insert_raw(&def)?;
        Ok(def)
    }

    /// 更新智能体。内置（source=builtin）拒绝，仅自定义智能体可编辑。
    pub fn update(&self, agent_type: &str, input: AgentInput) -> Result<AgentDef, String> {
        Self::validate_input(&input)?;
        let existing = self
            .get(agent_type)
            .ok_or_else(|| format!("未知智能体: {agent_type}"))?;
        if existing.source == AgentSource::BuiltIn {
            return Err("内置智能体不可编辑".into());
        }
        let def = AgentDef {
            id: existing.id,
            agent_type: existing.agent_type,
            agent_name: input.agent_name,
            agent_role: input.agent_role,
            agent_background: input.agent_background,
            traits: input.traits,
            domain: input.domain,
            avatar: input.avatar,
            skills: input.skills,
            tools: input.tools,
            when_to_use: input.when_to_use,
            source: existing.source,
            created_at: existing.created_at,
        };
        self.insert_raw(&def)?;
        Ok(def)
    }

    /// 删除智能体。内置（source=builtin）拒绝。
    pub fn delete(&self, agent_type: &str) -> Result<bool, String> {
        let existing = match self.get(agent_type) {
            Some(a) => a,
            None => return Ok(false),
        };
        if existing.source == AgentSource::BuiltIn {
            return Err("内置智能体不可删除".into());
        }
        let conn = self.pool.get_seated(&self.seat)?;
        conn.execute("DELETE FROM agents WHERE agent_type = ?1", [agent_type])
            .map_err(|e| format!("删除智能体失败: {e}"))?;
        Ok(true)
    }

    fn validate_input(input: &AgentInput) -> Result<(), String> {
        if input.agent_name.trim().is_empty() {
            return Err("智能体名称不能为空".into());
        }
        if input.agent_role.trim().is_empty() {
            return Err("智能体角色不能为空".into());
        }
        Ok(())
    }

    fn row_to_def(r: &rusqlite::Row) -> rusqlite::Result<AgentDef> {
        let traits_str: String = r.get(5)?;
        let skills_str: String = r.get(8)?;
        let tools_str: String = r.get(9)?;
        let source_str: String = r.get(11)?;
        Ok(AgentDef {
            id: r.get(0)?,
            agent_type: r.get(1)?,
            agent_name: r.get(2)?,
            agent_role: r.get(3)?,
            agent_background: r.get(4)?,
            traits: serde_json::from_str(&traits_str).unwrap_or_default(),
            domain: r.get(6)?,
            avatar: r.get(7)?,
            skills: serde_json::from_str(&skills_str).unwrap_or_default(),
            tools: serde_json::from_str(&tools_str).unwrap_or_default(),
            when_to_use: r.get(10)?,
            source: serde_json::from_str(&source_str).unwrap_or(AgentSource::User),
            created_at: r.get(12)?,
        })
    }

    fn now_str() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        // 简化为 RFC3339 风格（秒级）。
        let days = secs / 86400;
        let (y, m, d) = Self::civil_from_days(days as i64);
        let rem = secs % 86400;
        let hh = rem / 3600;
        let mm = (rem % 3600) / 60;
        let ss = rem % 60;
        format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
    }

    fn civil_from_days(z: i64) -> (i64, i64, i64) {
        let z = z + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        (y, m, d)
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

/// 编译系统提示词（由结构化字段静态段生成）。
pub fn compile_system_prompt(def: &AgentDef) -> String {
    let mut parts = Vec::new();
    if !def.agent_role.trim().is_empty() {
        let mut head = format!("你是{}", def.agent_role.trim());
        if !def.agent_name.trim().is_empty() {
            head.push_str(&format!("，名为{}", def.agent_name.trim()));
        }
        head.push('。');
        parts.push(head);
    }
    if !def.agent_background.trim().is_empty() {
        parts.push(def.agent_background.trim().to_string());
    }
    if !def.traits.is_empty() {
        parts.push(format!("特质：{}", def.traits.join("、")));
    }
    if let Some(domain) = &def.domain {
        if !domain.trim().is_empty() {
            parts.push(format!("领域：{}", domain.trim()));
        }
    }
    if parts.is_empty() {
        "你是一个有用的 AI 助手。".to_string()
    } else {
        parts.join("\n")
    }
}

/// 将 `AgentDef` 映射为 `ava-toolkit` 的 `ExpertDef`（广场专家工具 DTO）。
fn to_expert(def: AgentDef) -> ava_toolkit::ExpertDef {
    ava_toolkit::ExpertDef {
        id: def.id,
        agent_type: def.agent_type,
        agent_name: def.agent_name,
        agent_role: def.agent_role,
        agent_background: def.agent_background,
        traits: def.traits,
        domain: def.domain,
        avatar: def.avatar,
        skills: def.skills,
        tools: def.tools,
        when_to_use: def.when_to_use,
        source: match def.source {
            AgentSource::User => ava_toolkit::ExpertSource::User,
            AgentSource::BuiltIn => ava_toolkit::ExpertSource::BuiltIn,
            AgentSource::Project => ava_toolkit::ExpertSource::Project,
        },
    }
}

impl AgentDef {
    /// 从广场专家端口 DTO（`ExpertDef`）回映射——会话绑定恢复路径
    /// （`SessionService` 仅持有 `ExpertAgentStore` 端口）编译系统提示词用。
    /// `created_at` 在该路径无来源，置空串（提示词编译不依赖）。
    pub(crate) fn from_expert(e: ava_toolkit::ExpertDef) -> Self {
        Self {
            id: e.id,
            agent_type: e.agent_type,
            agent_name: e.agent_name,
            agent_role: e.agent_role,
            agent_background: e.agent_background,
            traits: e.traits,
            domain: e.domain,
            avatar: e.avatar,
            skills: e.skills,
            tools: e.tools,
            when_to_use: e.when_to_use,
            source: match e.source {
                ava_toolkit::ExpertSource::User => AgentSource::User,
                ava_toolkit::ExpertSource::BuiltIn => AgentSource::BuiltIn,
                ava_toolkit::ExpertSource::Project => AgentSource::Project,
            },
            created_at: String::new(),
        }
    }
}

/// `AgentManager` 作为广场专家存储端口（供 `ava-toolkit` 广场专家工具注入）。
#[async_trait::async_trait]
impl ava_toolkit::ExpertAgentStore for AgentManager {
    fn list(&self, source: Option<ava_toolkit::ExpertSource>) -> Vec<ava_toolkit::ExpertDef> {
        let src = source.map(|s| match s {
            ava_toolkit::ExpertSource::User => AgentSource::User,
            ava_toolkit::ExpertSource::BuiltIn => AgentSource::BuiltIn,
            ava_toolkit::ExpertSource::Project => AgentSource::Project,
        });
        self.list(src).into_iter().map(to_expert).collect()
    }

    fn get(&self, agent_type: &str) -> Option<ava_toolkit::ExpertDef> {
        self.get(agent_type).map(to_expert)
    }

    fn search(&self, query: &str) -> Vec<ava_toolkit::ExpertDef> {
        let q = query.trim().to_lowercase();
        self.list(None)
            .into_iter()
            .filter(|a| {
                a.agent_name.to_lowercase().contains(&q)
                    || a.agent_role.to_lowercase().contains(&q)
                    || a.domain
                        .as_deref()
                        .map(|d| d.to_lowercase().contains(&q))
                        .unwrap_or(false)
            })
            .map(to_expert)
            .collect()
    }

    fn create(&self, input: ava_toolkit::ExpertInput) -> Result<ava_toolkit::ExpertDef, String> {
        let def = self.create(AgentInput {
            agent_name: input.agent_name,
            agent_role: input.agent_role,
            agent_background: input.agent_background,
            traits: input.traits,
            domain: input.domain,
            avatar: input.avatar,
            skills: input.skills,
            tools: input.tools,
            when_to_use: input.when_to_use,
        })?;
        Ok(to_expert(def))
    }
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod tests;
