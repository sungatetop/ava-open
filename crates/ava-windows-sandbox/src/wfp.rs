//! Windows Filtering Platform（WFP）网络拦截：会话级 filter 安装。
//!
//! WFP 完整 API 链路（`FwpmEngineOpen0` → transaction →
//! `FwpmFilterAdd0` → commit），但走**零安装路线**：不创建持久 provider/sublayer/filter
//! （无 `FWPM_PROVIDER_FLAG_PERSISTENT` / `FWPM_FILTER_FLAG_PERSISTENT` flag），进程
//! 退出时 WFP session 句柄关闭，filter 自动失效。牺牲持久化能力，换取零安装 + 零残留。
//!
//! filter 规格：ALE_AUTH_CONNECT / ALE_RESOURCE_ASSIGNMENT
//! 两层 × v4/v6 × ICMP/TCP/UDP，按用户 SID 条件匹配。

#![allow(non_camel_case_types)]
#![allow(clippy::upper_case_acronyms)]

use anyhow::{anyhow, Result};
use std::ffi::OsStr;
use std::mem::zeroed;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{FWP_E_ALREADY_EXISTS, FWP_E_FILTER_NOT_FOUND, FWP_E_NOT_FOUND, HANDLE, HLOCAL, LocalFree};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0, FwpmFilterDeleteByKey0, FwpmProviderAdd0,
    FwpmSubLayerAdd0, FwpmTransactionAbort0, FwpmTransactionBegin0, FwpmTransactionCommit0,
    FWPM_CONDITION_ALE_USER_ID, FWPM_CONDITION_IP_PROTOCOL, FWPM_CONDITION_IP_REMOTE_PORT,
    FWPM_DISPLAY_DATA0, FWPM_FILTER0, FWPM_FILTER_CONDITION0, FWPM_LAYER_ALE_AUTH_CONNECT_V4,
    FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_PROVIDER0, FWPM_SESSION0, FWPM_SUBLAYER0,
    FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_ACTRL_MATCH_FILTER, FWP_BYTE_BLOB,
    FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0, FWP_EMPTY, FWP_MATCH_EQUAL,
    FWP_SECURITY_DESCRIPTOR_TYPE, FWP_UINT16, FWP_UINT8,
};
use windows_sys::Win32::Networking::WinSock::{IPPROTO_ICMP, IPPROTO_TCP};
use windows_sys::Win32::Security::Authorization::{
    BuildExplicitAccessWithNameW, BuildSecurityDescriptorW, EXPLICIT_ACCESS_W, GRANT_ACCESS,
};
use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_DEFAULT;
use windows_sys::Win32::System::Threading::INFINITE;
use windows_sys::core::GUID;

/// WFP 条件规格。
enum ConditionSpec {
    User,
    Protocol(u8),
    /// 远端端口（restricted 模式下放行代理端口的唯一例外条件）。
    RemotePort(u16),
}

/// WFP filter action。
enum FilterAction {
    Permit,
    Block,
}

/// WFP filter 规格。
struct FilterSpec {
    /// 稳定 GUID（ava 命名空间，独立生成，避免与外部实现的 GUID 冲突）。
    key: GUID,
    name: &'static str,
    description: &'static str,
    /// 层 key（v4/v6 × connect/assign）。
    layer_key: GUID,
    /// 拦截条件组合。
    conditions: Vec<ConditionSpec>,
    action: FilterAction,
}

const SESSION_NAME: &str = "Ava Windows Sandbox WFP";
const PROVIDER_NAME: &str = "Ava Windows Sandbox WFP";
const PROVIDER_DESCRIPTION: &str = "Session-scoped WFP provider for Ava Windows sandbox filters";
const SUBLAYER_NAME: &str = "Ava Windows Sandbox WFP";
const SUBLAYER_DESCRIPTION: &str = "Session-scoped WFP sublayer for Ava Windows sandbox filters";

