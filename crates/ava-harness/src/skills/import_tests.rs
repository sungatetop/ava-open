//! `import` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::*;
use std::io::Write;

fn zip_bytes<S: AsRef<str>>(entries: Vec<(&str, S)>) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        for (name, content) in entries {
            if name.ends_with('/') {
                w.add_directory(name, zip::write::SimpleFileOptions::default()).unwrap();
            } else {
                w.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
                w.write_all(content.as_ref().as_bytes()).unwrap();
            }
        }
        w.finish().unwrap();
    }
    buf.into_inner()
}

fn work(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_skill_import_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn extracts_from_single_top_dir() {
    let dir = work("topdir");
    let bytes = zip_bytes(vec![
        ("my-skill/SKILL.md", "---\nname: my-skill\ndescription: Demo skill.\n---\n\nDo it."),
        ("my-skill/scripts/run.py", "print('hi')"),
        ("my-skill/references/GUIDE.md", "# guide"),
    ]);
    let imported = extract_skill_zip(&bytes, &dir).unwrap();
    assert_eq!(imported.name, "my-skill");
    assert_eq!(imported.description, "Demo skill.");
    assert!(imported.dir.join("SKILL.md").is_file());
    assert!(imported.dir.join("scripts").join("run.py").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extracts_from_archive_root() {
    let dir = work("root");
    let bytes = zip_bytes(vec![("SKILL.md", "---\nname: root-skill\ndescription: At root.\n---\n\nBody")]);
    let imported = extract_skill_zip(&bytes, &dir).unwrap();
    assert_eq!(imported.name, "root-skill");
    assert!(imported.dir.join("SKILL.md").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn accepts_windows_backslash_entries() {
    // Windows 打包工具（资源管理器 / Compress-Archive）以 `\` 作条目分隔符。
    let dir = work("backslash");
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        w.start_file("win-skill\\SKILL.md", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b"---\nname: win-skill\ndescription: Windows zip.\n---\n\nBody").unwrap();
        w.start_file("win-skill\\scripts\\run.py", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b"print('ok')").unwrap();
        w.finish().unwrap();
    }
    let imported = extract_skill_zip(&buf.into_inner(), &dir).unwrap();
    assert_eq!(imported.name, "win-skill");
    assert!(imported.dir.join("SKILL.md").is_file());
    assert!(imported.dir.join("scripts").join("run.py").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_absolute_and_drive_entries() {
    let dir = work("abs");
    for name in ["/abs/SKILL.md", "C:/evil/SKILL.md", "a/../SKILL.md"] {
        let bytes = zip_bytes(vec![(name, "---\nname: x\ndescription: d\n---\n\nBody")]);
        assert!(extract_skill_zip(&bytes, &dir).is_err(), "name={name} 应被拒绝");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn name_defaults_to_top_dir() {
    let dir = work("dirname");
    let bytes = zip_bytes(vec![("folder-name/SKILL.md", "---\ndescription: No name field.\n---\n\nBody")]);
    let imported = extract_skill_zip(&bytes, &dir).unwrap();
    assert_eq!(imported.name, "folder-name");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rejects_invalid_packages() {
    let dir = work("reject");
    // 非 zip。
    assert!(extract_skill_zip(b"not a zip", &dir).is_err());
    // 缺 SKILL.md。
    let no_md = zip_bytes(vec![("readme.txt", "hi")]);
    assert!(extract_skill_zip(&no_md, &dir).is_err());
    // 多个顶层 SKILL.md。
    let dup = zip_bytes(vec![
        ("a/SKILL.md", "---\ndescription: a\n---\n\nx"),
        ("b/SKILL.md", "---\ndescription: b\n---\n\nx"),
    ]);
    assert!(extract_skill_zip(&dup, &dir).is_err());
    // zip-slip 条目。
    let mut buf = Cursor::new(Vec::new());
    {
        let mut w = zip::ZipWriter::new(&mut buf);
        w.start_file("../evil.md", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b"x").unwrap();
        w.finish().unwrap();
    }
    assert!(extract_skill_zip(&buf.into_inner(), &dir).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn accepts_utf8_bom_in_skill_md() {
    // Windows 编辑器常给 SKILL.md 加 UTF-8 BOM，frontmatter 必须仍可解析。
    let dir = work("bom");
    let md = "\u{FEFF}---\nname: bom-skill\ndescription: With BOM.\n---\n\nBody";
    let bytes = zip_bytes(vec![("bom-skill/SKILL.md", md)]);
    let imported = extract_skill_zip(&bytes, &dir).unwrap();
    assert_eq!(imported.name, "bom-skill");
    assert_eq!(imported.description, "With BOM.");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enforces_spec_name_and_description() {
    let dir = work("spec");
    let mk = |name: &str, desc: &str| {
        zip_bytes(vec![(
            "skill-x/SKILL.md",
            format!("---\nname: {name}\ndescription: {desc}\n---\n\nBody"),
        )])
    };
    // 大写 / 前导连字符 / 连续连字符 / 下划线 均不符合规范。
    for name in ["PDF-Processor", "-lead", "a--b", "snake_case"] {
        assert!(extract_skill_zip(&mk(name, "d"), &dir).is_err(), "name={name} 应被拒绝");
    }
    // description 必填。
    assert!(extract_skill_zip(&mk("ok-name", ""), &dir).is_err());
    // 合法名通过。
    let imported = extract_skill_zip(&mk("ok-name-2", "Fine."), &dir).unwrap();
    assert_eq!(imported.name, "ok-name-2");
    let _ = std::fs::remove_dir_all(&dir);
}
