//! `search` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::skills::model::SkillContext;

fn skill(name: &str, desc: &str, when: &str, tools: &[&str]) -> Skill {
    Skill {
        name: name.to_string(),
        description: desc.to_string(),
        instructions: String::new(),
        path: String::new(),
        allowed_tools: tools.iter().map(std::string::ToString::to_string).collect(),
        context: SkillContext::Inline,
        when_to_use: when.to_string(),
        hooks: crate::hooks::HooksConfig::default(),
    }
}

// ---------- tokenize ----------

#[test]
fn tokenize_cjk_emits_adjacent_bigrams() {
    assert_eq!(tokenize("搜索技能"), vec!["搜索", "索技", "技能"]);
    // CJK 段被 ASCII 打断：各段独立成 bigram。
    assert_eq!(tokenize("生成PDF文档"), vec!["生成", "pdf", "文档"]);
    // 单个 CJK 字不产出 bigram。
    assert_eq!(tokenize("中"), Vec::<String>::new());
}

#[test]
fn tokenize_ascii_words_strip_and_filter_stop_words() {
    // "the" 为停用词；首尾 `-_` 去除。
    assert_eq!(tokenize("The Testing-words_"), vec!["testing-words"]);
    assert_eq!(tokenize("__a-b__"), vec!["a-b"]);
    // 非 [a-z0-9-_] 字符为分隔。
    assert_eq!(tokenize("foo.bar baz!"), vec!["foo", "bar", "baz"]);
    assert_eq!(tokenize("use the to of"), Vec::<String>::new());
}

#[test]
fn stop_words_cover_ts_table() {
    // 停用词表：代表性词在表内，普通词不在。
    for w in ["the", "use", "using", "used", "while", "because", "whom", "ought"] {
        assert!(is_stop_word(w), "{w} should be a stop word");
    }
    for w in ["search", "skill", "review", "format", "class", "run"] {
        assert!(!is_stop_word(w), "{w} should not be a stop word");
    }
}

// ---------- stem ----------

#[test]
fn stem_matches_ts_suffix_chain() {
    assert_eq!(stem("running"), "runn");
    assert_eq!(stem("function"), "func");
    assert_eq!(stem("action"), "ac"); // 去除 `tion` 后缀（4 字符）的实际结果。
    assert_eq!(stem("kindness"), "kind");
    assert_eq!(stem("payment"), "pay");
    assert_eq!(stem("builders"), "builder");
    assert_eq!(stem("builder"), "build");
    assert_eq!(stem("boxes"), "box");
    assert_eq!(stem("cats"), "cat");
    assert_eq!(stem("class"), "class");
    assert_eq!(stem("jumped"), "jump");
    assert_eq!(stem("quickly"), "quick");
    // 长度门槛不满足时原样返回。
    assert_eq!(stem("is"), "is");
    assert_eq!(stem("red"), "red");
}

#[test]
fn stem_returns_cjk_unchanged() {
    assert_eq!(stem("搜索"), "搜索");
    assert_eq!(stem("中文技能"), "中文技能");
}

#[test]
fn tokenize_and_stem_composes() {
    assert_eq!(tokenize_and_stem("Running Builders"), vec!["runn", "builder"]);
}

// ---------- 加权 TF / IDF / 余弦 ----------

#[test]
fn weighted_tf_normalizes_within_field_and_takes_max_across_fields() {
    let a = vec!["a".to_string(), "a".to_string(), "b".to_string()];
    let b = vec!["a".to_string(), "c".to_string()];
    let tf = compute_weighted_tf(&[(a.as_slice(), 3.0), (b.as_slice(), 1.0)]);
    // 字段 1：a 出现 2/2 → 3.0；b 1/2 → 1.5。字段 2：a 1/1 → 1.0（取 max 仍 3.0）；c → 1.0。
    assert_eq!(tf["a"], 3.0);
    assert_eq!(tf["b"], 1.5);
    assert_eq!(tf["c"], 1.0);
}

#[test]
fn idf_is_natural_log_of_n_over_df() {
    let entries = vec![
        skill_index_entry(&skill("one", "x y", "", &[])),
        skill_index_entry(&skill("two", "y", "", &[])),
    ];
    let idf = compute_idf(&entries);
    assert_eq!(idf["x"], 2.0f64.ln());
    assert_eq!(idf["y"], 0.0); // df = N
}

#[test]
fn cosine_similarity_basics() {
    let mut q = HashMap::new();
    q.insert("a".to_string(), 1.0);
    let mut same = HashMap::new();
    same.insert("a".to_string(), 1.0);
    let mut ortho = HashMap::new();
    ortho.insert("b".to_string(), 1.0);
    assert_eq!(cosine_similarity(&q, &same), 1.0);
    assert_eq!(cosine_similarity(&q, &ortho), 0.0);
    assert_eq!(cosine_similarity(&q, &HashMap::new()), 0.0);
}

// ---------- 索引构建 ----------

#[test]
fn index_entry_includes_hyphen_parts_with_name_weight() {
    let idx = build_skill_index(&[&skill("pdf-export", "d", "", &[])]);
    assert_eq!(idx.len(), 1);
    assert_eq!(idx[0].normalized_name, "pdf export");
    // 名字段含原词 + 拆分段：pdf / export 均以 name 权重进入 tf_vector。
    for t in ["pdf-export", "pdf", "export"] {
        assert!(idx[0].tf_vector.contains_key(t), "missing {t}");
    }
    // 单条目索引：所有 idf = ln(1) = 0 → tf 向量全 0。
    assert!(idx[0].tf_vector.values().all(|v| *v == 0.0));
}

