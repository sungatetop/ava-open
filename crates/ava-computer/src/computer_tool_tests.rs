//! `computer_tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn finalize_result_passes_image_block_through() {
    // 截图结果为标准图片块：顶层直出（含 saved_to 等附加字段不阻断识别），
    // 引擎提取多模态输入、前端 detectMedia 内联渲染。
    let block = json!({
        "type": "image",
        "source": { "type": "base64", "media_type": "image/jpeg", "data": "AAAA" },
        "width": 1920,
        "height": 1080,
        "saved_to": "C:/cache/ava/screens/screenshot_20260910.jpg",
    });
    assert_eq!(ComputerTool::finalize_result(block.clone()), block);
}

#[test]
fn finalize_result_wraps_domain_payload() {
    // 非媒体动作结果保留 {ok, data} 信封（历史形态）。
    assert_eq!(
        ComputerTool::finalize_result(json!({ "message": "Left click performed" })),
        json!({ "ok": true, "data": { "message": "Left click performed" } })
    );
}
