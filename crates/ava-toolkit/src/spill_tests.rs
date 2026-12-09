//! `spill` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::fs;
use std::path::PathBuf;

use super::*;

/// 每测试独立临时根（进程 id + 标签隔离），结束清理。
fn tmp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("ava_spill_{}_{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&root);
    root
}

fn request(session: &str, name: &str, content: &str) -> SaveTextSpill {
    SaveTextSpill {
        owner: SpillOwner { session_id: SessionId::new(session) },
        source: SpillSource::Tool {
            tool_name: "web_fetch".into(),
            call_id: "call-1".into(),
            label: "result".into(),
        },
        suggested_name: name.into(),
        content: content.into(),
    }
}

// ---------- sanitize_segment ----------

#[test]
fn sanitize_segment_folds_separators_and_keeps_safe_chars() {
    assert_eq!(sanitize_segment("web_fetch-result.txt"), "web_fetch-result.txt");
    // 路径分隔符与穿越段折叠为下划线，结果仍是单个安全段。
    assert_eq!(sanitize_segment("../../etc/passwd"), "etc_passwd");
    assert!(!sanitize_segment("a/b\\c").contains(['/', '\\']));
}

#[test]
fn sanitize_segment_falls_back_when_meaningless() {
    assert_eq!(sanitize_segment(""), "spill.txt");
    // 全点号（Windows 保留名形态）回退默认名。
    assert_eq!(sanitize_segment("..."), "spill.txt");
    assert_eq!(sanitize_segment("___"), "spill.txt");
}

#[test]
fn sanitize_segment_truncates_but_keeps_extension() {
    let long = format!("{}.txt", "a".repeat(100));
    let safe = sanitize_segment(&long);
    assert_eq!(safe.len(), 96);
    assert!(safe.ends_with(".txt"));
    // 无可保留扩展名时直接截断。
    assert_eq!(sanitize_segment(&"b".repeat(120)).len(), 96);
}

// ---------- SpillService ----------

#[test]
fn save_roundtrips_content_and_reports_bytes() {
    let root = tmp_root("roundtrip");
    let service = SpillService::new(&root);
    let req = request("sess-1", "web_fetch-result.txt", "full body \u{4e2d}\u{6587}");
    let r = service.save(&req).expect("save should succeed");
    assert_eq!(r.bytes, req.content.len());
    let path = PathBuf::from(r.locator.as_str());
    assert_eq!(fs::read_to_string(&path).unwrap(), req.content);
    // 落在 owner 目录内。
    assert_eq!(path.parent(), Some(root.join("sess-1").as_path()));
    assert!(r.retrieval_hint.contains("read it back"));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn save_never_escapes_owner_dir() {
    let root = tmp_root("escape");
    let service = SpillService::new(&root);
    let req = request("sess-1", "../../evil.txt", "x");
    let r = service.save(&req).expect("save should succeed");
    let path = PathBuf::from(r.locator.as_str());
    // 建议名是提示不是路径：文件必须落在 owner 目录内。
    assert_eq!(path.parent(), Some(root.join("sess-1").as_path()));
    assert!(path.is_file());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn save_failure_degrades_to_none() {
    // root 指向一个已存在的文件：create_dir_all 必失败。
    let root = tmp_root("failure");
    fs::write(&root, "i am a file").unwrap();
    let service = SpillService::new(&root);
    assert_eq!(service.save(&request("sess-1", "x.txt", "content")), None);
    let _ = fs::remove_file(&root);
}

#[test]
fn save_overwrites_same_name_idempotently() {
    let root = tmp_root("overwrite");
    let service = SpillService::new(&root);
    let mut req = request("sess-1", "bash-output.txt", "first");
    service.save(&req).expect("first save");
    req.content = "second".into();
    let r = service.save(&req).expect("second save");
    let path = PathBuf::from(r.locator.as_str());
    assert_eq!(fs::read_to_string(&path).unwrap(), "second");
    assert_eq!(r.bytes, "second".len());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remove_owner_deletes_whole_directory() {
    let root = tmp_root("remove");
    let service = SpillService::new(&root);
    service.save(&request("sess-1", "a.txt", "a")).expect("save a");
    service.save(&request("sess-1", "b.txt", "b")).expect("save b");
    service.save(&request("sess-2", "c.txt", "c")).expect("save c");
    let owner = SpillOwner { session_id: SessionId::new("sess-1") };
    service.remove_owner(&owner);
    assert!(!root.join("sess-1").exists());
    // 其他会话不受影响。
    assert!(root.join("sess-2").is_dir());
    let _ = fs::remove_dir_all(&root);
}

// ---------- format_spill_notice ----------

#[test]
fn spill_notice_formats_exact_omission_with_images() {
    let r = SpillRef {
        locator: SpillLocator("C:\\data\\sess-1\\result.txt".into()),
        bytes: 4096,
        retrieval_hint: "Read the file to recover.".into(),
    };
    let notice = format_spill_notice(Omitted::Exact(1200), 2, &r);
    assert_eq!(
        notice,
        "(Omitted 1200 bytes. Omitted 2 images. Full formatted result stored at: \
         C:\\data\\sess-1\\result.txt. Read the file to recover.)"
    );
}

#[test]
fn spill_notice_without_omission_or_images() {
    let r = SpillRef {
        locator: SpillLocator("/tmp/sess/result.txt".into()),
        bytes: 10,
        retrieval_hint: "hint".into(),
    };
    assert_eq!(
        format_spill_notice(Omitted::None, 0, &r),
        "( Full formatted result stored at: /tmp/sess/result.txt. hint)"
    );
    assert_eq!(
        format_spill_notice(Omitted::Unknown, 0, &r),
        "(More bytes were omitted. Full formatted result stored at: /tmp/sess/result.txt. hint)"
    );
}
