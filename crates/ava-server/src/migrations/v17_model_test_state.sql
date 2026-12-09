-- v17：models 表补测试状态列（P1-4「测试结果落状态」）。
-- last_test_ok：最近一次连通性测试结果（1 = 通过 / 0 = 失败 / NULL = 从未测试）；
-- last_test_at：最近一次测试时间（UTC，ISO-8601）。
ALTER TABLE models ADD COLUMN last_test_ok INTEGER;
ALTER TABLE models ADD COLUMN last_test_at TEXT;