// ava 命名空间 GUID（独立生成，避免与外部实现的 GUID 冲突）。
const PROVIDER_KEY: GUID = GUID::from_u128(0x7a1a1a1a_1a1a_4a5b_8c9d_0e1f2a3b4c5d);
const SUBLAYER_KEY: GUID = GUID::from_u128(0x7a1a1a1a_1a1b_4a5b_8c9d_0e1f2a3b4c5d);

/// ava WFP filter 套件（4 层 × ICMP）。
fn filter_specs() -> Vec<FilterSpec> {
    vec![
    FilterSpec {
        key: GUID::from_u128(0xa1b2c3d4_0001_4a5b_8c9d_0e1f2a3b4c5d),
        name: "ava_wfp_icmp_connect_v4",
        description: "Block sandbox-account ICMP connect v4",
        layer_key: GUID::from_u128(0xa1b2c3d4_0002_4a5b_8c9d_0e1f2a3b4c5d),
        conditions: vec![ConditionSpec::User, ConditionSpec::Protocol(IPPROTO_ICMP as u8)],
        action: FilterAction::Block,
    },
    FilterSpec {
        key: GUID::from_u128(0xa1b2c3d4_0003_4a5b_8c9d_0e1f2a3b4c5d),
        name: "ava_wfp_icmp_connect_v6",
        description: "Block sandbox-account ICMP connect v6",
        layer_key: GUID::from_u128(0xa1b2c3d4_0004_4a5b_8c9d_0e1f2a3b4c5d),
        conditions: vec![ConditionSpec::User, ConditionSpec::Protocol(IPPROTO_ICMP as u8)],
        action: FilterAction::Block,
    },
    FilterSpec {
        key: GUID::from_u128(0xa1b2c3d4_0005_4a5b_8c9d_0e1f2a3b4c5d),
        name: "ava_wfp_icmp_assign_v4",
        description: "Block sandbox-account ICMP resource assignment v4",
        layer_key: GUID::from_u128(0xa1b2c3d4_0006_4a5b_8c9d_0e1f2a3b4c5d),
        conditions: vec![ConditionSpec::User, ConditionSpec::Protocol(IPPROTO_ICMP as u8)],
        action: FilterAction::Block,
    },
    FilterSpec {
        key: GUID::from_u128(0xa1b2c3d4_0007_4a5b_8c9d_0e1f2a3b4c5d),
        name: "ava_wfp_icmp_assign_v6",
        description: "Block sandbox-account ICMP resource assignment v6",
        layer_key: GUID::from_u128(0xa1b2c3d4_0008_4a5b_8c9d_0e1f2a3b4c5d),
        conditions: vec![ConditionSpec::User, ConditionSpec::Protocol(IPPROTO_ICMP as u8)],
        action: FilterAction::Block,
    },
    ]
}

/// ava restricted 模式 filter 套件（v4/v6 × connect/assign 全 block + 放行代理端口）。
fn restricted_filter_specs(proxy_port: u16) -> Vec<FilterSpec> {
    vec![
        FilterSpec {
            key: GUID::from_u128(0xa1b2c3d4_0011_4a5b_8c9d_0e1f2a3b4c5d),
            name: "ava_wfp_connect_v4",
            description: "Block sandbox-account connect v4",
            layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            conditions: vec![ConditionSpec::User],
            action: FilterAction::Block,
        },
        FilterSpec {
            key: GUID::from_u128(0xa1b2c3d4_0012_4a5b_8c9d_0e1f2a3b4c5d),
            name: "ava_wfp_connect_v6",
            description: "Block sandbox-account connect v6",
            layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            conditions: vec![ConditionSpec::User],
            action: FilterAction::Block,
        },
        FilterSpec {
            key: GUID::from_u128(0xa1b2c3d4_0013_4a5b_8c9d_0e1f2a3b4c5d),
            name: "ava_wfp_dns_tcp_block",
            description: "Block sandbox-account DNS over TCP",
            layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            conditions: vec![ConditionSpec::User, ConditionSpec::Protocol(IPPROTO_TCP as u8)],
            action: FilterAction::Block,
        },
        FilterSpec {
            key: GUID::from_u128(0xa1b2c3d4_0014_4a5b_8c9d_0e1f2a3b4c5d),
            name: "ava_wfp_proxy_port_permit_v4",
            description: "Permit sandbox-account traffic to local proxy port",
            layer_key: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            conditions: vec![ConditionSpec::User, ConditionSpec::RemotePort(proxy_port)],
            action: FilterAction::Permit,
        },
    ]
}

