//! 创作工具冒烟测试：验证 `CreativeTools` 生成的全部工具定义，
//! 以及 `CreativeGenTool::execute` 能自动解析任务默认配置（provider/model）。
//!
//! 运行：`cargo run -p ava-server --example creative_tools_smoke -- <api_key>`
//!
//! 说明：
//! - 使用真实阿里云 DashScope API（需要有效的 api_key）。
//! - 默认配置缺省时，`execute` 会回退到第一个已注册供应商；
//!   此处显式 `set_defaults` 验证"自动获取当前任务默认配置"逻辑。
//! - 仅对 `text_to_image` 做真实提交验证，其余仅校验工具定义与 schema。

use std::sync::Arc;

use ava_creative::{
    CreativeDefaultEntry, CreativeDefaults, CreativeManager, CreativeProviderConfig,
};
use ava_server::creative_tools::CreativeTools;

/// 构造一个指向真实阿里云 DashScope 的供应商配置。
fn aliyun_config(api_key: &str) -> CreativeProviderConfig {
    CreativeProviderConfig {
        id: "aliyun".to_string(),
        name: "阿里云 DashScope".to_string(),
        provider_type: "aliyun".to_string(),
        base_url: "https://dashscope.aliyuncs.com/api/v1".to_string(),
        api_key: api_key.to_string(),
        enabled: true,
    }
}

#[tokio::main]
async fn main() {
    let Some(api_key) = std::env::args().nth(1) else {
        eprintln!("usage: creative_tools_smoke <api_key>");
        std::process::exit(2);
    };

    // 用临时目录承载资产，避免污染真实数据。
    let tmp = std::env::temp_dir().join(format!("ava_creative_tools_smoke_{}", std::process::id()));
    let manager = Arc::new(CreativeManager::new(tmp.join("assets")));
    manager.upsert_config(aliyun_config(&api_key));

    // 设置任务默认配置：text_to_image -> aliyun/qwen-image-3.0。
    let mut defaults = CreativeDefaults::new();
    defaults.insert(
        "text_to_image".to_string(),
        CreativeDefaultEntry {
            provider: "aliyun".to_string(),
            model: "qwen-image-3.0".to_string(),
        },
    );
    manager.set_defaults(defaults);

    let tools = CreativeTools::new(Arc::clone(&manager));
    let tool_list = tools.tools();
    println!("== 工具定义校验 ==");
    println!("工具数量: {}", tool_list.len());
    for tool in &tool_list {
        let def = tool.definition();
        let props = def
            .input_schema
            .get("properties")
            .and_then(|p| p.as_object())
            .map(|m| m.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        println!(
            "[DEF] {} (risk={}) props={:?}",
            def.name,
            tool.metadata().risk_level,
            props
        );
        assert!(!def.name.is_empty(), "工具名不能为空");
        assert!(
            def.input_schema.get("properties").is_some(),
            "{} 缺少 properties",
            def.name
        );
    }

    // 找到 TextToImage 工具，验证 execute 自动解析默认配置（真实提交）。
    let Some(t2i) = tool_list
        .iter()
        .find(|t| t.definition().name == "TextToImage")
    else {
        eprintln!("[FAIL] 缺少 TextToImage 工具");
        std::process::exit(1);
    };
    println!("\n== 真实提交 TextToImage（自动解析默认配置）==");
    let args = serde_json::json!({
        "prompt": "一只可爱的橘猫坐在窗台上"
    });
    let call = ava_providers::types::ToolCall {
        id: "smoke".to_string(),
        name: t2i.definition().name,
        arguments: args,
    };
    match t2i
        .execute(
            &call,
            &tokio_util::sync::CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
    {
        Ok(result) => println!("[OK]   TextToImage -> {}", result.details),
        Err(e) => println!("[FAIL] TextToImage -> {}", e.message),
    }

    // 清理临时目录。
    let _ = std::fs::remove_dir_all(&tmp);
}
