//! `group_tools` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{attachment_kind, attachment_meta};
use serde_json::json;

/// 图片扩展名 → `image`（大小写不敏感）。
#[test]
fn attachment_kind_maps_image_extensions() {
    assert_eq!(attachment_kind("photo.png"), "image");
    assert_eq!(attachment_kind("report.JPG"), "image");
    assert_eq!(attachment_kind("icon.svg"), "image");
}

/// 其余扩展名 / 无扩展名 → `file`。
#[test]
fn attachment_kind_defaults_to_file() {
    assert_eq!(attachment_kind("notes.txt"), "file");
    assert_eq!(attachment_kind("archive.tar.gz"), "file");
    assert_eq!(attachment_kind("noext"), "file");
}

/// 附件元数据与 square team 端 `attachments` 元素同构（前端可直接渲染）。
#[test]
fn attachment_meta_matches_square_team_shape() {
    assert_eq!(
        attachment_meta("groups/g-1/report.png", "report.png", 1024),
        json!({
            "path": "groups/g-1/report.png",
            "name": "report.png",
            "size": 1024,
            "kind": "image"
        })
    );
}
