//! `exec_policy` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn argv_of_splits_and_strips_quotes() {
    // 简单分词仅用于首 token 命令名匹配，引号内空格不保留。
    let argv = argv_of("\"git status\" --short");
    assert_eq!(argv, vec!["git", "status", "--short"]);
}

#[test]
fn forbidden_dangerous_commands() {
    let policy = default_policy();
    assert_eq!(policy.check(&argv_of("rm -rf /tmp/x")), Decision::Forbidden);
    assert_eq!(policy.check(&argv_of("sudo apt install x")), Decision::Forbidden);
    assert_eq!(policy.check(&argv_of("eval $(hostname)")), Decision::Forbidden);
    // eval 作为独立命令（分隔符后）仍禁止。
    assert_eq!(policy.check(&argv_of("foo; eval hostname")), Decision::Forbidden);
    assert_eq!(policy.check(&argv_of("cat x | eval hostname")), Decision::Forbidden);
}

/// eval 作为其他 CLI 的子命令不属危险命令（2026-12 误拦修复：
/// `playwright-cli eval "document.title"` 曾被判 Forbidden）。
#[test]
fn eval_as_cli_subcommand_is_not_forbidden() {
    let policy = default_policy();
    assert_ne!(
        policy.check(&argv_of("playwright-cli eval document.title")),
        Decision::Forbidden
    );
    assert_ne!(
        policy.check(&argv_of("npx playwright-cli eval x")),
        Decision::Forbidden
    );
}

#[test]
fn allow_readonly_commands() {
    let policy = default_policy();
    assert_eq!(policy.check(&argv_of("ls -la")), Decision::Allow);
    assert_eq!(policy.check(&argv_of("git status")), Decision::Allow);
}

#[test]
fn allow_ahead_precedence() {
    // 只读命令未命中任何 Forbidden，Allow 保持。
    let policy = default_policy();
    assert_eq!(policy.check(&argv_of("pwd")), Decision::Allow);
    // 普通读写命令未命中危险/只读规则则保持 Allow（写决策由上层权限引擎负责）。
    assert_eq!(policy.check(&argv_of("mkdir foo")), Decision::Allow);
}

#[test]
fn reason_reports_forbidden_rule() {
    let policy = default_policy();
    let (rule, decision) = policy.reason(&argv_of("rm -rf /")).expect("should hit");
    assert_eq!(decision, Decision::Forbidden);
    assert_eq!(rule.name, "dangerous-command");
    // 允许的命令返回 None。
    assert!(policy.reason(&argv_of("ls")).is_none());
}
