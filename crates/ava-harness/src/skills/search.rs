//! `search` — 技能检索核心（打分/分词/词干化）。
//!
//! TF-IDF 打分管线：
//! - 分词（[`tokenize`]）：小写化；ASCII `[a-z0-9-_]` 词（去首尾 `-_`、停用词过滤）；
//!   CJK（`\u4e00-\u9fff` + `\u3400-\u4dbf`）相邻双字 bigram。
//! - 轻量词干化（[`stem`]）：if-else 链 ing/tion/ness/ment/ers/er/es/s/ed/ly，逐项设长度门槛。
//! - 字段加权 TF（[`compute_weighted_tf`]）：name 3.0 / when-to-use 2.0 / description 1.0 /
//!   allowed-tools 0.3，字段内 `count/max` 归一、跨字段取 max。
//! - IDF（[`compute_idf`]）：`ln(N/df)`；余弦相似度（[`cosine_similarity`]）。
//! - 两条修正规则：名字全匹配保底 0.75（[`search_skills`]）；CJK 反误匹配门控
//!   （query 的 CJK bigram 命中 <2 且无 ASCII 命中 → 置 0，防止中文 query 在英文库上误匹配）。
//!
//! 纯函数、无 IO：索引由 [`crate::skills::manager::SkillLoader::search_index`] 从当前技能集构建。
//! 技能量级为几十，每次检索重建索引 <1ms——确定性优先，不做索引缓存（IO 已由
//! `SkillLoader` 指纹缓存兜底）。

use std::collections::{HashMap, HashSet};

use crate::skills::model::Skill;

/// 显示阈值：低于该分的结果不返回（默认 0.10）。
pub const DISPLAY_MIN_SCORE: f64 = 0.10;
/// 默认返回条数上限（5）。
pub const DEFAULT_SEARCH_LIMIT: usize = 5;
/// 名字全匹配保底的最低技能名长度。
const NAME_MATCH_MIN_LENGTH: usize = 4;
/// 名字全匹配保底分（得分不足时抬升至该值）。
const NAME_MATCH_SCORE: f64 = 0.75;
/// CJK 反误匹配门控：query 的 CJK bigram 至少命中该数。
const CJK_MIN_BIGRAM_MATCHES: usize = 2;

/// 字段权重（name / when-to-use / description / allowed-tools）。
const FIELD_WEIGHT_NAME: f64 = 3.0;
const FIELD_WEIGHT_WHEN_TO_USE: f64 = 2.0;
const FIELD_WEIGHT_DESCRIPTION: f64 = 1.0;
const FIELD_WEIGHT_ALLOWED_TOOLS: f64 = 0.3;

/// 停用词判定（129 项唯一集合；参考实现原表中 `used` 重复出现一次，集合语义等价）。
fn is_stop_word(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "the"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "have"
            | "has"
            | "had"
            | "do"
            | "does"
            | "did"
            | "will"
            | "would"
            | "could"
            | "should"
            | "may"
            | "might"
            | "shall"
            | "can"
            | "need"
            | "dare"
            | "ought"
            | "used"
            | "to"
            | "of"
            | "in"
            | "for"
            | "on"
            | "with"
            | "at"
            | "by"
            | "from"
            | "as"
            | "into"
            | "through"
            | "during"
            | "before"
            | "after"
            | "above"
            | "below"
            | "between"
            | "out"
            | "off"
            | "over"
            | "under"
            | "again"
            | "further"
            | "then"
            | "once"
            | "here"
            | "there"
            | "when"
            | "where"
            | "why"
            | "how"
            | "all"
            | "each"
            | "every"
            | "both"
            | "few"
            | "more"
            | "most"
            | "other"
            | "some"
            | "such"
            | "no"
            | "nor"
            | "not"
            | "only"
            | "own"
            | "same"
            | "so"
            | "than"
            | "too"
            | "very"
            | "just"
            | "because"
            | "but"
            | "and"
            | "or"
            | "if"
            | "while"
            | "this"
            | "that"
            | "these"
            | "those"
            | "it"
            | "its"
            | "i"
            | "me"
            | "my"
            | "we"
            | "our"
            | "you"
            | "your"
            | "he"
            | "him"
            | "his"
            | "she"
            | "her"
            | "they"
            | "them"
            | "their"
            | "what"
            | "which"
            | "who"
            | "whom"
            | "use"
            | "using"
    )
}

