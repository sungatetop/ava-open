//! `dingtalk_emotion` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn emotion_body_matches_official_payload() {
    // 固定请求体逐字段断言。
    assert_eq!(
        build_emotion_body("dingXX99", "msg_1", "cidABC=="),
        json!({
            "robotCode": "dingXX99",
            "openMsgId": "msg_1",
            "openConversationId": "cidABC==",
            "emotionType": 2,
            "emotionName": "🤔思考中",
            "textEmotion": {
                "emotionId": "2659900",
                "emotionName": "🤔思考中",
                "text": "🤔思考中",
                "backgroundId": "im_bg_1",
            },
        })
    );
}

#[tokio::test]
async fn reply_and_recall_skip_blank_ids() {
    // 空 msgId / conversationId：不发网络请求直接成功。
    let http = reqwest::Client::new();
    assert!(emotion_reply(&http, "t", "r", "", "cid").await.is_ok());
    assert!(emotion_reply(&http, "t", "r", "m", "").await.is_ok());
    assert!(emotion_recall(&http, "t", "r", "", "").await.is_ok());
}
