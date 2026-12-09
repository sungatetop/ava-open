//! 指令文件（AGENTS.md）读取与合并 — 对齐 claude-code `getMemoryFiles` 与
//! openworker `project.py::load_agents_md`。
//!
//! 工作区指令文件作为系统提示词的一个缓存分节注入（会话级快照），供模型遵循项目约定。
//! 发现范围：
//! - 全局：`<AVA_HOME>/AGENTS.md`（缺失时兜底读取 `CLAUDE.md`）
//! - 嵌套发现（对齐 claude-code 的 CWD 向上遍历）：自工作区向文件系统根逐级向上，
//!   每级加载 `AGENTS.md`；`.ava/` 是工作区本地数据，仅工作区根加载
//!   `.ava/AGENTS.md` 与 `.ava/rules/*.md`（递归子目录）；
//!   `AGENTS.md` 缺失时兜底读取 `CLAUDE.md`（对齐 codex
//!   `project_doc_fallback_filenames`，迁移期项目通常仅有 CLAUDE.md）。
//! - `@include` 指令（对齐 claude-code `extractIncludePathsFromTokens`）：被加载的
//!   指令文件内可 `@path` 引用其他文件，递归展开，深度受限、按规范化路径去重。
//! - 条件规则：`.ava/rules/` 下带 `paths:` frontmatter 的 `.md` 不进系统分节，
//!   经 [`InstructionsLoader::conditional_rules`] 交给引擎在触达匹配文件时按需注入
//!   （对齐 claude-code 条件规则）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 单条指令文件的来源与内容。
#[derive(Debug, Clone)]
pub struct InstructionFile {
    /// 指令文件绝对路径（供日志/去重）。
    pub path: PathBuf,
    /// 文件内容（去首尾空白）。
    pub content: String,
}

/// 条件规则：仅当触达文件命中 `paths:` 模式时注入（对齐 claude-code 条件规则）。
#[derive(Debug, Clone)]
pub struct ConditionalRule {
    /// 规则文件相对工作区的路径（正斜杠；同时作为稳定 rule id）。
    pub source: String,
    /// 已归一化的路径模式（`/**` 后缀已剥离，语义：匹配自身及内部所有内容）。
    pub patterns: Vec<String>,
    /// 规则正文（frontmatter 已剥离）。
    pub content: String,
}

/// `@include` 最大递归深度（对齐 claude-code `MAX_INCLUDE_DEPTH`）。
const MAX_INCLUDE_DEPTH: usize = 5;

/// 目录级指令文件候选名，按优先级排列（对齐 codex `candidate_filenames`）：
/// `AGENTS.md` 优先，缺失时兜底读取 `CLAUDE.md`，命中即止。
const CANDIDATE_FILENAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

/// 指令文件读取器：全局 + 嵌套发现 + `@include` 展开。
pub struct InstructionsLoader {
    /// 全局指令路径（`<AVA_HOME>/AGENTS.md`）。
    global_path: PathBuf,
    /// 项目根工作区。
    workspace: PathBuf,
    /// `@include` 最大深度。
    max_include_depth: usize,
}

impl InstructionsLoader {
    /// 构造指令读取器。
    ///
    /// `data_dir` 为会话数据根（经 `ava_harness::transcript::data_dir()` 解析，遵循 AVA_HOME 约定），
    /// 全局指令文件位于 `<data_dir>/AGENTS.md`。
    pub fn new(data_dir: impl Into<PathBuf>, workspace: impl Into<PathBuf>) -> Self {
        Self {
            global_path: data_dir.into().join("AGENTS.md"),
            workspace: workspace.into(),
            max_include_depth: MAX_INCLUDE_DEPTH,
        }
    }

    /// 读取所有指令文件，按固定顺序返回（global 在前，逐级向上 root 优先）。
    pub fn files(&self) -> Vec<InstructionFile> {
        let mut processed: HashSet<PathBuf> = HashSet::new();
        let mut out: Vec<InstructionFile> = Vec::new();

        // 1. 全局 <AVA_HOME>/AGENTS.md，缺失时兜底 <AVA_HOME>/CLAUDE.md。
        let global_dir = self.global_path.parent().unwrap_or_else(|| Path::new(""));
        let global_candidates: Vec<PathBuf> = CANDIDATE_FILENAMES
            .iter()
            .map(|name| global_dir.join(name))
            .collect();
        self.push_first_existing(&global_candidates, &mut processed, &mut out);

        // 2. 自工作区向文件系统根逐级向上（root 优先，对齐 claude-code 的 dirs.reverse()）。
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut cur = self.workspace.clone();
        loop {
            dirs.push(cur.clone());
            if !cur.pop() {
                break;
            }
        }
        for dir in dirs.iter().rev() {
            let candidates: Vec<PathBuf> = CANDIDATE_FILENAMES
                .iter()
                .map(|name| dir.join(name))
                .collect();
            self.push_first_existing(&candidates, &mut processed, &mut out);
            // `.ava/` 是工作区本地数据（随仓库），仅工作区根加载；祖先目录只读
            // AGENTS.md/CLAUDE.md，避免误读上级仓库的 `.ava/`。
            if dir == &self.workspace {
                self.push_candidate(
                    &dir.join(".ava").join("AGENTS.md"),
                    &mut processed,
                    &mut out,
                );
                self.push_rules_dir(&dir.join(".ava").join("rules"), &mut processed, &mut out);
            }
        }

        out
    }

