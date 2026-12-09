//! `prompt` 模块单元测试（提示词契约：工具面 + 名册 + 纪律章节 + 覆盖文件）。

use super::{agents_section, system_prompt, DISCIPLINE_FILE};
use ava_harness::transcript::UserPartition;
use ava_toolkit::{ExpertDef, ExpertSource};
use serial_test::serial;
use std::fs;
use std::path::Path;

/// 测试统一按公共根分区（未登录语义）。
fn public(dir: &Path) -> UserPartition {
    UserPartition::public(dir)
}

/// 构造名册测试条目（agent_type 必填，其余按需）。
fn roster_def(agent_type: &str) -> ExpertDef {
    ExpertDef {
        id: format!("id-{agent_type}"),
        agent_type: agent_type.to_string(),
        agent_name: "无名".to_string(),
        agent_role: "Rust 编程专家".to_string(),
        agent_background: "擅长系统编程".to_string(),
        traits: vec![],
        domain: Some("后端开发".to_string()),
        avatar: None,
        skills: vec![],
        tools: vec![],
        when_to_use: Some("Rust 相关任务".to_string()),
        source: ExpertSource::BuiltIn,
    }
}

#[test]
#[serial]
fn default_prompt_contains_tools_and_discipline() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_default_{}", std::process::id()));
    let prompt = system_prompt(&public(&dir), &dir, None, &agents_section(&[]));
    // 工具面提及（五件 scoped 工具的核心两件 + 代批件）。
    assert!(prompt.contains("create_session"));
    assert!(prompt.contains("send_message_to_session"));
    assert!(prompt.contains("resolve_approval"));
    assert!(prompt.contains("send_message_to_user"));
    // 纪律三条款就位，锚点已替换。
    assert!(prompt.contains("允许代批"));
    assert!(prompt.contains("禁止代批"));
    assert!(prompt.contains("不确定即升级"));
    assert!(!prompt.contains("<<BUTLER_DISCIPLINE>>"), "锚点不得残留");
    // 用户身份锚点已替换为具体用户名（活跃用户昵称或 OS 账号兜底），第一人称表达纪律就位。
    assert!(!prompt.contains("<<BUTLER_USER>>"), "用户锚点不得残留");
    assert!(!prompt.contains("<<BUTLER_AGENTS>>"), "名册锚点不得残留");
    assert!(prompt.contains("第一人称"));
    assert!(prompt.contains("表达与执行分离"));
    // 空名册显式声明回退主智能体（§2.2）。
    assert!(prompt.contains("广场暂无可用专家"));
    // 续派投递策略纪律：三种 mode 的判断依据须在提示词中（不只靠工具 description）。
    assert!(prompt.contains("续派投递策略纪律"));
    assert!(prompt.contains("queue（缺省"));
    assert!(prompt.contains("steer（立即插话"));
    assert!(prompt.contains("restart（中止当前回合"));
    assert!(prompt.contains("拿不准时先用 steer 纠偏"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn auto_proposal_state_is_injected_into_proposal_discipline() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_auto_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // 缺省关闭：一律先提案等授权。
    let off = system_prompt(&public(&dir), &dir, None, &agents_section(&[]));
    assert!(off.contains("机会提案纪律"));
    assert!(
        off.contains("未开启——所有提案都必须先送达用户并等其授权"),
        "{off}"
    );
    assert!(!off.contains("<<BUTLER_AUTO_PROPOSAL>>"), "锚点须被替换");

    // 开启且限定类别：清单内可直接做，清单外仍須请示。
    let store = crate::butler::attention::AttentionStore::new_in(&public(&dir));
    store
        .mutate(|s| {
            s.auto_proposal = Some(crate::butler::attention::AutoProposal {
                enabled: true,
                categories: vec!["依赖升级".to_string(), "测试补全".to_string()],
            });
            Ok(())
        })
        .expect("写一次性授权");
    let on = system_prompt(&public(&dir), &dir, None, &agents_section(&[]));
    assert!(
        on.contains("已开启，仅限类别【依赖升级、测试补全】"),
        "开启后须告知可直达类别: {on}"
    );
    assert!(on.contains("清单外仍须先提案请示"));
    // enabled=false 视为关闭（不因残留类别而放行）。
    store
        .mutate(|s| {
            s.auto_proposal = Some(crate::butler::attention::AutoProposal {
                enabled: false,
                categories: vec!["依赖升级".to_string()],
            });
            Ok(())
        })
        .expect("关闭一次性授权");
    assert!(system_prompt(&public(&dir), &dir, None, &agents_section(&[])).contains("未开启"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn goal_decomposition_discipline_is_injected() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_a3_{}", std::process::id()));
    let prompt = system_prompt(&public(&dir), &dir, None, "");
    // 立项三步 + initiative 归属 + 同立项硬顶 + 收口 + 不自建 worker goal。
    assert!(prompt.contains("目标分解纪律"));
    assert!(prompt.contains("CreateGoal"));
    assert!(prompt.contains("initiative"));
    assert!(prompt.contains("最多 5 个"));
    assert!(prompt.contains("UpdateGoal(blocked)"));
    assert!(prompt.contains("不会自动续跑"));
    assert!(prompt.contains("不要要求 worker 自建 goal"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn user_label_overrides_os_name() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_user_label_{}", std::process::id()));
    let prompt = system_prompt(&public(&dir), &dir, Some("小李"), "");
    assert!(prompt.contains("小李"), "个人中心昵称注入提示词");
    assert!(!prompt.contains("<<BUTLER_USER>>"), "锚点已替换");
    // 空白昵称视同未提供，回退 OS 账号。
    let fallback = system_prompt(&public(&dir), &dir, Some("   "), "");
    assert!(
        !fallback.contains("<<BUTLER_USER>>") && !fallback.contains("小李"),
        "空白昵称回退兜底账号"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn discipline_file_overrides_whole_section() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_override_{}", std::process::id()));
    fs::create_dir_all(dir.join(crate::butler::BUTLER_DIR)).unwrap();
    fs::write(
        dir.join(crate::butler::BUTLER_DIR).join(DISCIPLINE_FILE),
        "纪律（覆盖）：一律升级，不代批。",
    )
    .unwrap();
    let prompt = system_prompt(&public(&dir), &dir, None, "");
    assert!(prompt.contains("一律升级，不代批"), "覆盖章节生效");
    assert!(!prompt.contains("允许代批"), "内置纪律被整章替换");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[serial]
fn missing_data_dir_falls_back_to_builtin_discipline() {
    let dir = Path::new("Z:\\ava_definitely_missing_prompt_dir");
    let prompt = system_prompt(&public(dir), dir, None, "");
    assert!(prompt.contains("允许代批"));
}

#[test]
#[serial]
fn active_workspace_is_injected_into_workspace_discipline() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_workspace_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // 未选择激活工作空间：章节就位、锚点已替换、文案声明「未选择」。
    let none = system_prompt(&public(&dir), &dir, None, "");
    assert!(none.contains("工作空间感知纪律"));
    assert!(
        !none.contains("<<BUTLER_WORKSPACE>>"),
        "工作空间锚点不得残留"
    );
    assert!(
        none.contains("未选择（此时派发任务必须显式传 workspace"),
        "{none}"
    );
    assert!(none.contains("[工作空间切换]"), "切换纪律须写明信件语义");

    // 写入激活工作空间：目录名与完整路径进入提示词。
    let ws = dir.join("MyProject");
    fs::create_dir_all(&ws).unwrap();
    let ws_path = ws.to_string_lossy().to_string();
    fs::write(
        dir.join(crate::butler::ACTIVE_WORKSPACE_FILE),
        serde_json::to_string(&Some(ws_path.clone())).unwrap(),
    )
    .unwrap();
    let some = system_prompt(&public(&dir), &dir, None, "");
    assert!(some.contains(&ws_path), "提示词须含激活路径: {some}");
    assert!(some.contains("「MyProject」（"), "须含目录名: {some}");
    assert!(!some.contains("<<BUTLER_WORKSPACE>>"), "锚点已替换");
    assert!(
        !some.contains("未选择（此时派发任务"),
        "有激活工作空间时不应出现未选择文案"
    );
    let _ = fs::remove_dir_all(&dir);
}

// ── 专家名册章节（§2.2 派发选型）────────────────────────────────

#[test]
#[serial]
fn agents_section_empty_declares_fallback() {
    assert_eq!(
        agents_section(&[]),
        "(广场暂无可用专家：一律省略 agent_type，由通用 worker 承接)"
    );
    // 无 agent_type 的脏数据行视同空名册。
    assert!(agents_section(&[roster_def("  ")]).contains("广场暂无可用专家"));
}

#[test]
#[serial]
fn agents_section_lists_expert_rows() {
    let md = agents_section(&[roster_def("rust-expert")]);
    assert!(md.contains("当前可用专家名册"));
    assert!(md.contains("- rust-expert｜Rust 编程专家（领域：后端开发）——适用：Rust 相关任务"));
    assert!(!md.contains("<<BUTLER_AGENTS>>"));
}

#[test]
#[serial]
fn agents_section_truncates_over_roster_max() {
    let defs: Vec<ExpertDef> = (0..25).map(|i| roster_def(&format!("agent-{i}"))).collect();
    let md = agents_section(&defs);
    assert!(md.contains("- agent-19｜"), "前 20 条注入");
    assert!(!md.contains("- agent-20｜"), "超限截断");
    assert!(md.contains("其余 5 位专家略"));
}

#[test]
#[serial]
fn system_prompt_embeds_agents_md() {
    let dir = std::env::temp_dir().join(format!("ava_prompt_agents_{}", std::process::id()));
    let prompt = system_prompt(
        &public(&dir),
        &dir,
        None,
        &agents_section(&[roster_def("rust-expert")]),
    );
    assert!(
        prompt.contains("- rust-expert｜Rust 编程专家"),
        "名册注入提示词"
    );
    assert!(!prompt.contains("<<BUTLER_AGENTS>>"), "名册锚点已替换");
    let _ = fs::remove_dir_all(&dir);
}