#[test]
fn index_entry_includes_allowed_tools_tokens() {
    let idx = build_skill_index(&[&skill("t", "d", "", &["EditFile", "grep"])]);
    // allowed-tools join 后分词："editfile grep"。
    assert!(idx[0].tf_vector.contains_key("editfile"));
    assert!(idx[0].tf_vector.contains_key("grep"));
}

// ---------- search_skills ----------

/// 双技能索引：pdf-export 与 code-review（词干/字段加权有区分度）。
fn two_skill_index() -> Vec<SkillIndexEntry> {
    let skills = [
        skill("pdf-export", "Export documents to PDF files", "Use when exporting documents", &[]),
        skill("code-review", "Review code for issues", "", &[]),
    ];
    let refs: Vec<&Skill> = skills.iter().collect();
    build_skill_index(&refs)
}

#[test]
fn search_ranks_matching_skill_first() {
    let idx = two_skill_index();
    let results = search_skills("export pdf", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "pdf-export");
    assert!(results[0].score >= DISPLAY_MIN_SCORE);
}

#[test]
fn search_name_full_match_floors_at_0_75() {
    let idx = two_skill_index();
    // query 含归一化名 "code review"（≥4 字符）→ 保底 0.75。
    let results = search_skills("please do a code review", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "code-review");
    assert!(results[0].score >= 0.75);
}

#[test]
fn search_hyphenated_query_matches_normalized_name() {
    let idx = two_skill_index();
    // query 中 `-` 归一为空格后命中名字 → 保底生效。
    let results = search_skills("code-review", &idx, DEFAULT_SEARCH_LIMIT);
    assert_eq!(results[0].name, "code-review");
    assert!(results[0].score >= 0.75);
}

#[test]
fn search_name_fallback_requires_min_length() {
    // 名字 <4 字符：query 含名字子串也不触发 0.75 保底
    // （"abab" 非名字词元，仅 description 弱匹配 → 得分远低于 0.75）。
    let skills = [
        skill("ab", "Review code for issues", "", &[]),
        skill("wxyz", "Totally unrelated stuff", "", &[]),
    ];
    let refs: Vec<&Skill> = skills.iter().collect();
    let idx = build_skill_index(&refs);
    let results = search_skills("please abab review", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(results.iter().all(|r| r.score < 0.75));

    // 对照：名字 ≥4 字符且出现在 query → 保底 0.75（即使余弦为 0）。
    let skills = [skill("abcd", "Review code for issues", "", &[])];
    let refs: Vec<&Skill> = skills.iter().collect();
    let idx = build_skill_index(&refs);
    let results = search_skills("please do a abcd review", &idx, DEFAULT_SEARCH_LIMIT);
    assert_eq!(results[0].name, "abcd");
    assert!(results[0].score >= 0.75);
}

#[test]
fn search_cjk_gate_blocks_mismatch_on_english_library() {
    let idx = two_skill_index();
    // 中文 query 在纯英文索引上：bigram 零命中且无 ASCII 命中 → 全部置 0。
    assert!(search_skills("生成报表", &idx, DEFAULT_SEARCH_LIMIT).is_empty());
}

#[test]
fn search_cjk_matches_when_bigrams_hit() {
    let skills = [
        skill("中文文档", "处理中文文档的技能", "", &[]),
        skill("code-review", "Review code", "", &[]),
    ];
    let refs: Vec<&Skill> = skills.iter().collect();
    let idx = build_skill_index(&refs);
    // query bigram（中文/文文/文档）≥2 命中 → 保留。
    let results = search_skills("中文文档", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "中文文档");
}

#[test]
fn search_cjk_single_bigram_match_with_ascii_match_kept() {
    // 第二个技能保证 N≥2（单条目索引 idf 全为 ln(1)=0，余弦恒 0）。
    let skills = [
        skill("rust-guide", "Rust 入门指南 guide", "", &[]),
        skill("other", "something else entirely", "", &[]),
    ];
    let refs: Vec<&Skill> = skills.iter().collect();
    let idx = build_skill_index(&refs);
    // 仅 1 个 CJK bigram 命中但有 ASCII 命中 → 不置 0。
    let results = search_skills("rust 指南", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "rust-guide");
}

#[test]
fn search_threshold_and_limit_and_order() {
    let idx = two_skill_index();
    // 无关 query 低于阈值 → 空。
    assert!(search_skills("zzzqqq", &idx, DEFAULT_SEARCH_LIMIT).is_empty());
    // limit 截断。
    assert_eq!(search_skills("export", &idx, 1).len(), 1);
    // 降序。
    let results = search_skills("export pdf review", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(results.windows(2).all(|w| w[0].score >= w[1].score));
}

#[test]
fn search_empty_query_or_index_returns_empty() {
    let idx = two_skill_index();
    assert!(search_skills("", &idx, DEFAULT_SEARCH_LIMIT).is_empty());
    assert!(search_skills("   ", &idx, DEFAULT_SEARCH_LIMIT).is_empty());
    assert!(search_skills("pdf", &[], DEFAULT_SEARCH_LIMIT).is_empty());
    // 纯停用词 query 分词后为空。
    assert!(search_skills("the of and", &idx, DEFAULT_SEARCH_LIMIT).is_empty());
}

#[test]
fn search_when_to_use_field_contributes() {
    // when-to-use 命中词提升得分（权重 2.0，高于 description 1.0）。
    let skills = [
        skill("a-skill", "nothing relevant here", "editing files", &[]),
        skill("b-skill", "also nothing relevant", "", &[]),
    ];
    let refs: Vec<&Skill> = skills.iter().collect();
    let idx = build_skill_index(&refs);
    let results = search_skills("editing files", &idx, DEFAULT_SEARCH_LIMIT);
    assert!(!results.is_empty());
    assert_eq!(results[0].name, "a-skill");
}