    /// 扫描条件规则：工作区根 `.ava/rules/` 下带 `paths:` frontmatter 的 `.md`
    /// （递归子目录，与 [`Self::files`] 的 `.ava/` 限定一致）。
    ///
    /// 返回的规则交由引擎在工具触达匹配文件时按需注入（`WorkspaceRuleMatcher`
    /// 实现引擎的 `ProjectRuleMatcher` 端口）；无条件规则时返回空表。
    pub fn conditional_rules(&self) -> Vec<ConditionalRule> {
        let mut out = Vec::new();
        self.collect_conditional_rules(&self.workspace.join(".ava").join("rules"), &mut out);
        out
    }

    /// 编译指令分节文本；无指令文件时返回 `None`。
    ///
    /// 输出示例（标签为 global 或相对工作区的路径）：
    /// ```text
    /// Project conventions:
    ///
    /// <global AGENTS.md>
    /// ...
    /// </global AGENTS.md>
    ///
    /// <AGENTS.md>
    /// ...
    /// </AGENTS.md>
    ///
    /// <.ava/rules/backend.md>
    /// ...
    /// </.ava/rules/backend.md>
    /// ```
    pub fn load(&self) -> Option<String> {
        let files = self.files();
        if files.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        for f in files {
            let tag = self.tag_for(&f.path);
            parts.push(format!("<{tag}>\n{}\n</{tag}>", f.content));
        }
        Some(format!("Project conventions:\n\n{}", parts.join("\n\n")))
    }

