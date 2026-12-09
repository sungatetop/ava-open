//! `journal` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;

fn params(prompt: &str) -> AgentRunParams {
    AgentRunParams {
        prompt: prompt.to_string(),
        agent_type: Some("explore".to_string()),
        model: None,
        max_tokens: None,
        max_turns: None,
        structured_output: None,
        label: Some("展示标签".to_string()),
        phase: Some("调研".to_string()),
        isolation: None,
    }
}

#[test]
fn key_ignores_display_fields_and_depends_on_prompt() {
    let base = agent_call_key(&params("hello"));
    let relabeled = AgentRunParams {
        label: Some("另一个标签".to_string()),
        phase: None,
        ..params("hello")
    };
    let other_prompt = agent_call_key(&params("world"));
    assert_eq!(base, agent_call_key(&relabeled));
    assert_ne!(base, other_prompt);
}

#[tokio::test]
async fn in_memory_store_round_trips() {
    let store = InMemoryJournalStore::new();
    let entry = JournalEntry {
        key: "k".to_string(),
        seq: 0,
        result: AgentRunResult::Skipped,
    };
    store.append("run", entry.clone()).await;
    store.append("other", entry.clone()).await;
    assert_eq!(store.read("run").await, vec![entry]);
    store.rewrite("run", Vec::new()).await;
    assert!(store.read("run").await.is_empty());
}

fn file_entry(key: &str, seq: u64) -> JournalEntry {
    JournalEntry {
        key: key.to_string(),
        seq,
        result: AgentRunResult::Ok {
            output: serde_json::json!("out"),
            output_tokens: 1,
            token_count: 1,
            tool_count: 0,
            model: None,
        },
    }
}

#[tokio::test]
async fn file_store_round_trips_and_rewrites_atomically() {
    let root = std::env::temp_dir().join(format!("ava_workflow_journal_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = FileJournalStore::new(&root);
    let (entry_a, entry_b, entry_c) = (
        file_entry("k1", 0),
        file_entry("k2", 1),
        file_entry("k3", 0),
    );

    store.append("run-a", entry_a.clone()).await;
    store.append("run-a", entry_b.clone()).await;
    store.append("run-b", entry_c.clone()).await;
    assert_eq!(store.read("run-a").await, vec![entry_a.clone(), entry_b.clone()]);
    assert_eq!(store.read("run-b").await, vec![entry_c.clone()]);
    assert!(store.read("missing").await.is_empty());

    store.rewrite("run-a", vec![entry_a.clone()]).await;
    assert_eq!(store.read("run-a").await, vec![entry_a]);
    assert!(!root.join("run-a").join("journal.jsonl.tmp").exists());

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn file_store_rejects_unsafe_run_ids() {
    let root = std::env::temp_dir().join(format!("ava_workflow_journal_safe_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = FileJournalStore::new(&root);
    let entry = file_entry("k", 0);

    store.append("../escape", entry).await;
    assert!(store.read("../escape").await.is_empty());
    assert!(!root.exists(), "invalid run_id must not touch the filesystem");

    let _ = std::fs::remove_dir_all(&root);
}