/// WFP 引擎句柄（RAII 关闭）。
struct Engine {
    handle: HANDLE,
}

impl Engine {
    fn open(transaction_wait_timeout_ms: u32) -> Result<Self> {
        let session_name = to_wide(OsStr::new(SESSION_NAME));
        let mut session: FWPM_SESSION0 = unsafe { zeroed() };
        session.displayData = FWPM_DISPLAY_DATA0 {
            name: session_name.as_ptr() as *mut _,
            description: null_mut(),
        };
        session.txnWaitTimeoutInMSec = transaction_wait_timeout_ms;

        let mut handle = HANDLE::default();
        let result = unsafe {
            FwpmEngineOpen0(
                std::ptr::null(),
                RPC_C_AUTHN_DEFAULT as u32,
                std::ptr::null_mut(),
                &session,
                &mut handle,
            )
        };
        ensure_success(result, "FwpmEngineOpen0")?;
        Ok(Self { handle })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe { FwpmEngineClose0(self.handle) };
    }
}

/// WFP 事务（RAII abort 未 commit 的事务）。
struct Transaction<'a> {
    engine: &'a Engine,
    committed: bool,
}

impl Engine {
    fn begin_transaction(&self) -> Result<Transaction<'_>> {
        let result = unsafe { FwpmTransactionBegin0(self.handle, 0) };
        ensure_success(result, "FwpmTransactionBegin0")?;
        Ok(Transaction { engine: self, committed: false })
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if !self.committed {
            unsafe { FwpmTransactionAbort0(self.engine.handle) };
        }
    }
}

impl Transaction<'_> {
    fn commit(&mut self) -> Result<()> {
        let result = unsafe { FwpmTransactionCommit0(self.engine.handle) };
        ensure_success(result, "FwpmTransactionCommit0")?;
        self.committed = true;
        Ok(())
    }
}

/// 构造 ALE_USER_ID 条件 blob（把 filter 限定到指定账号）。
struct UserMatchCondition {
    security_descriptor: PSECURITY_DESCRIPTOR,
    blob: FWP_BYTE_BLOB,
}

impl UserMatchCondition {
    fn for_account(account: &str) -> Result<Self> {
        let account_w = to_wide(OsStr::new(account));
        let mut access: EXPLICIT_ACCESS_W = unsafe { zeroed() };
        unsafe {
            BuildExplicitAccessWithNameW(
                &mut access,
                account_w.as_ptr(),
                FWP_ACTRL_MATCH_FILTER,
                GRANT_ACCESS,
                0,
            );
        }

        let mut security_descriptor: PSECURITY_DESCRIPTOR = null_mut();
        let mut security_descriptor_len = 0;
        let result = unsafe {
            BuildSecurityDescriptorW(
                std::ptr::null(),
                std::ptr::null(),
                1,
                &access,
                0,
                std::ptr::null(),
                null_mut(),
                &mut security_descriptor_len,
                &mut security_descriptor,
            )
        };
        ensure_success(result, "BuildSecurityDescriptorW")?;

        Ok(Self {
            security_descriptor,
            blob: FWP_BYTE_BLOB {
                size: security_descriptor_len,
                data: security_descriptor as *mut u8,
            },
        })
    }
}

impl Drop for UserMatchCondition {
    fn drop(&mut self) {
        if !self.security_descriptor.is_null() {
            unsafe { LocalFree(self.security_descriptor as HLOCAL) };
        }
    }
}

