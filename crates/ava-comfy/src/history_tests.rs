//! `history` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serde_json::json;

fn success_entry() -> Value {
    json!({
        "status": {"status_str": "success", "completed": true, "messages": [["execution_success", {}]]},
        "outputs": {
            "6": {"images": [{"filename": "a_00001_.png", "subfolder": "", "type": "output"}]},
            "9": {"gifs": [{"filename": "v_00001.gif", "subfolder": "sub", "type": "output"}]}
        }
    })
}

fn error_entry() -> Value {
    json!({
        "status": {
            "status_str": "error",
            "completed": false,
            "messages": [["execution_error", {"node_type": "LoadImage", "exception_message": "not a png"}]]
        },
        "outputs": {}
    })
}

#[test]
fn terminal_detection() {
    assert_eq!(
        terminal_status(&success_entry()),
        Some(TerminalStatus::Success)
    );
    assert_eq!(terminal_status(&error_entry()), Some(TerminalStatus::Error));
    assert_eq!(
        terminal_status(&json!({"status": {"status_str": "running"}})),
        None
    );
    assert_eq!(terminal_status(&json!({})), None);
}

#[test]
fn error_extraction() {
    let failure = execution_error(&error_entry()).unwrap();
    assert_eq!(failure.node_type, "LoadImage");
    assert_eq!(failure.message, "not a png");
    assert_eq!(execution_error(&success_entry()), None);
}

#[test]
fn collect_all_output_kinds() {
    let files = collect_outputs(&success_entry());
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].kind, OutputKind::Image);
    assert_eq!(files[0].filename, "a_00001_.png");
    assert_eq!(files[1].kind, OutputKind::Video);
    assert_eq!(files[1].subfolder, "sub");
    assert_eq!(files[1].file_type, "output");
}

#[test]
fn audio_outputs_collected() {
    let entry = json!({"outputs": {"3": {"audio": [{"filename": "a.wav", "subfolder": "", "type": "output"}]}}});
    let files = collect_outputs(&entry);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].kind, OutputKind::Audio);
}

#[test]
fn save_video_mp4_under_images_key_is_video() {
    // 实测 0.37.4：SaveVideo 的 .mp4 记录在 images 键下，且伴随 animated 布尔项。
    let entry = json!({
        "outputs": {
            "92": {
                "images": [{"filename": "MiniMax_H3_00010_.mp4", "subfolder": "", "type": "output"}],
                "animated": [true]
            }
        }
    });
    let files = collect_outputs(&entry);
    assert_eq!(files.len(), 1, "布尔 animated 项应被跳过");
    assert_eq!(files[0].kind, OutputKind::Video);
    assert_eq!(files[0].filename, "MiniMax_H3_00010_.mp4");
}
