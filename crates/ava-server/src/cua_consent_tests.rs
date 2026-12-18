//! `cua_consent` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::fs;

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_cua_consent_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 未登录座位 → 公共分区（即数据根目录）。
fn public_of(root: &std::path::Path) -> UserPartition {
    UserPartition::public(root)
}

fn store(root: &std::path::Path) -> CuaConsentStore {
    CuaConsentStore::new(root, crate::seat::SeatSlot::new())
}

#[test]
fn always_consent_is_persisted() {
    // ADR-003 D1/D4：`always` 作用域落盘，新实例（重启）仍能读到。
    let root = tmp("always");
    let partition = public_of(&root);
    store(&root)
        .set_in(
            &partition,
            "c:/windows/system32/notepad.exe",
            ConsentDecision::Allow,
            ConsentScope::Always,
            "notepad",
            r"C:\Windows\System32\notepad.exe",
        )
        .unwrap();
    let reloaded = store(&root);
    assert_eq!(
        reloaded.decision_in(&partition, "c:/windows/system32/notepad.exe"),
        AppConsent::Allow
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn session_consent_is_not_persisted() {
    // `session` 作用域仅存内存：本实例生效，新实例（重启）回落到 Unset。
    let root = tmp("session");
    let partition = public_of(&root);
    let s = store(&root);
    s.set_in(
        &partition,
        "c:/apps/foo.exe",
        ConsentDecision::Deny,
        ConsentScope::Session,
        "foo",
        r"C:\apps\foo.exe",
    )
    .unwrap();
    assert_eq!(
        s.decision_in(&partition, "c:/apps/foo.exe"),
        AppConsent::Deny
    );
    assert!(!partition.cua_consents_file().exists());
    assert_eq!(
        store(&root).decision_in(&partition, "c:/apps/foo.exe"),
        AppConsent::Unset
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unknown_app_is_never_remembered() {
    // ADR-003 D3：`unknown` 恒为 Unset，且拒绝写入（每次都要重新审批）。
    let root = tmp("unknown");
    let partition = public_of(&root);
    let s = store(&root);
    let err = s
        .set_in(
            &partition,
            UNKNOWN_APP_KEY,
            ConsentDecision::Allow,
            ConsentScope::Always,
            "",
            "",
        )
        .unwrap_err();
    assert!(err.contains("unknown app"), "unexpected error: {err}");
    assert_eq!(
        s.decision_in(&partition, UNKNOWN_APP_KEY),
        AppConsent::Unset
    );
    assert!(s.list_in(&partition).is_empty());
    assert!(!partition.cua_consents_file().exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remove_revokes_consent() {
    // ADR-003 D9：撤销后立即失效，落盘文件同步清除该条。
    let root = tmp("remove");
    let partition = public_of(&root);
    let s = store(&root);
    s.set_in(
        &partition,
        "c:/apps/bar.exe",
        ConsentDecision::Allow,
        ConsentScope::Always,
        "bar",
        r"C:\apps\bar.exe",
    )
    .unwrap();
    s.remove_in(&partition, "c:/apps/bar.exe").unwrap();
    assert_eq!(
        s.decision_in(&partition, "c:/apps/bar.exe"),
        AppConsent::Unset
    );
    assert_eq!(
        store(&root).decision_in(&partition, "c:/apps/bar.exe"),
        AppConsent::Unset
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn clear_removes_all_entries() {
    // 清空须同时清除内存 `session` 记录与落盘 `always` 记录。
    let root = tmp("clear");
    let partition = public_of(&root);
    let s = store(&root);
    s.set_in(
        &partition,
        "c:/apps/a.exe",
        ConsentDecision::Allow,
        ConsentScope::Always,
        "a",
        r"C:\apps\a.exe",
    )
    .unwrap();
    s.set_in(
        &partition,
        "c:/apps/b.exe",
        ConsentDecision::Deny,
        ConsentScope::Session,
        "b",
        r"C:\apps\b.exe",
    )
    .unwrap();
    s.clear_in(&partition).unwrap();
    assert!(s.list_in(&partition).is_empty());
    assert!(store(&root).list_in(&partition).is_empty());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn list_is_sorted_by_app_key() {
    // 设置页展示顺序稳定：按 `app_key` 升序，session 记录同样列出。
    let root = tmp("list");
    let partition = public_of(&root);
    let s = store(&root);
    for key in ["c:/apps/z.exe", "c:/apps/a.exe"] {
        s.set_in(
            &partition,
            key,
            ConsentDecision::Allow,
            ConsentScope::Always,
            "",
            "",
        )
        .unwrap();
    }
    s.set_in(
        &partition,
        "c:/apps/m.exe",
        ConsentDecision::Deny,
        ConsentScope::Session,
        "",
        "",
    )
    .unwrap();
    let keys: Vec<String> = s
        .list_in(&partition)
        .into_iter()
        .map(|(key, _)| key)
        .collect();
    assert_eq!(
        keys,
        vec![
            "c:/apps/a.exe".to_string(),
            "c:/apps/m.exe".to_string(),
            "c:/apps/z.exe".to_string()
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn corrupt_file_degrades_to_empty() {
    // 损坏的落盘文件不得 panic，按空表处理（下次写入自然重建文件）。
    let root = tmp("corrupt");
    let partition = public_of(&root);
    fs::write(partition.cua_consents_file(), "{ not json").unwrap();
    let s = store(&root);
    assert!(s.list_in(&partition).is_empty());
    s.set_in(
        &partition,
        "c:/apps/c.exe",
        ConsentDecision::Allow,
        ConsentScope::Always,
        "c",
        r"C:\apps\c.exe",
    )
    .unwrap();
    assert_eq!(
        store(&root).decision_in(&partition, "c:/apps/c.exe"),
        AppConsent::Allow
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gate_for_reflects_the_bound_partition() {
    // 注入给 ava-computer 的闭包绑定分区：deny 记录经闭包查询可命中。
    let root = tmp("gate");
    let partition = public_of(&root);
    let s = store(&root);
    s.set_in(
        &partition,
        "c:/apps/gate.exe",
        ConsentDecision::Deny,
        ConsentScope::Session,
        "gate",
        r"C:\apps\gate.exe",
    )
    .unwrap();
    let gate = s.gate_for(&partition);
    assert_eq!(gate("c:/apps/gate.exe"), AppConsent::Deny);
    assert_eq!(gate("c:/apps/other.exe"), AppConsent::Unset);
    let _ = fs::remove_dir_all(&root);
}
