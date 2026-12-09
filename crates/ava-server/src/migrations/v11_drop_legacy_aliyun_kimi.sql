-- v11: 统一供应商命名（dashscope / moonshot），移除旧名 aliyun / kimi。
-- 按用户要求：不做别名兼容，直接删除旧配置行 + 清理 default_model 中对旧名的引用，让用户重新同步模型。

-- 删除旧 aliyun / kimi 供应商（整个配置行，含 models JSON）。
DELETE FROM providers WHERE name IN ('aliyun', 'kimi');

-- 若 default_model 是 "aliyun:xxx" 或 "kimi:xxx" 格式，清空为 NULL，引导用户重新设置。
UPDATE settings
SET value = NULL
WHERE key = 'default_model'
  AND (value LIKE 'aliyun:%' OR value LIKE 'kimi:%');
