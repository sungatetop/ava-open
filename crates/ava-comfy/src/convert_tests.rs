//! `convert` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;
use std::fs;

fn temp_dir(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("ava_comfy_convert_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn detects_ui_vs_api() {
    assert_eq!(
        detect_format(&json!({"nodes": [], "links": []})),
        WorkflowFormat::Ui
    );
    assert_eq!(
        detect_format(&json!({"1": {"class_type": "SaveImage", "inputs": {}}})),
        WorkflowFormat::Api
    );
}

#[test]
fn sanitize_name_rejects_escape() {
    assert!(sanitize_model_name("../evil").is_err());
    assert!(sanitize_model_name("a\\b").is_err());
    assert!(sanitize_model_name("  ").is_err());
    assert_eq!(sanitize_model_name("demo.json").unwrap(), "demo");
    assert_eq!(sanitize_model_name(" demo ").unwrap(), "demo");
}

#[test]
fn import_rejects_ui_format() {
    let dir = temp_dir("reject");
    let err = import_workflow(&dir, "x", &json!({"nodes": [], "links": []})).unwrap_err();
    assert!(matches!(err, ComfyError::InvalidWorkflow(_)));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn import_sanitizes_api_keys_and_writes_file() {
    let dir = temp_dir("sanitize");
    let content = json!({
        "1": {"class_type": "LLMNode", "inputs": {"api_key": "sk-secret", "prompt": "hi"}},
        "2": {"class_type": "SaveImage", "inputs": {"api_key": ""}}
    });
    let report = import_workflow(&dir, "demo", &content).unwrap();
    assert_eq!(report.warnings.len(), 1);
    assert!(report.path.is_file());
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(&report.path).unwrap()).unwrap();
    assert_eq!(saved["1"]["inputs"]["api_key"], json!(""));
    assert_eq!(saved["1"]["inputs"]["prompt"], json!("hi"));
    let _ = fs::remove_dir_all(&dir);
}