/// CJK 字符判定（\u4e00-\u9fff 与 \u3400-\u4dbf 两个区段）。
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{4e00}'..='\u{9fff}' | '\u{3400}'..='\u{4dbf}')
}

/// 分词：小写化后扫描——CJK 连续段产出全部相邻双字 bigram；
/// ASCII `[a-z0-9]` 起始的词收集 `[a-z0-9-_]`、去首尾 `-_`、过滤停用词；其余字符跳过。
pub fn tokenize(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_cjk(c) {
            let start = i;
            while i < chars.len() && is_cjk(chars[i]) {
                i += 1;
            }
            let run = &chars[start..i];
            for j in 0..run.len().saturating_sub(1) {
                tokens.push(run[j..j + 2].iter().collect());
            }
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_lowercase() || chars[i].is_ascii_digit() || chars[i] == '-' || chars[i] == '_')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let cleaned = word.trim_matches(['-', '_']);
            if !cleaned.is_empty() && !is_stop_word(cleaned) {
                tokens.push(cleaned.to_string());
            }
        } else {
            i += 1;
        }
    }
    tokens
}

/// 轻量词干化（if-else 后缀链，后缀与长度门槛逐项一致；CJK 词原样返回）。
pub fn stem(word: &str) -> String {
    if word.chars().next().is_some_and(is_cjk) {
        return word.to_string();
    }
    let s = word;
    // 后缀均为 ASCII，字节切片安全；长度门槛以字节计（词干化只作用于 ASCII 词）。
    if s.ends_with("ing") && s.len() > 5 {
        return s[..s.len() - 3].to_string();
    }
    if s.ends_with("tion") && s.len() > 5 {
        return s[..s.len() - 4].to_string();
    }
    if s.ends_with("ness") && s.len() > 5 {
        return s[..s.len() - 4].to_string();
    }
    if s.ends_with("ment") && s.len() > 5 {
        return s[..s.len() - 4].to_string();
    }
    if s.ends_with("ers") && s.len() > 4 {
        return s[..s.len() - 1].to_string();
    }
    if s.ends_with("er") && s.len() > 4 {
        return s[..s.len() - 2].to_string();
    }
    if s.ends_with("es") && s.len() > 4 {
        return s[..s.len() - 2].to_string();
    }
    if s.ends_with('s') && s.len() > 3 && !s.ends_with("ss") {
        return s[..s.len() - 1].to_string();
    }
    if s.ends_with("ed") && s.len() > 4 {
        return s[..s.len() - 2].to_string();
    }
    if s.ends_with("ly") && s.len() > 4 {
        return s[..s.len() - 2].to_string();
    }
    s.to_string()
}

/// 分词 + 词干化。
pub fn tokenize_and_stem(text: &str) -> Vec<String> {
    tokenize(text).into_iter().map(|t| stem(&t)).collect()
}

/// 技能索引条目（ava 以 `path` 对应技能目录，不携带命令模型的扩展字段）。
#[derive(Debug, Clone)]
pub struct SkillIndexEntry {
    pub name: String,
    /// 名字归一（小写、`-`/`_` → 空格），用于名字全匹配保底。
    pub normalized_name: String,
    pub description: String,
    pub when_to_use: String,
    /// 技能目录路径。
    pub path: String,
    /// 全字段词元的去重并集（用于 df/idf 统计）。
    pub tokens: Vec<String>,
    /// 字段加权 TF × IDF 向量（由 [`build_skill_index`] 填充）。
    pub tf_vector: HashMap<String, f64>,
}

/// 检索结果（name/description/score 三元组，M3 gap 管线
/// 与 HTTP 端点均以此为契约）。
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    pub name: String,
    pub description: String,
    pub score: f64,
}

