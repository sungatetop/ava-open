//! 供应商目录常量：内置供应商种子行 + 支持协议清单。
//!
//! providers 表定位为**可维护常量表**（行不持密钥、不内嵌模型清单）：
//! builtin 种子经启动播种（bootstrap）与 v18 迁移（run_migrations）幂等 upsert，
//! custom 行可增删（`/v1/providers`，P1-d）。
//! 协议清单后端下发（对齐 dsh「选项来自 schema 而非前端硬编码」）。

use rusqlite::{params, Connection};

use crate::db::DbPool;

/// 支持的文本类生效协议（协议下拉选项来源；非文本模态按供应商专用 handler 分发）。
pub const SUPPORTED_PROTOCOLS: &[&str] = &["openai", "dashscope", "gemini", "anthropic"];

/// 内置供应商种子行（含 `custom` 占位行；`builtin=1` 不可删）。
#[derive(Debug, Clone, Copy)]
pub struct BuiltinProviderSeed {
    pub name: &'static str,
    pub display_name: &'static str,
    pub base_url: &'static str,
    pub protocol: &'static str,
}

/// 种子清单（base_url / protocol 为默认值；用户可编辑的 base_url 在 upsert 时保留）。
pub const BUILTIN_PROVIDER_SEEDS: &[BuiltinProviderSeed] = &[
    BuiltinProviderSeed {
        name: "openai",
        display_name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        protocol: "openai",
    },
    BuiltinProviderSeed {
        name: "dashscope",
        display_name: "阿里云百炼",
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        protocol: "openai",
    },
    BuiltinProviderSeed {
        name: "minimax",
        display_name: "MiniMax",
        base_url: "https://api.minimaxi.com/v1",
        protocol: "openai",
    },
    BuiltinProviderSeed {
        name: "deepseek",
        display_name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        protocol: "openai",
    },
    BuiltinProviderSeed {
        name: "zhipu",
        display_name: "智谱",
        base_url: "https://open.bigmodel.cn/api/paas/v4/",
        protocol: "openai",
    },
    BuiltinProviderSeed {
        name: "moonshot",
        display_name: "Moonshot",
        base_url: "https://api.moonshot.cn/v1",
        protocol: "openai",
    },
    // 火山引擎（方舟）：主流商用供应商收编为预置种子（UX 报告 V2——此前用户
    // 手动添加后恒标「自定义服务商」，与「预置」口径矛盾）；存量 custom 行经
    // upsert 回填 builtin=1 自动纠正，用户已编辑的 base_url 保留。
    BuiltinProviderSeed {
        name: "volcengine",
        display_name: "火山引擎",
        base_url: "https://ark.cn-beijing.volces.com/api/v3",
        protocol: "openai",
    },
    // `custom` 占位行：自定义模型归属（模型自带 base_url 覆盖，行 base_url 留空）。
    BuiltinProviderSeed {
        name: "custom",
        display_name: "自定义",
        base_url: "",
        protocol: "openai",
    },
];

/// 幂等 upsert 种子行（连接级核心）：新行插入默认值；已有行**保留用户可编辑的
/// base_url**，回填 display_name / builtin 标记，protocol 缺失时补默认。
/// 供启动播种（`seed_builtin_providers`）与 v18 迁移（`run_migrations`）复用——
/// 保证任意分区库打开点（启动 / 注册 / 切号 rebind）都补齐 builtin 行。
pub(crate) fn seed_builtin_rows_conn(conn: &Connection) -> Result<(), String> {
    for seed in BUILTIN_PROVIDER_SEEDS {
        conn.execute(
            "INSERT INTO providers (name, base_url, display_name, protocol, builtin)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(name) DO UPDATE SET
                display_name = excluded.display_name,
                builtin = 1,
                protocol = COALESCE(protocol, excluded.protocol)",
            params![seed.name, seed.base_url, seed.display_name, seed.protocol],
        )
        .map_err(|e| format!("种子供应商 {} 失败: {e}", seed.name))?;
    }
    Ok(())
}

/// square 供应商行（平台内置模型代理；D11）。不进静态种子表：base_url 指向本实例
/// square-gw 代理（`http://127.0.0.1:{port}/square-gw/v1`，端口动态），启动期由
/// bootstrap 以实际端口写入；登录注入（square_models）再 ensure 一次双保险。
///
/// 与普通种子行的语义差异：**base_url 强制重写**（builtin 行 UI 只读、端口变化
/// 必须跟随；不存在「用户已编辑」场景），display_name / builtin 回填一致。
pub(crate) fn seed_square_row_conn(conn: &Connection, base_url: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO providers (name, base_url, display_name, protocol, builtin)
         VALUES ('square', ?1, '平台内置', 'openai', 1)
         ON CONFLICT(name) DO UPDATE SET
            display_name = excluded.display_name,
            builtin = 1,
            protocol = COALESCE(protocol, excluded.protocol),
            base_url = excluded.base_url",
        params![base_url],
    )
    .map_err(|e| format!("种子 square 供应商失败: {e}"))?;
    Ok(())
}

/// 幂等 upsert 种子行（池级入口）：启动期播种（providers/bootstrap.rs）。
pub fn seed_builtin_providers(
    partition: &ava_harness::transcript::UserPartition,
    pool: &DbPool,
) -> Result<(), String> {
    let conn = pool
        .get_in(partition)
        .map_err(|e| format!("获取连接失败: {e}"))?;
    seed_builtin_rows_conn(&conn)
}

/// square 行池级播种：以实际端口写入 / 重写 square 行 base_url（bootstrap）。
pub fn seed_square_provider(
    partition: &ava_harness::transcript::UserPartition,
    pool: &DbPool,
    base_url: &str,
) -> Result<(), String> {
    let conn = pool
        .get_in(partition)
        .map_err(|e| format!("获取连接失败: {e}"))?;
    seed_square_row_conn(&conn, base_url)
}
