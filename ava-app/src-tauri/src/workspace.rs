//! 工作区文件操作 Tauri 命令：文件上传（复制到工作区）与 base64 读取。
//!
//! 供 `FileUploadComponent` 使用。数据目录解析统一走 `ava-transcript::data_dir()`。

use std::fs;
use std::path::Path;

/// 将源文件复制到工作区（默认 `upload/` 子目录），返回目标绝对路径。
#[tauri::command]
pub fn copy_to_workspace(
    src_path: String,
    workspace_path: String,
    target_dir: Option<String>,
) -> Result<String, String> {
    let src = Path::new(&src_path);
    if !src.exists() {
        return Err("Source file does not exist".to_string());
    }

    let dest_dir = if let Some(dir) = target_dir {
        let p = Path::new(&dir);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            Path::new(&workspace_path).join(dir)
        }
    } else {
        Path::new(&workspace_path).to_path_buf()
    };

    if !dest_dir.exists() {
        fs::create_dir_all(&dest_dir)
            .map_err(|e| format!("Failed to create destination directory: {e}"))?;
    }

    let file_name = src.file_name().ok_or("Invalid file name")?;
    let mut dest_path = dest_dir.join(file_name);

    // 若目标已存在，追加时间戳避免覆盖。
    if dest_path.exists() {
        let stem = src
            .file_stem()
            .ok_or("Invalid file stem")?
            .to_string_lossy();
        let extension = src
            .extension()
            .map(|e| e.to_string_lossy())
            .unwrap_or_else(|| "".into());
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        let new_name = if extension.is_empty() {
            format!("{}_{}", stem, timestamp)
        } else {
            format!("{}_{}.{}", stem, timestamp, extension)
        };
        dest_path = dest_dir.join(new_name);
    }

    if src.is_dir() {
        copy_dir_recursive(src, &dest_path)?;
    } else {
        fs::copy(src, &dest_path).map_err(|e| format!("Failed to copy file: {e}"))?;
    }

    Ok(dest_path.to_string_lossy().to_string())
}

/// 读取文件为 base64（供图片预览）。
#[tauri::command]
pub fn read_file_base64(path: String) -> Result<String, String> {
    let p = Path::new(&path);
    if !p.exists() || !p.is_file() {
        return Err("Invalid file path".to_string());
    }
    let bytes = fs::read(p).map_err(|e| e.to_string())?;
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    if !dst.exists() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    }
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name())).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