/// 字段加权 TF：每字段统计词频、按 `count/max` 归一并
/// 乘以字段权重；同一词元跨字段取较大值。
pub fn compute_weighted_tf(fields: &[(&[String], f64)]) -> HashMap<String, f64> {
    let mut weighted: HashMap<String, f64> = HashMap::new();
    for (tokens, weight) in fields {
        let mut freq: HashMap<&str, usize> = HashMap::new();
        for t in tokens.iter() {
            *freq.entry(t.as_str()).or_insert(0) += 1;
        }
        let max = freq.values().copied().max().unwrap_or(1).max(1);
        for (term, count) in freq {
            let val = (count as f64 / max as f64) * weight;
            let existing = weighted.get(term).copied().unwrap_or(0.0);
            if val > existing {
                weighted.insert(term.to_string(), val);
            }
        }
    }
    weighted
}

/// IDF：`ln(N/df)`，df 为包含该词元的条目数。
pub fn compute_idf(index: &[SkillIndexEntry]) -> HashMap<String, f64> {
    let mut df: HashMap<&str, usize> = HashMap::new();
    for entry in index {
        let mut seen: HashSet<&str> = HashSet::new();
        for t in &entry.tokens {
            if seen.insert(t.as_str()) {
                *df.entry(t.as_str()).or_insert(0) += 1;
            }
        }
    }
    let n = index.len() as f64;
    df.into_iter()
        .map(|(term, count)| (term.to_string(), (n / count as f64).ln()))
        .collect()
}

/// 余弦相似度：分母为零时返回 0。
pub fn cosine_similarity(query_tfidf: &HashMap<String, f64>, doc_tfidf: &HashMap<String, f64>) -> f64 {
    let mut dot = 0.0;
    let mut norm_q = 0.0;
    let mut norm_d = 0.0;
    for (term, q_weight) in query_tfidf {
        let d_weight = doc_tfidf.get(term).copied().unwrap_or(0.0);
        dot += q_weight * d_weight;
        norm_q += q_weight * q_weight;
    }
    for d_weight in doc_tfidf.values() {
        norm_d += d_weight * d_weight;
    }
    let denom = norm_q.sqrt() * norm_d.sqrt();
    if denom == 0.0 { 0.0 } else { dot / denom }
}

/// 技能名归一：小写、`-`/`_` → 空格。
fn normalize_skill_name(name: &str) -> String {
    name.to_lowercase().replace(['-', '_'], " ")
}

/// 连字符名拆分：按 `-`/`_` 切分，保留 ≥3 字符的段。
fn split_hyphenated_name(name: &str) -> Vec<String> {
    name.to_lowercase()
        .split(['-', '_'])
        .filter(|p| p.chars().count() >= 3)
        .map(str::to_string)
        .collect()
}

/// 由单个技能构建索引条目：
/// 名字段 = `tokenize_and_stem(name)` + 连字符拆分段（词干化、去停用词），权重 3.0。
fn skill_index_entry(skill: &Skill) -> SkillIndexEntry {
    let name_tokens = tokenize_and_stem(&skill.name);
    let name_parts: Vec<String> = split_hyphenated_name(&skill.name)
        .into_iter()
        .map(|p| stem(&p))
        .filter(|t| !is_stop_word(t))
        .collect();
    let name_with_parts: Vec<String> = name_tokens.into_iter().chain(name_parts).collect();
    let when_tokens = tokenize_and_stem(&skill.when_to_use);
    let desc_tokens = tokenize_and_stem(&skill.description);
    let tools_tokens = tokenize_and_stem(&skill.allowed_tools.join(" "));

    let mut all_tokens: Vec<String> = Vec::new();
    for t in name_with_parts
        .iter()
        .chain(when_tokens.iter())
        .chain(desc_tokens.iter())
        .chain(tools_tokens.iter())
    {
        if !all_tokens.contains(t) {
            all_tokens.push(t.clone());
        }
    }

    let tf_vector = compute_weighted_tf(&[
        (name_with_parts.as_slice(), FIELD_WEIGHT_NAME),
        (when_tokens.as_slice(), FIELD_WEIGHT_WHEN_TO_USE),
        (desc_tokens.as_slice(), FIELD_WEIGHT_DESCRIPTION),
        (tools_tokens.as_slice(), FIELD_WEIGHT_ALLOWED_TOOLS),
    ]);

    SkillIndexEntry {
        name: skill.name.clone(),
        normalized_name: normalize_skill_name(&skill.name),
        description: skill.description.clone(),
        when_to_use: skill.when_to_use.clone(),
        path: skill.path.clone(),
        tokens: all_tokens,
        tf_vector,
    }
}

