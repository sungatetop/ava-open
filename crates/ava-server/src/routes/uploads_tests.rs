//! `uploads` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use axum::http::StatusCode;
use serial_test::serial;

#[test]
#[serial]
fn sanitize_keeps_basename() {
    assert_eq!(
        sanitize_name(r"C:\Users\test\Pictures\R-C.jpg").expect("windows path"),
        "R-C.jpg"
    );
    assert_eq!(sanitize_name("/tmp/a/b.png").expect("unix path"), "b.png");
}

#[test]
#[serial]
fn sanitize_rejects_empty_and_traversal() {
    for bad in ["", "  ", ".", "..", "../..", "\\\\..\\.."] {
        let err = sanitize_name(bad).expect_err("should reject");
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }
}

#[test]
#[serial]
fn sanitize_strips_control_chars_and_caps_length() {
    assert_eq!(
        sanitize_name("a\u{0}b.png").expect("control chars"),
        "ab.png"
    );
    let long = "x".repeat(200);
    assert_eq!(
        sanitize_name(&long).expect("long name").chars().count(),
        120
    );
}

#[test]
#[serial]
fn uploads_data_dir_under_data_root() {
    // 统一落点：数据根目录（AVA_HOME 或 ~/.ava-ai）下的 uploads/。
    let dir = uploads_data_dir();
    assert_eq!(dir, ava_server::utils::paths::data_dir().join("uploads"));
}

#[test]
#[serial]
fn persist_upload_copies_from_src_path_without_body() {
    // 文档类直传：仅告知本地路径，服务端复制进上传目录，body 可为空；保留原始文件名。
    // src 放子目录模拟用户原始位置（与落点不同目录，不构成同名冲突）。
    let dir = std::env::temp_dir().join(format!("ava_uploads_src_{}", std::process::id()));
    let src = dir.join("src").join("S4-1.docx");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(&src, b"docx-bytes").unwrap();
    let (dest, size) =
        persist_upload(&dir, "S4-1.docx", Some(&src.to_string_lossy()), b"").expect("src copy");
    assert_eq!(size, b"docx-bytes".len() as u64);
    assert_eq!(std::fs::read(&dest).unwrap(), b"docx-bytes");
    assert_eq!(dest.file_name().unwrap().to_string_lossy(), "S4-1.docx");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn persist_upload_suffixes_duplicate_names() {
    // 同名上传不覆盖既有文件：追加 -1 序号（无 uuid 前缀）。
    let dir = std::env::temp_dir().join(format!("ava_uploads_dup_{}", std::process::id()));
    let (first, _) = persist_upload(&dir, "a.txt", None, b"one").expect("first");
    let (second, _) = persist_upload(&dir, "a.txt", None, b"two").expect("second");
    assert_eq!(first.file_name().unwrap().to_string_lossy(), "a.txt");
    assert_eq!(second.file_name().unwrap().to_string_lossy(), "a-1.txt");
    assert_eq!(std::fs::read(&second).unwrap(), b"two");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn persist_upload_rejects_missing_src() {
    let dir = std::env::temp_dir().join(format!("ava_uploads_bad_{}", std::process::id()));
    // src 路径不存在：400 报错。
    let missing = dir.join("nope.txt");
    let err = persist_upload(&dir, "nope.txt", Some(&missing.to_string_lossy()), b"").unwrap_err();
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert!(err.1.contains("source file not found"), "意外错误: {err:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
