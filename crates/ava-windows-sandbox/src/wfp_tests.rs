//! `wfp` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

/// WFP 会话级安装冒烟：需管理员权限 + 真实 WFP 引擎，默认跳过。
/// 运行：`AVA_WFP_SMOKE=1 cargo test -p ava-windows-sandbox --lib wfp`
#[test]
fn wfp_session_install_smoke() {
    if std::env::var("AVA_WFP_SMOKE").as_deref() != Ok("1") {
        eprintln!("skip: set AVA_WFP_SMOKE=1 to run WFP session smoke test");
        return;
    }
    let account = std::env::var("AVA_WFP_ACCOUNT").unwrap_or_else(|_| "SYSTEM".to_string());
    // SAFETY: 冒烟测试在管理员权限下运行；filter 套件为会话级，进程退出自动失效。
    let installed = unsafe { install_session_wfp_filters(&account) };
    match installed {
        Ok(n) => assert!(n > 0, "expected at least one filter installed, got {n}"),
        Err(err) => panic!("WFP session install failed: {err}"),
    }
}

/// filter 套件完整性（非 OS 依赖）。
#[test]
fn filter_specs_are_wellformed() {
    let specs = filter_specs();
    assert_eq!(specs.len(), 4);
    for spec in &specs {
        assert!(!spec.name.is_empty());
        assert!(!spec.description.is_empty());
        assert!(!spec.conditions.is_empty());
        // ava 命名空间 GUID：0x7a1a1a1a 前缀（PROVIDER/SUBLAYER）+ 0xa1b2c3d4 前缀（filter）。
        assert_ne!(spec.key.data1, 0);
        assert_ne!(spec.layer_key.data1, 0);
    }
    // restricted 套件：4 条 filter（v4 block / v6 block / DNS TCP block / proxy permit）。
    let restricted = restricted_filter_specs(8888);
    assert_eq!(restricted.len(), 4);
    assert!(matches!(restricted[3].action, FilterAction::Permit));
    assert!(matches!(restricted[0].action, FilterAction::Block));
}

/// GUID 转换往返（非 OS 依赖）。
#[test]
fn to_guid_roundtrip() {
    let g = windows_sys::core::GUID::from_u128(0xa1b2c3d4_0001_4a5b_8c9d_0e1f2a3b4c5d);
    assert_eq!(g.data1, 0xa1b2c3d4);
    assert_eq!(g.data2, 0x0001);
    assert_eq!(g.data3, 0x4a5b);
    assert_eq!(g.data4, [0x8c, 0x9d, 0x0e, 0x1f, 0x2a, 0x3b, 0x4c, 0x5d]);
}