    /// 生成展示标签：全局文件（与 `global_path` 同目录）→ `global <文件名>`；
    /// 其余 → 相对工作区的路径。
    pub(crate) fn tag_for(&self, path: &Path) -> String {
        let is_global = match (path.parent(), self.global_path.parent()) {
            (Some(dir), Some(global_dir)) => dir == global_dir,
            _ => false,
        };
        if is_global {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            return format!("global {name}");
        }
        path.strip_prefix(&self.workspace)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| {
                path.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            })
    }

    /// 若路径是文件则读取并（递归）处理其 `@include`。
    fn push_candidate(
        &self,
        path: &Path,
        processed: &mut HashSet<PathBuf>,
        out: &mut Vec<InstructionFile>,
    ) {
        if path.is_file() {
            self.process_file(path, processed, out, 0);
        }
    }

    /// 按候选顺序读取第一个存在的文件（如目录无 `AGENTS.md` 时兜底 `CLAUDE.md`）；
    /// 均缺失则忽略。
    fn push_first_existing(
        &self,
        candidates: &[PathBuf],
        processed: &mut HashSet<PathBuf>,
        out: &mut Vec<InstructionFile>,
    ) {
        if let Some(path) = candidates.iter().find(|p| p.is_file()) {
            self.process_file(path, processed, out, 0);
        }
    }

    /// 递归读取 `.ava/rules/` 下所有 `.md` 文件（含子目录，对齐 claude-code `processMdRules`）。
    ///
    /// 仅注入**无条件**规则：带 `paths:` frontmatter 的规则是对特定路径生效的条件规则
    /// （对齐 claude-code `conditionalRule: false`），在会话构建时无目标路径可匹配，故跳过。
    fn push_rules_dir(
        &self,
        dir: &Path,
        processed: &mut HashSet<PathBuf>,
        out: &mut Vec<InstructionFile>,
    ) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                self.push_rules_dir(&path, processed, out);
            } else if path.extension().map(|e| e == "md").unwrap_or(false) {
                // 条件规则（含 paths: frontmatter）跳过，不注入。
                if self.is_conditional_rule(&path) {
                    continue;
                }
                self.process_file(&path, processed, out, 0);
            }
        }
    }

    /// 判断规则文件是否为条件规则（frontmatter 含非空、非 match-all 的 `paths:`）。
    fn is_conditional_rule(&self, path: &Path) -> bool {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return false,
        };
        parse_frontmatter_paths(&content).is_some()
    }

    /// 递归收集 `dir` 下的条件规则（`.md` 且带 `paths:` frontmatter）。
    fn collect_conditional_rules(&self, dir: &Path, out: &mut Vec<ConditionalRule>) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(_) => return,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                self.collect_conditional_rules(&path, out);
            } else if path.extension().map(|e| e == "md").unwrap_or(false) {
                let content = match std::fs::read_to_string(&path) {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                let Some(patterns) = parse_frontmatter_paths(&content) else {
                    continue;
                };
                let source = path
                    .strip_prefix(&self.workspace)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
                out.push(ConditionalRule {
                    source,
                    patterns,
                    content: strip_frontmatter(&content),
                });
            }
        }
    }

    /// 读取单个文件并递归展开 `@include`；按规范化路径去重、深度受限。
    fn process_file(
        &self,
        path: &Path,
        processed: &mut HashSet<PathBuf>,
        out: &mut Vec<InstructionFile>,
        depth: usize,
    ) {
        if depth > self.max_include_depth {
            return;
        }
        let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if !processed.insert(canon) {
            return;
        }
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c.trim().to_string(),
            Err(_) => return,
        };
        if content.is_empty() {
            return;
        }
        out.push(InstructionFile {
            path: path.to_path_buf(),
            content: content.clone(),
        });

        // 展开 `@include`（相对包含文件所在目录解析）。
        for inc in self.extract_includes(&content, path) {
            self.process_file(&inc, processed, out, depth + 1);
        }
    }

    /// 从内容中提取 `@path` 引用并解析为绝对路径（对齐 claude-code `extractIncludePathsFromTokens`）。
    fn extract_includes(&self, content: &str, base: &Path) -> Vec<PathBuf> {
        let base_dir = base.parent().unwrap_or_else(|| Path::new("."));
        let mut out: Vec<PathBuf> = Vec::new();
        let include_re = regex::Regex::new(r"(?:^|\s)@([^\s\\]+)")
            .unwrap_or_else(|_| regex::Regex::new(r"$^").unwrap_or_else(|_| unreachable!()));
        for caps in include_re.captures_iter(content) {
            let mut path = caps[1].to_string();
            // 去 fragment（#heading）。
            if let Some(hash) = path.find('#') {
                path.truncate(hash);
            }
            if path.is_empty() {
                continue;
            }
            // 仅接受相对/绝对路径形态（对齐 claude-code 的 isValidPath 判定）。
            let is_valid = path.starts_with("./")
                || path.starts_with('/')
                || (path
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
                    .unwrap_or(false)
                    && !path.starts_with('@'));
            if !is_valid || path.starts_with('@') {
                continue;
            }
            let resolved = if path.starts_with('/') {
                PathBuf::from(&path)
            } else {
                base_dir.join(&path)
            };
            out.push(resolved);
        }
        out
    }
}

/// 指令分节名（与 `SystemPromptBuilder::add_section` 的 name 对应，用于去重）。
pub const INSTRUCTIONS_SECTION: &str = "instructions";

/// 解析 frontmatter 中的 `paths:` 字段（对齐 claude-code `parseFrontmatterPaths`）。
///
/// 返回 `Some(patterns)` 当且仅当存在非空、非全部 match-all（`**`）的路径模式。
/// `paths` 支持 YAML 列表或逗号分隔，条目去除 `/**` 后缀（库语义：`path` 同时匹配自身
/// 及内部所有内容）。
fn parse_frontmatter_paths(content: &str) -> Option<Vec<String>> {
    // 提取首个 `---` 包裹的 frontmatter 块。
    let body = content.strip_prefix("---")?;
    let end = body.find("---")?;
    let fm = &body[..end];

    let mut patterns: Vec<String> = Vec::new();
    for line in fm.lines() {
        let line = line.trim();
        // 支持 `paths:` 列表项（`paths:` 或 `- item`）。
        let val = if let Some(v) = line.strip_prefix("paths:") {
            v.trim()
        } else if let Some(v) = line.strip_prefix("- ") {
            v.trim()
        } else {
            continue;
        };
        // 逗号或空格分隔多个模式。
        for p in val
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|s| !s.is_empty())
        {
            let p = p.strip_suffix("/**").unwrap_or(p);
            patterns.push(p.to_string());
        }
    }
    // 去重；空或全 `**` 视为 match-all（无 globs）。
    patterns.retain(|p| !p.is_empty() && p != "**");
    patterns.sort();
    patterns.dedup();
    if patterns.is_empty() {
        None
    } else {
        Some(patterns)
    }
}

