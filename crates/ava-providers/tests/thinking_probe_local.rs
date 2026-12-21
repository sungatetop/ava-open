//! 思考开关形态探测（ADR-002）真实 API 冒烟：local 供应商（vLLM / Qwen3.8-27B）。
//!
//! 实测该网关只认 `chat_template_kwargs.enable_thinking`，DeepSeek 与 Qwen 顶层字段
//! 均被忽略；因此 `probe_thinking_format` 必须判定出 `QwenChatTemplate`。
//!
//! 运行方式：`cargo test -p ava-providers --test thinking_probe_local -- --ignored --nocapture`

#![allow(clippy::unwrap_used, clippy::expect_used)]

use ava_providers::openai_compat::probe_thinking_format;
use ava_providers::ThinkingFormat;

const BASE_URL: &str = "http://127.0.0.1/v1";
const API_KEY: &str = "sk-redacted-for-open-source";
const MODEL: &str = "Qwen3.8-27B";

#[tokio::test]
#[ignore = "真实 API 冒烟：需 local 供应商可达"]
async fn probes_qwen_chat_template_on_local_gateway() {
    let started = std::time::Instant::now();
    let detected = probe_thinking_format(BASE_URL, API_KEY, MODEL, /*sampling*/ None).await;
    println!(
        "[思考形态探测] {detected:?}（{}ms）",
        started.elapsed().as_millis()
    );
    assert_eq!(
        detected,
        Some(ThinkingFormat::QwenChatTemplate),
        "local vLLM 只认 chat_template_kwargs，探测应返回 QwenChatTemplate"
    );
    assert!(
        started.elapsed().as_secs() < 30,
        "探测应在超时预算内完成（基线 + 至多 3 候选）"
    );
}
