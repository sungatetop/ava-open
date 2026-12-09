//! `app_settings` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;
use std::fs;

fn tmp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_app_settings_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[serial]
fn partitions_are_isolated_and_never_write_public_root() {
    let root = tmp("partition_isolation");
    let alice = UserPartition::for_user(&root, "11111111-1111-4111-8111-111111111111").unwrap();
    let bob = UserPartition::for_user(&root, "22222222-2222-4222-8222-222222222222").unwrap();
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());

    s.update_section_in(&alice, "devenv", &json!({ "shell": "cmd" }))
        .unwrap();
    s.update_section_in(&bob, "devenv", &json!({ "shell": "pwsh" }))
        .unwrap();

    // 两个分区互不可见，公共根（匿名分区）仍是默认值。
    assert_eq!(s.all_in(&alice)["devenv"]["shell"], "cmd");
    assert_eq!(s.all_in(&bob)["devenv"]["shell"], "pwsh");
    assert_eq!(
        s.all_in(&UserPartition::public(&root))["devenv"]["shell"],
        "powershell"
    );
    // 写入只落各自分区文件，公共根文件完全未被创建。
    assert!(alice.app_settings_file().exists());
    assert!(bob.app_settings_file().exists());
    assert!(!root.join("app-settings.json").exists());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn user_partition_falls_back_to_public_then_writes_own_file() {
    let root = tmp("partition_legacy");
    // 升级前写入的机器级设置（公共根）。
    fs::write(
        root.join("app-settings.json"),
        json!({ "devenv": { "shell": "cmd" } }).to_string(),
    )
    .unwrap();
    let user = UserPartition::for_user(&root, "33333333-3333-4333-8333-333333333333").unwrap();
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());

    // 首读：用户分区无文件 → 回退公共根遗留内容。
    assert_eq!(s.all_in(&user)["devenv"]["shell"], "cmd");
    assert!(!user.app_settings_file().exists());

    // 写入：落用户分区文件，公共根保持原样。
    s.update_section_in(&user, "devenv", &json!({ "shell": "pwsh" }))
        .unwrap();
    assert_eq!(s.all_in(&user)["devenv"]["shell"], "pwsh");
    assert!(user.app_settings_file().exists());
    let legacy: Value =
        serde_json::from_str(&fs::read_to_string(root.join("app-settings.json")).unwrap()).unwrap();
    assert_eq!(legacy["devenv"]["shell"], "cmd");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn defaults_to_builtin() {
    let root = tmp("default");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let all = s.all();
    assert_eq!(all["permission"]["require_command_approval"], true);
    assert_eq!(all["devenv"]["shell"], "powershell");
    assert_eq!(all["square"]["registry_url"], "http://127.0.0.1:12340");
    assert_eq!(all["square"]["enabled"], false);
    assert_eq!(all["browser"]["enabled"], true);
    assert_eq!(all["sandbox"]["network_mode"], "none");
    assert_eq!(all["sandbox"]["blocked_domains"], json!([]));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn update_and_persist() {
    let root = tmp("persist");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        let patch = json!({ "require_command_approval": false, "shell": "cmd" });
        s.update_section("permission", &patch).unwrap();
        s.update_section("devenv", &patch).unwrap();
        let all = s.all();
        assert_eq!(all["permission"]["require_command_approval"], false);
        assert_eq!(all["devenv"]["shell"], "cmd");
    }
    // 重新加载（新实例）从磁盘读取已持久化状态。
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let all2 = s2.all();
    assert_eq!(all2["permission"]["require_command_approval"], false);
    assert_eq!(all2["devenv"]["shell"], "cmd");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn permission_reviewer_patch_merges_nested_and_backfills() {
    let root = tmp("reviewer");
    // 模拟老配置：permission 缺少新增的 reviewer 键。
    fs::write(
        root.join("app-settings.json"),
        json!({ "permission": { "require_command_approval": true } }).to_string(),
    )
    .unwrap();
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert_eq!(
        s.permission()["reviewer"]["enabled"],
        true,
        "缺键按默认值补齐"
    );
    // 只改 enabled，其余 reviewer 字段须保留（子对象按键合并）。
    let updated = s
        .update_section("permission", &json!({ "reviewer": { "enabled": false } }))
        .unwrap();
    assert_eq!(updated["reviewer"]["enabled"], false);
    assert_eq!(updated["reviewer"]["timeout_ms"], 30000);
    assert_eq!(updated["reviewer"]["intent_messages"], 6);
    assert_eq!(
        updated["require_command_approval"], true,
        "同级其他键不受影响"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn unknown_section_errors() {
    let root = tmp("unknown");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s.update_section("nope", &json!({})).is_err());
    let _ = fs::remove_dir_all(&root);
}

// ---- 认证权威源 / 企业连接（square 唯一账号权威，方案 5.6.1）----

#[test]
#[serial]
fn auth_defaults_to_local_authority() {
    let root = tmp("auth_default");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert_eq!(s.auth_authority(), "local");
    assert_eq!(s.all()["auth"]["authority"], "local");
    let _ = fs::remove_dir_all(&root);
}

/// 设置接口拒收 square.registry_url（唯一写入点是企业连接动作）；
/// 其他键照常可改。
#[test]
#[serial]
fn square_patch_rejects_registry_url() {
    let root = tmp("square_patch");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let err = s
        .update_section(
            "square",
            &json!({ "registry_url": "https://evil.acme.com" }),
        )
        .unwrap_err();
    assert!(err.contains("registry_url"));
    assert_eq!(
        s.all()["square"]["registry_url"],
        "http://127.0.0.1:12340",
        "被拒收的键不得写入"
    );
    // 其余键不受影响。
    s.update_section("square", &json!({ "instance_name": "acme" }))
        .unwrap();
    assert_eq!(s.all()["square"]["instance_name"], "acme");
    let _ = fs::remove_dir_all(&root);
}

/// 企业连接落盘：写 registry_url + enabled + authority=square，重载后仍在；
/// saved_square_registry_url 只看配置不要求 enabled 之外的条件。
#[test]
#[serial]
fn connect_enterprise_persists_authority_and_registry() {
    let root = tmp("connect_enterprise");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        s.connect_enterprise("https://square.acme.com").unwrap();
        assert_eq!(s.auth_authority(), "square");
        assert_eq!(
            s.saved_square_registry_url().as_deref(),
            Some("https://square.acme.com")
        );
        assert_eq!(s.all()["square"]["enabled"], true);
    }
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert_eq!(s2.auth_authority(), "square");
    assert_eq!(
        s2.saved_square_registry_url().as_deref(),
        Some("https://square.acme.com")
    );
    let _ = fs::remove_dir_all(&root);
}

/// 本地登录权威源回落：企业连接后 `reset_authority_to_local` 切回 local，
/// `square.*` 配置（registry_url / enabled）保留，重载后仍成立。
#[test]
#[serial]
fn reset_authority_to_local_keeps_square_config() {
    let root = tmp("authority_reset");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        s.connect_enterprise("https://square.acme.com").unwrap();
        s.reset_authority_to_local().unwrap();
        assert_eq!(s.auth_authority(), "local");
        assert_eq!(
            s.saved_square_registry_url().as_deref(),
            Some("https://square.acme.com")
        );
        assert_eq!(s.all()["square"]["enabled"], true);
    }
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert_eq!(s2.auth_authority(), "local");
    assert_eq!(
        s2.saved_square_registry_url().as_deref(),
        Some("https://square.acme.com")
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn telemetry_defaults_and_persist() {
    let root = tmp("telemetry");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        assert_eq!(s.all()["telemetry"]["enabled"], false);
        assert_eq!(s.all()["telemetry"]["sample_ratio"], 1.0);
        s.update_section(
            "telemetry",
            &json!({ "enabled": true, "otlp_endpoint": "http://127.0.0.1:5080/api/default" }),
        )
        .unwrap();
    }
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let t = s2.all()["telemetry"].clone();
    assert_eq!(t["enabled"], true);
    assert_eq!(t["otlp_endpoint"], "http://127.0.0.1:5080/api/default");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn telemetry_patch_validation() {
    let root = tmp("telemetry_validate");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s
        .update_section("telemetry", &json!({ "otlp_endpoint": "ftp://x" }))
        .is_err());
    assert!(s
        .update_section("telemetry", &json!({ "sample_ratio": 1.5 }))
        .is_err());
    assert!(s
        .update_section(
            "telemetry",
            &json!({ "otlp_headers": { "Authorization": "x" } })
        )
        .is_err());
    assert!(s
        .update_section("telemetry", &json!({ "otlp_headers": { "X-Custom": 1 } }))
        .is_err());
    assert!(s
        .update_section("telemetry", &json!({ "otlp_endpoint": "" }))
        .is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn telemetry_config_reader() {
    let root = tmp("telemetry_reader");
    // 缺省（关闭且无端点）→ None。
    assert!(telemetry_config(&root).is_none());
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        s.update_section(
            "telemetry",
            &json!({ "enabled": true, "otlp_endpoint": "http://oo:5080/api/default",
                     "otlp_headers": { "x-b": "2", "x-a": "1" }, "sample_ratio": 0.5 }),
        )
        .unwrap();
    }
    let cfg = telemetry_config(&root).expect("enabled 分节应返回 Some");
    assert!(cfg.enabled);
    assert_eq!(cfg.otlp_endpoint, "http://oo:5080/api/default");
    assert_eq!(cfg.sample_ratio, Some(0.5));
    // headers 按键名排序，便于稳定合并。
    assert_eq!(
        cfg.otlp_headers,
        vec![
            ("x-a".to_string(), "1".to_string()),
            ("x-b".to_string(), "2".to_string())
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn sandbox_defaults_and_persist() {
    let root = tmp("sandbox");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        assert_eq!(s.all()["sandbox"]["network_mode"], "none");
        s.update_section("sandbox", &json!({ "network_mode": "isolated" }))
            .unwrap();
        assert_eq!(s.all()["sandbox"]["network_mode"], "isolated");
    }
    // 重新加载后仍持久化，且未 patch 的键保持默认。
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let sandbox = s2.all()["sandbox"].clone();
    assert_eq!(sandbox["network_mode"], "isolated");
    assert_eq!(sandbox["blocked_domains"], json!([]));
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn sandbox_patch_validation() {
    let root = tmp("sandbox_validate");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s
        .update_section("sandbox", &json!({ "network_mode": "bogus" }))
        .is_err());
    assert!(s
        .update_section("sandbox", &json!({ "network_mode": 1 }))
        .is_err());
    assert!(s
        .update_section("sandbox", &json!({ "blocked_domains": ["a.com"] }))
        .is_ok());
    assert!(s
        .update_section("sandbox", &json!({ "blocked_domains": [1] }))
        .is_err());
    assert!(s
        .update_section("sandbox", &json!({ "blocked_domains": [" "] }))
        .is_err());
    assert!(s
        .update_section("sandbox", &json!({ "network_mode": "none" }))
        .is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn comfy_defaults_and_persist() {
    let root = tmp("comfy");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        assert_eq!(s.all()["comfy"]["enabled"], false);
        assert_eq!(s.all()["comfy"]["base_url"], "http://127.0.0.1:8188");
        s.update_section(
            "comfy",
            &json!({ "enabled": true, "base_url": "http://192.168.1.10:8188" }),
        )
        .unwrap();
    }
    // 重新加载后仍持久化。
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let comfy = s2.all()["comfy"].clone();
    assert_eq!(comfy["enabled"], true);
    assert_eq!(comfy["base_url"], "http://192.168.1.10:8188");
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn comfy_patch_validation() {
    let root = tmp("comfy_validate");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(s
        .update_section("comfy", &json!({ "base_url": "ftp://x" }))
        .is_err());
    assert!(s
        .update_section("comfy", &json!({ "base_url": 1 }))
        .is_err());
    assert!(s
        .update_section("comfy", &json!({ "base_url": "" }))
        .is_ok());
    assert!(s
        .update_section("comfy", &json!({ "base_url": "http://ok:8188" }))
        .is_ok());
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn tts_defaults_and_persist() {
    let root = tmp("tts");
    {
        let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
        assert_eq!(s.all()["tts"]["enabled"], false);
        assert_eq!(s.all()["tts"]["engine"], "cloud-dashscope");
        assert_eq!(s.all()["tts"]["model"], "cosyvoice-v3-flash");
        assert_eq!(s.all()["tts"]["voice"], "longanyang");
        assert_eq!(s.all()["tts"]["speed"], 1.0);
        s.update_section(
            "tts",
            &json!({ "enabled": true, "voice": "longxiaochun", "speed": 1.5 }),
        )
        .unwrap();
    }
    // 重新加载后仍持久化。
    let s2 = AppSettings::new(&root, crate::seat::SeatSlot::new());
    let tts = s2.all()["tts"].clone();
    assert_eq!(tts["enabled"], true);
    assert_eq!(tts["voice"], "longxiaochun");
    assert_eq!(tts["speed"], 1.5);
    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn tts_patch_validation() {
    let root = tmp("tts_validate");
    let s = AppSettings::new(&root, crate::seat::SeatSlot::new());
    assert!(
        s.update_section("tts", &json!({ "speed": 3.0 })).is_err(),
        "speed 上限 2.0"
    );
    assert!(
        s.update_section("tts", &json!({ "speed": 0.1 })).is_err(),
        "speed 下限 0.5"
    );
    assert!(s
        .update_section("tts", &json!({ "speed": "fast" }))
        .is_err());
    assert!(
        s.update_section("tts", &json!({ "model": "  " })).is_err(),
        "空白 model 拒绝"
    );
    assert!(
        s.update_section("tts", &json!({ "engine": "" })).is_err(),
        "空 engine 拒绝"
    );
    assert!(s
        .update_section("tts", &json!({ "speed": 2.0, "voice": "v1" }))
        .is_ok());
    let _ = fs::remove_dir_all(&root);
}