/// 剥离首个 `---` frontmatter 块，返回正文（无 frontmatter 时原样去首尾空白）。
fn strip_frontmatter(content: &str) -> String {
    let Some(body) = content.strip_prefix("---") else {
        return content.trim().to_string();
    };
    let Some(end) = body.find("---") else {
        return content.trim().to_string();
    };
    body[end + 3..].trim().to_string()
}

/// 条件规则模式匹配（与 [`parse_frontmatter_paths`] 的 `/**` 剥离语义配套：
/// pattern 匹配「自身及内部所有内容」）。
///
/// 双侧统一正斜杠、去前导 `./` 与尾随 `/`；`rel == pattern` 或 `rel` 位于
/// `pattern/` 之下视为命中；空 pattern（原 `/**` match-all）命中一切。
pub fn rule_matches(pattern: &str, rel: &str) -> bool {
    let norm = |s: &str| {
        s.replace('\\', "/")
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string()
    };
    let pattern = norm(pattern);
    let rel = norm(rel);
    if pattern.is_empty() {
        return true;
    }
    rel == pattern || rel.starts_with(&format!("{pattern}/"))
}

/// 条件规则匹配器：把 [`InstructionsLoader::conditional_rules`] 的规则清单与
/// 工作区根组合，按工具触达的文件路径匹配命中规则（无状态匹配，命中后的
/// 注入与去重由调用方负责）。
pub struct WorkspaceRuleMatcher {
    workspace: PathBuf,
    rules: Vec<ConditionalRule>,
}

impl WorkspaceRuleMatcher {
    /// 构造匹配器（`data_dir` / `workspace` 语义同 [`InstructionsLoader::new`]）。
    pub fn new(data_dir: impl Into<PathBuf>, workspace: impl Into<PathBuf>) -> Self {
        let workspace = workspace.into();
        let loader = InstructionsLoader::new(data_dir, &workspace);
        Self {
            workspace,
            rules: loader.conditional_rules(),
        }
    }

    /// 是否存在条件规则（供装配点跳过空注册）。
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// 把原始路径字符串归一为工作区相对路径（正斜杠）；越界 / 不可解析返回 `None`。
    ///
    /// 含 `*` 的 glob 串取其 `*` 前的目录前缀参与匹配（宁滥勿缺：漏配的代价
    /// 高于误配，调用方去重抑制重复噪音）。
    fn workspace_relative(&self, raw: &str) -> Option<String> {
        let raw = raw.trim().trim_matches('"');
        if raw.is_empty() {
            return None;
        }
        if raw.contains('*') {
            let base = raw.split(['*', '[', '{']).next().unwrap_or("");
            let base = base.trim_end_matches(['/', '\\']);
            return if base.is_empty() {
                None
            } else {
                Some(base.to_string())
            };
        }
        let candidate = Path::new(raw);
        let abs = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            self.workspace.join(candidate)
        };
        let rel = abs.strip_prefix(&self.workspace).ok()?;
        let rel = rel.to_string_lossy().replace('\\', "/");
        if rel.is_empty() {
            None
        } else {
            Some(rel)
        }
    }

    /// 匹配工具触达的文件路径，返回命中的条件规则（同路径重复命中去重）。
    pub fn matching_rules(&self, raw_paths: &[String]) -> Vec<ProjectRuleHit> {
        let mut hits: Vec<ProjectRuleHit> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for raw in raw_paths {
            let Some(rel) = self.workspace_relative(raw) else {
                continue;
            };
            for rule in &self.rules {
                if seen.contains(&rule.source) {
                    continue;
                }
                if rule.patterns.iter().any(|p| rule_matches(p, &rel)) {
                    seen.insert(rule.source.clone());
                    hits.push(ProjectRuleHit {
                        id: rule.source.clone(),
                        source: rule.source.clone(),
                        content: rule.content.clone(),
                    });
                }
            }
        }
        hits
    }
}

/// 条件规则命中条目（规则来源 + 注入内容）。
pub struct ProjectRuleHit {
    /// 规则唯一 id（与来源路径相同）。
    pub id: String,
    /// 规则来源（`.ava/rules/*.md` 相对路径）。
    pub source: String,
    /// 规则正文（frontmatter 已剥离）。
    pub content: String,
}

#[cfg(test)]
#[path = "instructions_tests.rs"]
mod tests;
