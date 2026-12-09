//! shell 命令的只读校验。
//!
//! 对齐 claude-code `readOnlyCommandValidation`（命令级白名单 + 失败关闭）
//! 与 codex plan 模板「允许非变更操作（tests/builds 写缓存）」的能力边界：
//! 命令必须**整体**命中只读白名单才放行，任何不确定因素一律拒绝。
//!
//! 规则：
//! - 按 `&&` / `||` / `;` / `|` / `&` / 换行拆分（引号内的连接符不拆），
//!   每段都必须只读；
//! - 含命令替换（反引号、`$(`）或输出重定向（`>`；丢弃型 `> /dev/null`、
//!   `2>&1`、`> NUL` 除外）一律拒绝；
//! - 首 token 命中通用只读程序白名单；`git` / `cargo` / `npm` 等按子命令
//!   二次校验；Windows 下按只读动词前缀（`Get-*`/`Sort-*`/`Where-*` 等）
//!   与只读别名（`gc`/`sls`/`ft` 等）放行 PowerShell cmdlet；
//! - 支持 PowerShell 变量赋值 + 调用形态（`$rg = "...\rg.exe"; & $rg ...`）：
//!   仅当变量指向只读程序时放行后续调用（参考 codex `env`/`trap` 的
//!   递归解包思路，变量映射跨段传递、链式赋值可解析）。

use std::collections::HashMap;

/// shell 执行工具名集合（[`crate::shell::RunShell`] 按平台命名：
/// Windows `PowerShell` / Unix `Bash`；工具名统一 PascalCase，不收录历史别名）。
pub fn is_shell_tool(name: &str) -> bool {
    matches!(name, "PowerShell" | "Bash")
}

/// 通用只读程序（首 token，小写匹配；带子命令的见 [`READONLY_SUBCOMMANDS`]）。
const READONLY_PROGRAMS: &[&str] = &[
    "cat", "date", "df", "diff", "dir", "du", "file", "find", "grep", "head", "hostname", "ls",
    "pwd", "rg", "stat", "tail", "tree", "type", "uname", "wc", "which", "whoami",
];

/// 带子命令程序的只读子命令白名单（首两 token，小写匹配）。
const READONLY_SUBCOMMANDS: &[(&str, &[&str])] = &[
    (
        "git",
        &[
            "blame",
            "describe",
            "diff",
            "grep",
            "log",
            "ls-files",
            "rev-parse",
            "shortlog",
            "show",
            "status",
        ],
    ),
    // tests/builds 仅写缓存与构建产物（对齐 codex plan 模板允许项）。
    (
        "cargo",
        &[
            "build", "check", "clippy", "metadata", "test", "tree", "version",
        ],
    ),
    ("npm", &["ls", "list", "test"]),
    ("pnpm", &["ls", "list", "test"]),
    ("yarn", &["list", "test"]),
];

/// Windows PowerShell 只读 cmdlet 动词前缀（对齐 PowerShell 审批动词约定：
/// Get/Test/Measure/Select/Compare/Format/Sort/Group/Where/Resolve/Join/Split/
/// ConvertTo/ConvertFrom 均为读取/展示类）。写动词（Set/New/Remove/Copy/Move/
/// Add/Clear-Content…）与执行动词（Invoke/Start/Stop…）刻意不在列。
const POWERSHELL_READONLY_PREFIXES: &[&str] = &[
    "get-",
    "test-",
    "measure-",
    "select-",
    "compare-",
    "format-",
    "sort-",
    "group-",
    "where-",
    "resolve-",
    "join-",
    "split-",
    "convertto-",
    "convertfrom-",
];

/// PowerShell 只读别名与显式 cmdlet（前缀覆盖不到的：`Out-*` 含写文件变体、
/// `Write-*` 含事件日志变体，仅放行输出类；以及常用只读别名，小写匹配）。
const POWERSHELL_READONLY_NAMES: &[&str] = &[
    // Out-*（Out-File / Out-Printer 写文件/打印，不在列）
    "out-string",
    "out-host",
    "out-null",
    // Write-*（Write-EventLog 写事件日志，不在列）
    "write-output",
    "write-host",
    // 常用只读别名
    "gc",
    "gci",
    "gi",
    "gp",
    "gps",
    "gm",
    "gcm",
    "gv",
    "gal",
    "sls",
    "sort",
    "select",
    "where",
    "measure",
    "ft",
    "fl",
    "fw",
    "man",
    "help",
    "history",
    "cls",
    "clear",
    "ps",
];

/// 可忽略的丢弃型重定向（剥离后仍含 `>` 则拒绝）。
const DISCARD_REDIRECTS: &[&str] = &[
    "2>&1",
    "1>&2",
    ">/dev/null",
    "> /dev/null",
    ">>/dev/null",
    ">> /dev/null",
    "2>/dev/null",
    "2> /dev/null",
    ">nul",
    "> nul",
    "2>nul",
    "2> nul",
];

/// 判断命令是否只读（失败关闭：不确定即拒绝）。
pub fn is_readonly_command(command: &str) -> bool {
    if command.contains('`') || command.contains("$(") {
        return false;
    }
    // 先剥离丢弃型重定向（`2>&1` 含 `&`，必须先于连接符拆分处理），
    // 再拆段校验；剥离后仍含 `>` 的段视为写文件。
    let mut cleaned = command.to_lowercase();
    for discard in DISCARD_REDIRECTS {
        cleaned = cleaned.replace(discard, "");
    }
    // 变量映射跨段传递：$rg = "...\rg.exe"; & $rg ...
    let mut vars = HashMap::new();
    split_segments(&cleaned)
        .into_iter()
        .filter(|seg| !seg.trim().is_empty())
        .all(|seg| segment_readonly(&seg, &mut vars))
}

