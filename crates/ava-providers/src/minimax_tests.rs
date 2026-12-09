//! `minimax` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// 真实 API 冒烟：`$env:MINIMAX_API_KEY="sk-..." ; cargo test -p ava-providers
/// minimax::tests::real_models_sync -- --ignored --nocapture`
#[tokio::test]
#[ignore = "真实 API 冒烟：需 MINIMAX_API_KEY 环境变量"]
async fn real_models_sync() {
    let key = std::env::var("MINIMAX_API_KEY").expect("需要设置 MINIMAX_API_KEY");
    let source = MiniMaxModelSource::new(
        "minimax".into(),
        "https://api.minimaxi.com/v1".into(),
        Some(key),
    );
    let models = source.list_models().await;
    println!("[sync] total models: {}", models.len());
    // 文本模型（/v1/models，≥8）+ 官方创作模型（MINIMAX_CREATIVE.len()）。
    assert!(
        models.len() >= 8 + MINIMAX_CREATIVE.len(),
        "期望至少 {} 条，实际 {}",
        8 + MINIMAX_CREATIVE.len(),
        models.len()
    );
    for m in &models {
        println!("[sync] {} kind={:?} tags={:?}", m.model_id, m.kind, m.tags);
    }
    // 创作模型应正确归一化 tags 与模态。
    let h3 = models.iter().find(|m| m.model_id == "MiniMax-H3").unwrap();
    assert_eq!(h3.kind, ModelKind::VideoGeneration);
    assert_eq!(h3.tags, vec!["VG".to_string()]);
    assert_eq!(h3.input_modalities, vec!["Text", "Image", "Video", "Audio"]);
    assert_eq!(h3.output_modalities, vec!["Video"]);
}

/// 创作模型常量表：kind/tags/模态 与官方能力一致（无兜底，纯声明校验）。
#[test]
fn creative_entries_are_wellformed() {
    for (model_id, _name, kind, tags, req_mod, resp_mod) in MINIMAX_CREATIVE {
        assert_eq!(tags.len(), 1, "{model_id} 应恰有一个能力标签");
        assert!(!req_mod.is_empty(), "{model_id} 缺少输入模态");
        assert!(!resp_mod.is_empty(), "{model_id} 缺少输出模态");
        assert!(matches!(
            kind,
            ModelKind::VideoGeneration | ModelKind::ImageGeneration | ModelKind::Tts
        ), "{model_id} 的 kind 不在创作集合内");
    }
}
