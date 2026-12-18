//! `migrate` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use crate::agent_team::model::{
    CoordMode, TeamDef, TeamIndex, TeamMode, TeamStatus, TeamSummary, WorkdirMode,
};
use serial_test::serial;

/// 临时数据根（按进程 id 隔离，测试结束清理）。
fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_team_migrate_{name}_{}", std::process::id()));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn summary(team_id: &str) -> TeamSummary {
    TeamSummary {
        team_id: team_id.to_string(),
        name: format!("团队{team_id}"),
        topic: "主题".into(),
        mode: TeamMode::Collaboration,
        status: TeamStatus::Idle,
        member_count: 1,
        created_at: "1000".into(),
    }
}

fn team_def(team_id: &str) -> TeamDef {
    TeamDef {
        team_id: team_id.to_string(),
        name: format!("团队{team_id}"),
        topic: "主题".into(),
        mode: TeamMode::Collaboration,
        coord_mode: CoordMode::Flat,
        members: Vec::new(),
        max_turns: 3,
        created_at: "t".into(),
        workspace_path: None,
        workdir_mode: WorkdirMode::TeamsSubdir,
        owner_uid: None,
    }
}

/// 旧版布局：`projects/<project-dir>/teams/`。
fn legacy_root(data_dir: &Path) -> PathBuf {
    let root = data_dir.join("projects").join("old-project").join("teams");
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
#[serial]
fn merges_legacy_teams_into_data_root_and_backfills_workspace() {
    let root = temp_root("merge");
    let data_dir = root.join("data");
    let ws = root.join("ws");
    let legacy = legacy_root(&data_dir);
    fs::create_dir_all(&legacy).unwrap();
    // legacy 直属 workspace 的 .teams 里有 team-a 的产物（用于回填归属）。
    fs::create_dir_all(ws.join(".teams").join("team-a")).unwrap();
    for team_id in ["team-a", "team-b"] {
        let dir = legacy.join(team_id);
        fs::create_dir_all(&dir).unwrap();
        let _ = write_json(&dir.join("team.json"), &team_def(team_id));
    }
    write_json(
        &legacy.join("teams.json"),
        &TeamIndex {
            teams: vec![summary("team-a"), summary("team-b")],
        },
    )
    .unwrap();

    let moved = migrate_legacy_teams(&data_dir, std::slice::from_ref(&ws)).unwrap();
    assert_eq!(moved, 2);

    // 全局索引合并两条，旧目录已清空。
    let index: TeamIndex = read_json(&data_dir.join("teams").join("teams.json")).unwrap();
    assert_eq!(index.teams.len(), 2);
    assert!(!legacy.exists());
    assert!(data_dir
        .join("teams")
        .join("team-a")
        .join("team.json")
        .exists());

    // 能在候选工作区找到 `.teams/<teamId>` 的团队回填归属；找不到的保持 None。
    let def_a: TeamDef =
        read_json(&data_dir.join("teams").join("team-a").join("team.json")).unwrap();
    assert_eq!(
        def_a.workspace_path.as_deref(),
        Some(ws.to_string_lossy().as_ref())
    );
    let def_b: TeamDef =
        read_json(&data_dir.join("teams").join("team-b").join("team.json")).unwrap();
    assert_eq!(def_b.workspace_path, None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn migration_is_idempotent_and_keeps_existing_entries() {
    let root = temp_root("idem");
    let data_dir = root.join("data");
    let legacy = legacy_root(&data_dir);
    fs::create_dir_all(&legacy).unwrap();
    write_json(
        &legacy.join("teams.json"),
        &TeamIndex {
            teams: vec![summary("team-a")],
        },
    )
    .unwrap();
    // 全局目录已有同名条目：迁移不得重复插入。
    fs::create_dir_all(data_dir.join("teams")).unwrap();
    write_json(
        &data_dir.join("teams").join("teams.json"),
        &TeamIndex {
            teams: vec![summary("team-a"), summary("team-b")],
        },
    )
    .unwrap();

    let moved = migrate_legacy_teams(&data_dir, &[]).unwrap();
    assert_eq!(moved, 0);
    let index: TeamIndex = read_json(&data_dir.join("teams").join("teams.json")).unwrap();
    assert_eq!(index.teams.len(), 2);
    assert!(!legacy.exists());

    // 再次执行：无旧数据，直接返回 0 且索引不变。
    assert_eq!(migrate_legacy_teams(&data_dir, &[]).unwrap(), 0);
    let index: TeamIndex = read_json(&data_dir.join("teams").join("teams.json")).unwrap();
    assert_eq!(index.teams.len(), 2);

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn normalizes_verbatim_prefix_of_existing_workspace() {
    let root = temp_root("verbatim");
    let data_dir = root.join("data");
    let team_dir = data_dir.join("teams").join("team-a");
    fs::create_dir_all(&team_dir).unwrap();
    // 早期迁移产物可能带 Windows verbatim 前缀（来自 workspaces 表路径）。
    let mut def = team_def("team-a");
    def.workspace_path = Some("\\\\?\\C:\\workspace\\ws".into());
    write_json(&team_dir.join("team.json"), &def).unwrap();
    write_json(
        &data_dir.join("teams").join("teams.json"),
        &TeamIndex {
            teams: vec![summary("team-a")],
        },
    )
    .unwrap();

    // 无旧项目目录时也应执行归属规范化（迁移入口提前返回前先归一）。
    migrate_legacy_teams(&data_dir, &[]).unwrap();
    let def: TeamDef = read_json(&team_dir.join("team.json")).unwrap();
    assert_eq!(def.workspace_path.as_deref(), Some("C:\\workspace\\ws"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn no_legacy_data_is_noop() {
    let root = temp_root("noop");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    assert_eq!(migrate_legacy_teams(&data_dir, &[]).unwrap(), 0);
    assert!(!data_dir.join("teams").exists());
    let _ = fs::remove_dir_all(&root);
}

// ---- 第二段：全局 teams/ → 用户分区（ADR-008） ----

/// 在全局 `teams/` 下构造一个团队（含索引条目）。
fn seed_global_team(data_dir: &Path, team_id: &str, def: TeamDef) {
    let dir = data_dir.join("teams").join(team_id);
    fs::create_dir_all(&dir).unwrap();
    write_json(&dir.join("team.json"), &def).unwrap();
    let index_path = data_dir.join("teams").join("teams.json");
    let mut index: TeamIndex = read_json(&index_path).unwrap_or_default();
    index.teams.push(summary(team_id));
    write_json(&index_path, &index).unwrap();
}

#[test]
#[serial]
fn partitions_teams_by_owner_uid_workspace_and_fallback() {
    let root = temp_root("partition-owners");
    let data_dir = root.join("data");
    let ws_a = root.join("ws-a");
    fs::create_dir_all(&data_dir).unwrap();

    // 1) 已有 owner_uid。
    let mut def_owner = team_def("team-owner");
    def_owner.owner_uid = Some("uid-owner".into());
    seed_global_team(&data_dir, "team-owner", def_owner);
    // 2) workspace_path 命中 uid-ws 的注册工作区。
    let mut def_ws = team_def("team-ws");
    def_ws.workspace_path = Some(ws_a.to_string_lossy().to_string());
    seed_global_team(&data_dir, "team-ws", def_ws);
    // 3) 均不命中 → fallback。
    seed_global_team(&data_dir, "team-fallback", team_def("team-fallback"));

    let owners = vec![("uid-ws".to_string(), vec![ws_a])];
    let report =
        migrate_teams_to_partitions(&data_dir, &owners, Some("uid-fallback")).unwrap();

    assert_eq!(report.migrated, 3);
    assert!(report.skipped.is_empty());
    assert!(report.backup_dir.as_ref().is_some_and(|p| p.is_dir()));
    // 全局目录已删除（不保留只读回退）。
    assert!(!data_dir.join("teams").exists());

    // 三个团队分别落到预期分区，且 owner_uid 已回填。
    for (team_id, uid) in [
        ("team-owner", "uid-owner"),
        ("team-ws", "uid-ws"),
        ("team-fallback", "uid-fallback"),
    ] {
        let path = data_dir
            .join("users")
            .join(uid)
            .join("teams")
            .join(team_id)
            .join("team.json");
        let def: TeamDef = read_json(&path).unwrap();
        assert_eq!(def.owner_uid.as_deref(), Some(uid), "团队 {team_id} 归属错误");
        // 索引按 owner 拆分写入。
        let index: TeamIndex = read_json(
            &data_dir
                .join("users")
                .join(uid)
                .join("teams")
                .join("teams.json"),
        )
        .unwrap();
        assert!(index.teams.iter().any(|t| t.team_id == team_id));
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn partition_migration_is_idempotent() {
    let root = temp_root("partition-idem");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    seed_global_team(&data_dir, "team-a", team_def("team-a"));

    let first = migrate_teams_to_partitions(&data_dir, &[], Some("uid-a")).unwrap();
    assert_eq!(first.migrated, 1);
    // 二次执行：全局目录已删除，直接返回空报告。
    let second = migrate_teams_to_partitions(&data_dir, &[], Some("uid-a")).unwrap();
    assert_eq!(second, PartitionMigrateReport::default());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[serial]
fn partition_migration_keeps_unowned_teams_without_fallback() {
    let root = temp_root("partition-skip");
    let data_dir = root.join("data");
    fs::create_dir_all(&data_dir).unwrap();
    seed_global_team(&data_dir, "team-a", team_def("team-a"));

    // 无 fallback owner：团队保留在全局目录并记入 skipped（不静默丢弃）。
    let report = migrate_teams_to_partitions(&data_dir, &[], None).unwrap();
    assert_eq!(report.migrated, 0);
    assert_eq!(report.skipped, vec!["team-a".to_string()]);
    assert!(data_dir.join("teams").join("team-a").join("team.json").exists());
    // 落标记文件，避免每次启动重复备份。
    assert!(data_dir.join("teams").join(".migrated-to-partitions").exists());

    let _ = fs::remove_dir_all(&root);
}