/// 引号感知的命令拆分：仅连接符在引号外时切分。
fn split_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                current.push(c);
            }
            '"' if !in_single => {
                in_double = !in_double;
                current.push(c);
            }
            '&' if !in_single && !in_double => {
                // `&&` 连接符；单个 `&`（后台执行）同样视为分隔（失败关闭）。
                if chars.peek() == Some(&'&') {
                    chars.next();
                }
                segments.push(std::mem::take(&mut current));
            }
            '|' if !in_single && !in_double => {
                if chars.peek() == Some(&'|') {
                    chars.next();
                }
                segments.push(std::mem::take(&mut current));
            }
            ';' | '\n' if !in_single && !in_double => {
                segments.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    segments.push(current);
    segments
}

/// 单段命令校验：无输出重定向 + 程序（含子命令）命中白名单。
///
/// 支持 PowerShell 变量赋值（`$rg = "...\rg.exe"`，记录映射）与变量调用
/// （`& $rg ...`，解析映射后按程序名复查）。
fn segment_readonly(segment: &str, vars: &mut HashMap<String, String>) -> bool {
    let seg = segment.trim();
    if seg.is_empty() {
        return true;
    }
    if seg.contains('>') {
        return false;
    }
    // PowerShell 变量赋值段：$name = value
    if let Some((name, value)) = parse_assignment(seg) {
        return assign_var(name, value, vars);
    }
    let tokens: Vec<String> = seg
        .split_whitespace()
        .map(|t| t.trim_matches('"').trim_matches('\'').to_string())
        .collect();
    // 跳过前导环境变量赋值（`RUST_LOG=debug cargo test`）。
    let mut iter = tokens.iter().skip_while(|t| {
        t.contains('=')
            && !t.starts_with('-')
            && !t.starts_with('$')
            && t.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    });
    let Some(program) = iter.next() else {
        return false;
    };
    let sub = iter.next().map(std::string::String::as_str);
    // PowerShell 变量调用：$rg args（前导 `&` 已由拆分器剥离）。
    let resolved;
    let program = match program.strip_prefix('$') {
        Some(var) => match vars.get(var) {
            Some(p) => {
                resolved = p.clone();
                resolved.as_str()
            }
            // 未登记变量：展开值未知，失败关闭。
            None => return false,
        },
        None => program.as_str(),
    };
    program_readonly(program, sub)
}

/// 解析 PowerShell 变量赋值段：`$name = value` / `$name=value`。
///
/// 返回 (变量名, value)。非赋值段（调用/管道）返回 `None`。
fn parse_assignment(seg: &str) -> Option<(&str, &str)> {
    let rest = seg.strip_prefix('$')?;
    let eq = rest.find('=')?;
    // `==` 链与 `-eq` 等比较运算符不是赋值。
    if rest[eq + 1..].starts_with('=') {
        return None;
    }
    let name = rest[..eq].trim_end();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some((name, rest[eq + 1..].trim()))
}

/// 处理赋值 RHS：仅当指向只读程序（引号路径 / 裸词 / `$var` 链）时登记并放行。
fn assign_var(name: &str, value: &str, vars: &mut HashMap<String, String>) -> bool {
    // 链式赋值：$b = $a（沿用 a 指向的程序，子命令在调用点复查）。
    if let Some(base) = value.strip_prefix('$') {
        return match vars.get(base) {
            Some(prog) => {
                vars.insert(name.to_string(), prog.clone());
                true
            }
            None => false,
        };
    }
    // 引号包裹的路径可含空格；裸词必须是单 token。
    let literal = if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        if value.split_whitespace().count() != 1 {
            return false;
        }
        value
    };
    match normalize_program(literal) {
        // 子命令型程序（git/cargo/npm…）登记后由调用点按子命令复查；
        // 其余程序须整体命中只读白名单。
        Some(prog) if program_readonly(&prog, None) || is_subcommand_program(&prog) => {
            vars.insert(name.to_string(), prog);
            true
        }
        _ => false,
    }
}

/// 是否为带只读子命令白名单的程序（赋值登记放行，调用点二次校验子命令）。
fn is_subcommand_program(program: &str) -> bool {
    READONLY_SUBCOMMANDS.iter().any(|(p, _)| *p == program)
}

/// 归一化程序名：剥路径分隔符与 Windows 可执行后缀（对齐 codex
/// `executable_name_lookup_key`）。输入应已小写。
fn normalize_program(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next()?;
    let stripped = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .or_else(|| base.strip_suffix(".com"))
        .or_else(|| base.strip_suffix(".ps1"))
        .unwrap_or(base);
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

/// 程序（含子命令）白名单匹配。
fn program_readonly(program: &str, sub: Option<&str>) -> bool {
    let Some(program) = normalize_program(program) else {
        return false;
    };
    if let Some((_, allowed)) = READONLY_SUBCOMMANDS.iter().find(|(p, _)| *p == program) {
        return sub.is_some_and(|s| allowed.contains(&s));
    }
    if READONLY_PROGRAMS.contains(&program.as_str())
        || POWERSHELL_READONLY_NAMES.contains(&program.as_str())
    {
        return true;
    }
    POWERSHELL_READONLY_PREFIXES
        .iter()
        .any(|p| program.starts_with(p))
}

#[cfg(test)]
#[path = "shell_readonly_tests.rs"]
mod tests;
