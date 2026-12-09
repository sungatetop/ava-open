-- v13: 模型记录表（以模型为中心的模型引擎）+ 场景模型策略表。
-- 模型成为一等记录：请求配置「继承 providers 行默认 + 模型覆盖」双层；
-- 能力全量内嵌 entry_json（序列化 ModelEntry）；密钥不落库
-- （每条模型一份 SecretStore 键 `model:{provider_name}:{model_id}`）。
-- 本迁移对 providers 表只 ADD COLUMN；列瘦身（删 models JSON 等死列）在 v14 重建。

-- 模型记录：唯一数据主体。
CREATE TABLE IF NOT EXISTS models (
    id            TEXT PRIMARY KEY,     -- {provider_name}:{model_id}
    provider_name TEXT NOT NULL,        -- → providers.name，创建后不可改
    model_id      TEXT NOT NULL,        -- 创建后不可变；即发给上游的模型名
    display_name  TEXT NOT NULL,        -- 本地展示名，默认等于 model_id
    base_url      TEXT,                 -- 可空：NULL = 继承 providers.base_url；填值 = 模型覆盖
    protocol      TEXT,                 -- 可空：NULL = 继承 providers.protocol；仅少数混协议模型覆盖
    kind          TEXT NOT NULL DEFAULT 'chat',
    entry_json    TEXT NOT NULL,        -- 序列化 ModelEntry（能力/价格/raw/模态全量）
    source        TEXT NOT NULL DEFAULT 'manual',   -- manual | synced
    enabled       INTEGER NOT NULL DEFAULT 1,
    created_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    updated_at    TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
    UNIQUE(provider_name, model_id)     -- 拒绝别名：同 provider 内重复 model_id 直接拒绝
);
CREATE INDEX IF NOT EXISTS idx_models_provider ON models(provider_name);
CREATE INDEX IF NOT EXISTS idx_models_kind ON models(kind, enabled);

-- 场景模型策略表（辅助场景专用：conversation | autotitle | embedding）。
CREATE TABLE IF NOT EXISTS model_policy (
    scene   TEXT PRIMARY KEY,
    model_id TEXT NOT NULL,     -- → models.id
    updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);

-- 策略表初始迁移：旧 default_model 设置键（settings 表）保留读取，
-- conversation 场景初始指向它（对齐设计文档 §6：旧键保留读取）。
INSERT INTO model_policy(scene, model_id)
SELECT 'conversation', value
FROM settings
WHERE key = 'default_model'
  AND value IS NOT NULL
  AND value != ''
  AND NOT EXISTS (SELECT 1 FROM model_policy WHERE scene = 'conversation');

-- providers 表扩展列：可维护常量表（builtin 种子 + custom 行可增删；行不持密钥、不内嵌模型清单）。
ALTER TABLE providers ADD COLUMN display_name TEXT NOT NULL DEFAULT '';
ALTER TABLE providers ADD COLUMN protocol TEXT;
ALTER TABLE providers ADD COLUMN builtin INTEGER NOT NULL DEFAULT 0;
-- created_at 已存在于 v2 建表，无需补充。
