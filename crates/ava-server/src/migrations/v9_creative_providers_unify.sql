-- v9: 创作供应商接入统一 `providers` 表
--
-- 创作供应商由 `name`（与统一供应商一致）选择实现，端点固定、密钥复用
-- `provider:{name}`。本迁移将既有的 `creative_providers` 数据回填进统一
-- `providers` 表，使升级前已保存的创作供应商在创作设置页仍可见可同步。
--
-- 说明：
-- - 仅回填，不明文保留 api_key（密钥在 secrets.json，见密钥迁移逻辑）。
-- - 预设创作供应商（aliyun/openai/minimax/comfyui）中除 comfyui 外均已由
--   聊天供应商预设 seed；comfyui 由创作服务在启动时确保存在，此处不强制插入，
--   避免干扰 ProviderStore「空库时 seed 聊天预设」逻辑。
-- - 密钥迁移（creative_provider:{name} → provider:{name}）为文件操作，见
--   ava-server 启动时的代码逻辑，不走 SQL。

INSERT OR IGNORE INTO providers (name, base_url)
SELECT cp.id, COALESCE(NULLIF(cp.base_url, ''), '')
FROM creative_providers cp
WHERE cp.id IN (
    'aliyun', 'dashscope', 'openai', 'openai_compat', 'minimax',
    'kimi', 'deepseek', 'zhipu', 'zhipuai', 'glm', 'comfyui'
);