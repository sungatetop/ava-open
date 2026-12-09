//! 冒烟测试：使用 OpenAI 兼容端点做一次真实请求（非流式 + 流式）。
//!
//! 运行（显式传入配置，不读环境变量）：
//! ```text
//! cargo run --example smoke -- \
//!   "http://127.0.0.1/v1" \
//!   "sk-redacted-for-open-source" \
//!   "Qwen/Qwen3.5-122B-A10B"
//! ```

use ava_providers::openai_compat::{OpenAiClient, OpenAiConfig};
use ava_providers::types::{InputMessage, MessageRequest};
use ava_providers::Provider;
use futures_util::StreamExt;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [base_url, api_key, model] = args.as_slice() else {
        eprintln!("usage: smoke <base_url> <api_key> <model>");
        std::process::exit(2);
    };
    let base_url = base_url.clone();
    let api_key = api_key.clone();
    let model = model.clone();

    let client = OpenAiClient::new(OpenAiConfig::new(base_url, Some(api_key)));
    let request = MessageRequest {
        model: model.clone(),
        max_tokens: 128,
        messages: vec![InputMessage::user_text("请用一句话介绍你自己。")],
        temperature: Some(0.3),
        ..Default::default()
    };

    // 1) 非流式
    match client.send_message(&request, /*on_retry*/ None).await {
        Ok(resp) => {
            println!("== 非流式 ==");
            println!("stop_reason: {:?}", resp.stop_reason);
            println!("text: {}", resp.text());
            println!(
                "usage: input={} output={} cache_read={} cache_write={}",
                resp.usage.input_tokens,
                resp.usage.output_tokens,
                resp.usage.cache_read,
                resp.usage.cache_write
            );
            println!("capabilities: {:?}", client.capabilities(&model));
        }
        Err(e) => {
            eprintln!("非流式失败: {e}");
            std::process::exit(1);
        }
    }

    // 2) 流式
    match client.stream_message(&request, /*on_retry*/ None).await {
        Ok(mut stream) => {
            println!("== 流式 ==");
            let mut text = String::new();
            while let Some(event) = stream.next().await {
                match event {
                    Ok(ava_providers::types::StreamEvent::ContentBlockDelta {
                        delta: ava_providers::types::ContentBlockDelta::TextDelta { text: t },
                        ..
                    }) => text.push_str(&t),
                    Ok(ava_providers::types::StreamEvent::MessageStop) => {
                        println!("[message_stop]");
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("流式事件错误: {e}"),
                }
            }
            println!("流式文本: {text}");
        }
        Err(e) => {
            eprintln!("流式失败: {e}");
            std::process::exit(1);
        }
    }
}