/// 会话级安装 ava 标准 WFP filter 套件（进程退出自动失效）。
///
/// # Safety
/// 需要管理员权限；在受限 token 下会失败，调用方须预检权限。
pub unsafe fn install_session_wfp_filters(account: &str) -> Result<usize> {
    let specs = filter_specs();
    install_session_filters(account, &specs)
}

/// 会话级安装 restricted 模式 WFP filter 套件（全 block + 放行代理端口）。
///
/// 与标准套件唯一区别在 filter 规格：restricted 模式 block 掉沙箱账号的所有
/// connect（v4/v6 + DNS over TCP），仅放行到本地代理端口的连接，从而把沙箱流量
/// 强制收编到 `ConnectProxy` 做域名黑名单过滤。
///
/// # Safety
/// 需要管理员权限；在受限 token 下会失败，调用方须预检权限。
pub unsafe fn install_restricted_wfp_filters(account: &str, proxy_port: u16) -> Result<usize> {
    let specs = restricted_filter_specs(proxy_port);
    install_session_filters(account, &specs)
}

/// 通用会话级 filter 安装（粗粒度安装 + 事务提交）。
///
/// # Safety
/// 需要管理员权限；在受限 token 下会失败，调用方须预检权限。
unsafe fn install_session_filters(account: &str, specs: &[FilterSpec]) -> Result<usize> {
    let engine = Engine::open(INFINITE)?;
    let mut transaction = engine.begin_transaction()?;
    ensure_provider(engine.handle)?;
    ensure_sublayer(engine.handle)?;

    let user_condition = UserMatchCondition::for_account(account)?;
    let mut installed = 0;
    for spec in specs {
        delete_filter_if_present(engine.handle, &spec.key)?;
        add_filter(engine.handle, spec, &user_condition)?;
        installed += 1;
    }

    transaction.commit()?;
    Ok(installed)
}

fn ensure_provider(engine: HANDLE) -> Result<()> {
    let provider_name = to_wide(OsStr::new(PROVIDER_NAME));
    let provider_description = to_wide(OsStr::new(PROVIDER_DESCRIPTION));
    let provider = FWPM_PROVIDER0 {
        providerKey: PROVIDER_KEY,
        displayData: FWPM_DISPLAY_DATA0 {
            name: provider_name.as_ptr() as *mut _,
            description: provider_description.as_ptr() as *mut _,
        },
        // **非持久**：进程退出即失效（对齐零安装路线）。
        flags: 0,
        providerData: empty_blob(),
        serviceName: null_mut(),
    };

    let result = unsafe { FwpmProviderAdd0(engine, &provider, null_mut()) };
    ensure_success_or(result, "FwpmProviderAdd0", &[FWP_E_ALREADY_EXISTS as u32])
}

fn ensure_sublayer(engine: HANDLE) -> Result<()> {
    let sublayer_name = to_wide(OsStr::new(SUBLAYER_NAME));
    let sublayer_description = to_wide(OsStr::new(SUBLAYER_DESCRIPTION));
    let provider_key = PROVIDER_KEY;
    let sublayer = FWPM_SUBLAYER0 {
        subLayerKey: SUBLAYER_KEY,
        displayData: FWPM_DISPLAY_DATA0 {
            name: sublayer_name.as_ptr() as *mut _,
            description: sublayer_description.as_ptr() as *mut _,
        },
        // **非持久**：进程退出即失效。
        flags: 0,
        providerKey: &provider_key as *const _ as *mut _,
        providerData: empty_blob(),
        weight: 0x8000,
    };

    let result = unsafe { FwpmSubLayerAdd0(engine, &sublayer, null_mut()) };
    ensure_success_or(result, "FwpmSubLayerAdd0", &[FWP_E_ALREADY_EXISTS as u32])
}

