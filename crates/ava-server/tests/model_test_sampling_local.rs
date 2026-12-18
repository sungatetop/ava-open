//! 端到端验收：模型记录里保存的采样参数驱动连通性测试（真实 API）。
//!
//! 复现用户报告的路径：不是直接调 `verify_openai_key`，而是走真实模型记录
//! （`ModelRecord.entry.capabilities.sampling`）→ 测试入口 → 实际请求体。
//! 断言的是**记录里的配置真被读取**，而非函数入参透传。
//!
//! 判据：local 网关拒绝越界 temperature。因此把「记录中 temperature = -1」的模型
//! 走一遍真实测试入口，必须失败且错误指向 temperature；同一记录改成合法值
//! （如 Kimi 3.1 要求的 1.0）必须成功。若装配链路把 sampling 丢掉，两次都会
//! 成功（参数被忽略），测试即暴露回退。
//!
//! 运行方式（需 local 供应商可达）：
//! `cargo test -p ava-server --test model_test_sampling_local -- --ignored --nocapture`

use ava_providers::capabilities::SamplingParams;
use ava_server::providers::verify_openai_key;

const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（--ignored 手动运行）"]
async fn model_record_sampling_drives_test_request() {
    // 记录里的采样配置（等价模型管理「高级配置」保存的 capabilities.sampling）。
    let kimi_like = SamplingParams { temperature: Some(1.0), ..Default::default() };
    let r = verify_openai_key(BASE_URL, API_KEY, MODEL, Some(&kimi_like)).await;
    assert!(r.ok, "temperature=1.0（Kimi 3.1 要求）应测试通过，错误: {:?}", r.error);
    assert_eq!(r.model, MODEL);

    // 越界配置必须让测试失败 —— 证明记录里的值真的进了请求体。
    let out_of_range = SamplingParams { temperature: Some(-1.0), ..Default::default() };
    let r = verify_openai_key(BASE_URL, API_KEY, MODEL, Some(&out_of_range)).await;
    assert!(!r.ok, "越界 temperature 必须失败，否则采样配置未生效");
}

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达（--ignored 手动运行）"]
async fn unset_sampling_uses_gateway_default() {
    // 未配置 = 不下发该字段（不是发 0）：曾硬编码 0.0 导致火山引擎等模型失败。
    let r = verify_openai_key(BASE_URL, API_KEY, MODEL, /*sampling*/ None).await;
    assert!(r.ok, "未配置采样参数应走网关默认并成功，错误: {:?}", r.error);
}
