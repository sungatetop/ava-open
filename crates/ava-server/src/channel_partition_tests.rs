//! `channel_partition` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。
//!
//! 分区来源为座位槽（[`SeatSlot`]），不依赖进程级 `current_user`：每个用例
//! 持有独立槽并显式绑定/解绑座位，彼此隔离、无需串行。

use std::sync::Arc;

use super::{PartitionBindings, PartitionConfig, CHANNELS_BINDING_FILE, CHANNELS_CONFIG_FILE};
use crate::seat::{SeatOwner, SeatSlot};
use ava_channel::adapter::ChannelConfig as ChannelConfigFile;
use ava_channel::adapter::WechatConfig;

/// 把座位槽绑定到 `uid`（换座：旧座失效）。
fn bind_uid(slot: &SeatSlot, root: &std::path::Path, uid: &str) {
    let owner = SeatOwner::new(root, uid).expect("座位构造应成功");
    assert!(slot.bind(Some(owner)), "换座应返回变更");
}

fn temp_root(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ava_channel_partition_{tag}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// 配置按用户分区隔离：A 写入的 wechat 配置对 B 不可见，切回 A 后恢复，
/// 且落盘分别位于各自分区目录（公共根不产生文件）。
#[test]
fn partition_config_isolated_between_users() {
    let root = temp_root("cfg");
    let slot = SeatSlot::new();
    bind_uid(&slot, &root, "uid-cfg-a");

    let mut cfg = PartitionConfig::new(&root, Arc::clone(&slot));
    assert!(cfg.path().starts_with(root.join("users").join("uid-cfg-a")));
    cfg.config.wechat = Some(WechatConfig {
        is_enabled: true,
        token: None,
        base_url: None,
        ilink_user_id: None,
    });
    let json = serde_json::to_string_pretty(&cfg.config).unwrap();
    std::fs::create_dir_all(cfg.path().parent().unwrap()).unwrap();
    std::fs::write(cfg.path(), json).unwrap();

    // 切到 B：分区变化 → 重载 → B 分区无配置。
    bind_uid(&slot, &root, "uid-cfg-b");
    assert!(cfg.ensure_partition());
    assert!(cfg.config.wechat.is_none());
    assert!(cfg.path().starts_with(root.join("users").join("uid-cfg-b")));

    // 切回 A：配置恢复。
    bind_uid(&slot, &root, "uid-cfg-a");
    assert!(cfg.ensure_partition());
    assert!(cfg.config.wechat.as_ref().is_some_and(|w| w.is_enabled));

    // 登出：回退公共根（构造早于登录语义）。
    assert!(slot.bind(None));
    assert!(cfg.ensure_partition());
    assert!(cfg.path() == root.join(CHANNELS_CONFIG_FILE));

    let _ = std::fs::remove_dir_all(&root);
}

/// 绑定按用户分区隔离：A 建立的绑定对 B 不可见，切回 A 后恢复。
#[test]
fn partition_bindings_isolated_between_users() {
    let root = temp_root("bind");
    let slot = SeatSlot::new();
    bind_uid(&slot, &root, "uid-bind-a");

    let mut bindings = PartitionBindings::new(&root, Arc::clone(&slot));
    assert!(bindings
        .path()
        .starts_with(root.join("users").join("uid-bind-a")));
    bindings.bind("wechat:default:conv_1", "sess_a");

    // 切到 B：同键未绑定（B 可绑定自己的会话，互不干扰）。
    bind_uid(&slot, &root, "uid-bind-b");
    assert!(bindings.get("wechat:default:conv_1").is_none());
    bindings.bind("wechat:default:conv_1", "sess_b");

    // 切回 A：仍指向 A 的会话。
    bind_uid(&slot, &root, "uid-bind-a");
    assert!(bindings.ensure_partition());
    assert_eq!(
        bindings.get("wechat:default:conv_1").as_deref(),
        Some("sess_a")
    );
    assert_eq!(
        bindings.key_for_session("sess_a").as_deref(),
        Some("wechat:default:conv_1")
    );

    // 分区落盘文件存在。
    assert!(root
        .join("users")
        .join("uid-bind-a")
        .join(CHANNELS_BINDING_FILE)
        .exists());
    assert!(root
        .join("users")
        .join("uid-bind-b")
        .join(CHANNELS_BINDING_FILE)
        .exists());

    let _ = std::fs::remove_dir_all(&root);
}

/// 未登录构造 + 登录后 ensure：公共根遗留配置不迁移进分区（登录用户从空配置起步）。
#[test]
fn partition_config_starts_empty_after_login() {
    let root = temp_root("legacy");

    // 公共根遗留一份全局配置（旧版全局 channels.json 形态）。
    let legacy = ChannelConfigFile {
        wechat: Some(WechatConfig {
            is_enabled: true,
            token: None,
            base_url: None,
            ilink_user_id: None,
        }),
        ..ChannelConfigFile::default()
    };
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join(CHANNELS_CONFIG_FILE),
        serde_json::to_string_pretty(&legacy).unwrap(),
    )
    .unwrap();

    // 未登录构造：读到公共根遗留配置（回退语义）。
    let slot = SeatSlot::new();
    let mut cfg = PartitionConfig::new(&root, Arc::clone(&slot));
    assert!(cfg.path() == root.join(CHANNELS_CONFIG_FILE));
    assert!(cfg.config.wechat.is_some());

    // 登录后 ensure：切换到用户分区，从空配置起步（遗留全局配置不自动迁移，
    // 需用户自行重新接入渠道，避免把他人连接复制给所有账号）。
    bind_uid(&slot, &root, "uid-legacy-a");
    assert!(cfg.ensure_partition());
    assert!(cfg
        .path()
        .starts_with(root.join("users").join("uid-legacy-a")));
    assert!(cfg.config.wechat.is_none());

    let _ = std::fs::remove_dir_all(&root);
}
