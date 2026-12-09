//! `shell_readonly` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

#[test]
fn allows_readonly_commands() {
    assert!(is_readonly_command("git log --oneline"));
    assert!(is_readonly_command("git status --short"));
    assert!(is_readonly_command("rg \"foo|bar\" src"));
    assert!(is_readonly_command("cargo test 2>&1"));
    assert!(is_readonly_command("cargo check && cargo build"));
    assert!(is_readonly_command("RUST_LOG=debug cargo test"));
    assert!(is_readonly_command("ls -la"));
    assert!(is_readonly_command("Get-ChildItem src"));
    // 丢弃型重定向不算写文件。
    assert!(is_readonly_command("cargo test >nul"));
    assert!(is_readonly_command("cargo test >/dev/null"));
}

#[test]
fn denies_mutating_or_unknown_commands() {
    // 白名单外的子命令 / 程序。
    assert!(!is_readonly_command("git push origin main"));
    assert!(!is_readonly_command("git checkout -b dev"));
    assert!(!is_readonly_command("cargo fmt"));
    assert!(!is_readonly_command("npm run build"));
    assert!(!is_readonly_command("node -e \"console.log(1)\""));
    assert!(!is_readonly_command("Remove-Item x"));
    // 写文件 / 命令替换。
    assert!(!is_readonly_command("echo hi > out.txt"));
    assert!(!is_readonly_command("git log > log.txt"));
    assert!(!is_readonly_command("git show $(git rev-parse HEAD)"));
    // 连接符任一段不满足即整体拒绝。
    assert!(!is_readonly_command("git log && rm -rf /"));
    assert!(!is_readonly_command("git status; git push"));
}

#[test]
fn allows_powershell_variable_assignment_and_call() {
    // 截图场景：$rg="...\rg.exe"; & $rg -n "pattern" path
    assert!(is_readonly_command(
        r#"$rg="c:\workspace\rg.exe"; & $rg -n "pattern" src"#
    ));
    // 赋值等号两侧有空格 + 引号路径含空格。
    assert!(is_readonly_command(
        r#"$rg = "c:\tools with space\rg.exe"; & $rg --version"#
    ));
    // 裸词赋值 + 链式赋值。
    assert!(is_readonly_command("$a=rg; $b=$a; & $b foo src"));
    // exe 后缀剥离 + 变量调用 git 子命令复查。
    assert!(is_readonly_command(r#"$g="c:\tools\git.exe"; & $g status"#));
    assert!(!is_readonly_command(r#"$g="c:\tools\git.exe"; & $g push"#));
    // cmdlet 前缀 + 管道。
    assert!(is_readonly_command("get-childitem src | measure-object"));
}

#[test]
fn allows_powershell_readonly_cmdlets_and_aliases() {
    // GET-Content 大小写不敏感（入口统一小写）。
    assert!(is_readonly_command("GET-Content README.md"));
    assert!(is_readonly_command(
        "Get-Content .\\docs\\x.md -TotalCount 20"
    ));
    // 管道中的展示类 cmdlet 与别名。
    assert!(is_readonly_command(
        "Get-Process | Sort-Object cpu -Descending"
    ));
    assert!(is_readonly_command(
        "Get-Content x | Where-Object {$_ -match \"y\"}"
    ));
    assert!(is_readonly_command("gc x | Out-Host"));
    assert!(is_readonly_command("gci src | ft"));
    assert!(is_readonly_command("Get-Command rg | Format-List"));
    assert!(is_readonly_command("Get-Content x | ConvertFrom-Json"));
    assert!(is_readonly_command("Resolve-Path ."));
    assert!(is_readonly_command("sls pattern src"));
}

#[test]
fn denies_powershell_mutating_or_executing_cmdlets() {
    // 写动词 / 执行动词 / 写文件变体。
    assert!(!is_readonly_command("Set-Content x y"));
    assert!(!is_readonly_command("Invoke-Expression \"rm -rf /\""));
    assert!(!is_readonly_command("Get-Content x | Out-File y.txt"));
    assert!(!is_readonly_command("Get-Content x | Write-EventLog"));
    // ForEach-Object 可执行任意脚本块，失败关闭。
    assert!(!is_readonly_command(
        "Get-Content x | ForEach-Object { Remove-Item $_ }"
    ));
    // 只读 cmdlet + 写重定向仍拒绝。
    assert!(!is_readonly_command("Get-Content x > out.txt"));
}

#[test]
fn denies_unsafe_variable_forms() {
    // 变量指向非只读程序。
    assert!(!is_readonly_command(r#"$x="c:\windows\notepad.exe"; & $x"#));
    assert!(!is_readonly_command(r#"$x="c:\tools\rm.exe"; & $x -rf /"#));
    // 未登记变量的调用。
    assert!(!is_readonly_command("& $unknown foo"));
    // 未加引号的带空格 RHS / 多 token RHS。
    assert!(!is_readonly_command("$x = rg -n foo; & $x bar"));
    // 赋值段本身写文件。
    assert!(!is_readonly_command("$x = rg > out.txt"));
}

#[test]
fn is_shell_tool_matches_platform_names() {
    assert!(is_shell_tool("PowerShell"));
    assert!(is_shell_tool("Bash"));
    assert!(!is_shell_tool("ReadFile"));
}
