//! `minimax` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn v2_model_detection() {
    assert!(is_v2_model("MiniMax-H3"));
    assert!(is_v2_model("minimax-h3"));
    assert!(!is_v2_model("MiniMax-Hailuo-2.3"));
    assert!(!is_v2_model("MiniMax-Hailuo-02"));
}

#[test]
fn parse_model_id_strips_provider_prefix() {
    assert_eq!(
        MiniMaxProvider::parse_model_id(
            Some("minimax:MiniMax-H3"),
            CreativeTaskType::TextToVideo
        ),
        "MiniMax-H3"
    );
    assert_eq!(
        MiniMaxProvider::parse_model_id(Some("MiniMax-H3"), CreativeTaskType::TextToVideo),
        "MiniMax-H3"
    );
    assert_eq!(
        MiniMaxProvider::parse_model_id(None, CreativeTaskType::TextToVideo),
        "MiniMax-Hailuo-2.3"
    );
}