/// 由技能集构建检索索引（字段加权 TF × IDF）。
/// 调用方负责保证条目顺序确定（如按名字排序），以获得确定性的并列排序结果。
pub fn build_skill_index(skills: &[&Skill]) -> Vec<SkillIndexEntry> {
    let mut entries: Vec<SkillIndexEntry> = skills.iter().map(|s| skill_index_entry(s)).collect();
    let idf = compute_idf(&entries);
    for entry in &mut entries {
        for (term, tf) in entry.tf_vector.iter_mut() {
            *tf *= idf.get(term).copied().unwrap_or(0.0);
        }
    }
    entries
}

/// 检索技能：query TF-IDF → 余弦 → CJK 门控 → 名字保底 →
/// 阈值过滤 → 降序取 `limit`。
pub fn search_skills(query: &str, index: &[SkillIndexEntry], limit: usize) -> Vec<SearchResult> {
    if index.is_empty() || query.trim().is_empty() {
        return Vec::new();
    }
    let query_tokens = tokenize_and_stem(query);
    if query_tokens.is_empty() {
        return Vec::new();
    }

    let mut freq: HashMap<&str, usize> = HashMap::new();
    for t in &query_tokens {
        *freq.entry(t.as_str()).or_insert(0) += 1;
    }
    let max = freq.values().copied().max().unwrap_or(1).max(1);
    let idf = compute_idf(index);
    let query_tfidf: HashMap<String, f64> = freq
        .into_iter()
        .map(|(term, count)| {
            let tf = count as f64 / max as f64;
            (term.to_string(), tf * idf.get(term).copied().unwrap_or(0.0))
        })
        .collect();

    let is_cjk_token = |t: &str| t.chars().next().is_some_and(is_cjk);
    let query_cjk: Vec<String> =
        query_tokens.iter().filter(|t| is_cjk_token(t)).cloned().collect();
    let query_ascii: Vec<String> =
        query_tokens.iter().filter(|t| !is_cjk_token(t)).cloned().collect();
    let query_lower = query.to_lowercase().replace(['-', '_'], " ");

    let mut results: Vec<SearchResult> = Vec::new();
    for entry in index {
        let mut score = cosine_similarity(&query_tfidf, &entry.tf_vector);

        // CJK 反误匹配门控：CJK bigram 命中不足且无 ASCII 命中 → 置 0。
        if !query_cjk.is_empty() && score > 0.0 {
            let matching_cjk = query_cjk.iter().filter(|t| entry.tf_vector.contains_key(t.as_str())).count();
            if matching_cjk < CJK_MIN_BIGRAM_MATCHES {
                let has_ascii_match = query_ascii.iter().any(|t| entry.tf_vector.contains_key(t.as_str()));
                if !has_ascii_match {
                    score = 0.0;
                }
            }
        }

        // 名字全匹配保底：query 含归一化技能名且名字足够长 → 至少 0.75。
        if entry.name.chars().count() >= NAME_MATCH_MIN_LENGTH
            && query_lower.contains(&entry.normalized_name)
        {
            score = score.max(NAME_MATCH_SCORE);
        }

        if score >= DISPLAY_MIN_SCORE {
            results.push(SearchResult {
                name: entry.name.clone(),
                description: entry.description.clone(),
                score,
            });
        }
    }

    results.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    results.truncate(limit);
    results
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