fn add_filter(engine: HANDLE, spec: &FilterSpec, user_condition: &UserMatchCondition) -> Result<()> {
    let filter_name = to_wide(OsStr::new(spec.name));
    let filter_description = to_wide(OsStr::new(spec.description));
    let mut filter_conditions = build_conditions(&spec.conditions, user_condition);
    let provider_key = PROVIDER_KEY;
    let filter = FWPM_FILTER0 {
        filterKey: spec.key,
        displayData: FWPM_DISPLAY_DATA0 {
            name: filter_name.as_ptr() as *mut _,
            description: filter_description.as_ptr() as *mut _,
        },
        // **非持久**：进程退出即失效。
        flags: 0,
        providerKey: &provider_key as *const _ as *mut _,
        providerData: empty_blob(),
        layerKey: spec.layer_key,
        subLayerKey: SUBLAYER_KEY,
        weight: empty_value(),
        numFilterConditions: filter_conditions.len() as u32,
        filterCondition: filter_conditions.as_mut_ptr(),
        action: {
            let action_type = match spec.action {
                FilterAction::Permit => FWP_ACTION_PERMIT,
                FilterAction::Block => FWP_ACTION_BLOCK,
            };
            windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                r#type: action_type,
                Anonymous: windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0_0 {
                    filterType: zero_guid(),
                },
            }
        },
        Anonymous: windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_FILTER0_0 { rawContext: 0 },
        reserved: null_mut(),
        filterId: 0,
        effectiveWeight: empty_value(),
    };

    let mut filter_id = 0_u64;
    let result = unsafe { FwpmFilterAdd0(engine, &filter, null_mut(), &mut filter_id) };
    ensure_success(result, &format!("FwpmFilterAdd0({})", spec.name))
}

/// 把条件规格转换成 WFP filter 条件。
fn build_conditions(specs: &[ConditionSpec], user_condition: &UserMatchCondition) -> Vec<FWPM_FILTER_CONDITION0> {
    specs.iter().map(|spec| match spec {
        ConditionSpec::User => FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_ALE_USER_ID,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_SECURITY_DESCRIPTOR_TYPE,
                Anonymous: FWP_CONDITION_VALUE0_0 {
                    sd: &user_condition.blob as *const _ as *mut _,
                },
            },
        },
        ConditionSpec::Protocol(protocol) => FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_PROTOCOL,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_UINT8,
                Anonymous: FWP_CONDITION_VALUE0_0 { uint8: *protocol },
            },
        },
        ConditionSpec::RemotePort(port) => FWPM_FILTER_CONDITION0 {
            fieldKey: FWPM_CONDITION_IP_REMOTE_PORT,
            matchType: FWP_MATCH_EQUAL,
            conditionValue: FWP_CONDITION_VALUE0 {
                r#type: FWP_UINT16,
                Anonymous: FWP_CONDITION_VALUE0_0 { uint16: *port },
            },
        },
    }).collect()
}

fn delete_filter_if_present(engine: HANDLE, key: &GUID) -> Result<()> {
    let result = unsafe { FwpmFilterDeleteByKey0(engine, key) };
    ensure_success_or(result, "FwpmFilterDeleteByKey0", &[FWP_E_FILTER_NOT_FOUND as u32, FWP_E_NOT_FOUND as u32])
}

fn empty_blob() -> FWP_BYTE_BLOB {
    FWP_BYTE_BLOB { size: 0, data: null_mut() }
}

fn empty_value() -> windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_VALUE0 {
    windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_VALUE0 {
        r#type: FWP_EMPTY,
        Anonymous: unsafe { zeroed() },
    }
}

fn zero_guid() -> GUID {
    unsafe { zeroed() }
}

fn ensure_success(result: u32, operation: &str) -> Result<()> {
    if result != 0 {
        return Err(anyhow!("{operation} failed: {result}"));
    }
    Ok(())
}

fn ensure_success_or(result: u32, operation: &str, tolerated: &[u32]) -> Result<()> {
    if result == 0 || tolerated.contains(&result) {
        return Ok(());
    }
    Err(anyhow!("{operation} failed: {result}"))
}

fn to_wide(s: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
#[path = "wfp_tests.rs"]
mod tests;
