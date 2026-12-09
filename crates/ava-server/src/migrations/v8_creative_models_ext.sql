-- v8: 创作模型表扩展为统一 ModelEntry 结构（kind/task_types/token/价格/raw）。
-- 迁移框架保证同一版本只应用一次；SQLite 3.35.0+ 原生支持 ALTER TABLE ... ADD COLUMN。

ALTER TABLE creative_models ADD COLUMN kind TEXT;
ALTER TABLE creative_models ADD COLUMN task_types TEXT;         -- JSON: ["text_to_image", ...]
ALTER TABLE creative_models ADD COLUMN context_window INTEGER;  -- nullable
ALTER TABLE creative_models ADD COLUMN input_tokens INTEGER;    -- nullable
ALTER TABLE creative_models ADD COLUMN output_tokens INTEGER;   -- nullable
ALTER TABLE creative_models ADD COLUMN prices_json TEXT;        -- JSON: [{kind,price,unit,name,time_band,range}]
ALTER TABLE creative_models ADD COLUMN raw_json TEXT;           -- JSON: 供应商原始字段
