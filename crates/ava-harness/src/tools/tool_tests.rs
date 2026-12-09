//! `tool` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn risk_class_from_level_normalizes() {
    assert_eq!(RiskClass::from_level("low"), RiskClass::Read);
    assert_eq!(RiskClass::from_level("read"), RiskClass::Read);
    assert_eq!(RiskClass::from_level("write"), RiskClass::WriteLocal);
    assert_eq!(RiskClass::from_level("medium"), RiskClass::Exec);
    assert_eq!(RiskClass::from_level("high"), RiskClass::External);
    // 未知值保守回退只读。
    assert_eq!(RiskClass::from_level("bogus"), RiskClass::Read);
}

#[test]
fn risk_class_round_trips_as_str() {
    assert_eq!(RiskClass::Read.as_str(), "low");
    assert_eq!(RiskClass::WriteLocal.as_str(), "write");
    assert_eq!(RiskClass::Exec.as_str(), "medium");
    assert_eq!(RiskClass::External.as_str(), "high");
}

#[test]
fn risk_class_gates_parallel_and_approval() {
    assert!(RiskClass::Read.parallel_safe());
    assert!(!RiskClass::WriteLocal.parallel_safe());
    assert!(!RiskClass::Exec.parallel_safe());
    assert!(!RiskClass::External.parallel_safe());

    assert!(!RiskClass::Read.requires_approval());
    assert!(RiskClass::WriteLocal.requires_approval());
    assert!(RiskClass::Exec.requires_approval());
    assert!(RiskClass::External.requires_approval());
}

#[test]
fn metadata_parallel_safe_is_risk_and_approval_aware() {
    // 只读 + 免审批 → 可并行。
    assert!(ToolMetadata::low("file").parallel_safe());
    // 只读但需审批 → 不可并行。
    let mut approved_read = ToolMetadata::low("file");
    approved_read.requires_approval = true;
    assert!(!approved_read.parallel_safe());
    // 写入 → 不可并行。
    assert!(!ToolMetadata::write("file").parallel_safe());
    // 命令执行 / 外部 → 不可并行。
    assert!(!ToolMetadata::exec("shell").parallel_safe());
    assert!(!ToolMetadata::external("network").parallel_safe());
}

#[test]
fn metadata_risk_class_derives_from_level() {
    assert_eq!(ToolMetadata::low("file").risk_class(), RiskClass::Read);
    assert_eq!(ToolMetadata::write("file").risk_class(), RiskClass::WriteLocal);
    assert_eq!(ToolMetadata::exec("shell").risk_class(), RiskClass::Exec);
    assert_eq!(ToolMetadata::external("network").risk_class(), RiskClass::External);
}
