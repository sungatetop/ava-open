//! `agents` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use serial_test::serial;

fn sample_def() -> AgentDef {
    AgentDef {
        id: "agent_test".into(),
        agent_type: "agent_test".into(),
        agent_name: "测试专家".into(),
        agent_role: "测试工程师".into(),
        agent_background: "擅长编写测试用例。".into(),
        traits: vec!["严谨".into(), "细致".into()],
        domain: Some("软件开发".into()),
        avatar: None,
        skills: Vec::new(),
        tools: Vec::new(),
        when_to_use: None,
        source: AgentSource::User,
        created_at: "2026-08-22T00:00:00Z".into(),
    }
}

#[test]
#[serial]
fn compile_system_prompt_joins_static_sections() {
    let def = sample_def();
    let p = compile_system_prompt(&def);
    assert!(p.contains("你是测试工程师"));
    assert!(p.contains("名为测试专家"));
    assert!(p.contains("擅长编写测试用例"));
    assert!(p.contains("特质：严谨、细致"));
    assert!(p.contains("领域：软件开发"));
}

#[test]
#[serial]
fn source_builtin_is_not_deletable() {
    let def = AgentDef {
        source: AgentSource::BuiltIn,
        ..sample_def()
    };
    assert_eq!(def.source, AgentSource::BuiltIn);
    // 内置保护逻辑由 delete() 校验 source 实现，此处验证枚举可比较。
    assert!(def.source != AgentSource::User);
}

#[test]
#[serial]
fn builtin_agent_update_is_rejected() {
    let dir = std::env::temp_dir().join(format!("ava_server_agents_update_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mgr = AgentManager::new(&dir);
    let builtin = mgr
        .list(None)
        .into_iter()
        .find(|a| a.source == AgentSource::BuiltIn)
        .expect("seed 内置智能体应存在");
    let input = AgentInput {
        agent_name: "改名尝试".into(),
        agent_role: "角色".into(),
        agent_background: String::new(),
        traits: vec![],
        domain: None,
        avatar: None,
        skills: vec![],
        tools: vec![],
        when_to_use: None,
    };
    // 内置智能体拒绝更新。
    assert_eq!(
        mgr.update(&builtin.agent_type, input.clone()).unwrap_err(),
        "内置智能体不可编辑"
    );
    // 自定义智能体可更新。
    let created = mgr
        .create(AgentInput {
            agent_name: "自定义智能体".into(),
            agent_role: "助手".into(),
            ..input.clone()
        })
        .unwrap();
    let updated = mgr
        .update(
            &created.agent_type,
            AgentInput {
                agent_name: "自定义智能体2".into(),
                agent_role: "助手2".into(),
                ..input
            },
        )
        .unwrap();
    assert_eq!(updated.agent_name, "自定义智能体2");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn create_with_unique_name_appends_smallest_suffix() {
    let dir = std::env::temp_dir().join(format!("ava_server_agents_unique_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mgr = AgentManager::new(&dir);
    let input = |name: &str| AgentInput {
        agent_name: name.into(),
        agent_role: "参与者".into(),
        agent_background: "背景".into(),
        traits: vec![],
        domain: None,
        avatar: None,
        skills: vec![],
        tools: vec![],
        when_to_use: None,
    };

    // 首次：原名可用。
    let first = mgr.create_with_unique_name(input("林知远")).unwrap();
    assert_eq!(first.agent_name, "林知远");
    assert_eq!(first.source, AgentSource::User);

    // 第二次：追加最小可用序号 2。
    let second = mgr.create_with_unique_name(input("林知远")).unwrap();
    assert_eq!(second.agent_name, "林知远2");

    // 第三次：序号 3。
    let third = mgr.create_with_unique_name(input("林知远")).unwrap();
    assert_eq!(third.agent_name, "林知远3");

    // 三条都在广场，agent_type 互不相同。
    let names: Vec<String> = mgr
        .list(Some(AgentSource::User))
        .into_iter()
        .map(|a| a.agent_name)
        .collect();
    assert!(names.contains(&"林知远".to_string()));
    assert!(names.contains(&"林知远2".to_string()));
    assert!(names.contains(&"林知远3".to_string()));
    assert_ne!(first.agent_type, second.agent_type);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn create_rejects_duplicate_name() {
    let dir = std::env::temp_dir().join(format!("ava_server_agents_dup_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mgr = AgentManager::new(&dir);
    let input = AgentInput {
        agent_name: "重名专家".into(),
        agent_role: "参与者".into(),
        agent_background: String::new(),
        traits: vec![],
        domain: None,
        avatar: None,
        skills: vec![],
        tools: vec![],
        when_to_use: None,
    };
    mgr.create(input.clone()).unwrap();
    assert_eq!(mgr.create(input).unwrap_err(), "同名智能体已存在");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn from_expert_maps_all_fields() {
    let expert = ava_toolkit::ExpertDef {
        id: "agent_x".into(),
        agent_type: "agent_x".into(),
        agent_name: "测试专家".into(),
        agent_role: "测试工程师".into(),
        agent_background: "擅长测试。".into(),
        traits: vec!["严谨".into()],
        domain: Some("软件开发".into()),
        avatar: Some("robot".into()),
        skills: vec!["rust".into()],
        tools: vec![],
        when_to_use: Some("测试相关".into()),
        source: ava_toolkit::ExpertSource::User,
    };
    let def = AgentDef::from_expert(expert);
    assert_eq!(
        def,
        AgentDef {
            id: "agent_x".into(),
            agent_type: "agent_x".into(),
            agent_name: "测试专家".into(),
            agent_role: "测试工程师".into(),
            agent_background: "擅长测试。".into(),
            traits: vec!["严谨".into()],
            domain: Some("软件开发".into()),
            avatar: Some("robot".into()),
            skills: vec!["rust".into()],
            tools: vec![],
            when_to_use: Some("测试相关".into()),
            source: AgentSource::User,
            created_at: String::new(),
        }
    );
}
