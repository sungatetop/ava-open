//! 实例身份：为每个 Ava 实例生成并持久化一个唯一稳定的 ID。
//!
//! ID 在首次启动时生成 UUID v4，落盘到 `<data_dir>/instance_id`，之后每次启动复用，
//! 保证跨重启保持稳定。该 ID 用作注册中心（ava_square）的唯一标识，并写入
//! AgentCard 的 extensions 供对端发现。

use std::path::Path;

/// 读取（必要时生成）实例唯一 ID。
///
/// 若 `<data_dir>/instance_id` 已存在则复用；否则生成 UUID v4 并落盘。
pub fn load_or_create_instance_id(data_dir: &Path) -> String {
    let path = data_dir.join("instance_id");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::write(&path, &id);
    id
}
