//! `catalog` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use super::{
    find, CATALOG, DEFAULT_MODEL_ID, HF_BASE_URL, LocalModelKind, MODELSCOPE_BASE_URL, ModelSource,
};
use crate::stt::catalog::HF_MIRROR_BASE_URL;

#[test]
fn catalog_has_unique_ids() {
    let mut ids: Vec<_> = CATALOG.iter().map(|entry| entry.id).collect();
    let count = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), count, "duplicate model id in catalog");
    assert_eq!(count, 1, "catalog holds only sensevoice-small");
}

#[test]
fn every_file_has_locked_checksum_size_and_sources() {
    for entry in CATALOG {
        assert!(!entry.files.is_empty(), "{}: entry has no files", entry.id);
        for file in entry.files {
            assert!(file.bytes > 0, "{}: {} bytes not locked", entry.id, file.file);
            assert_eq!(
                file.sha256.len(),
                64,
                "{}: {}: sha256 must be 64 hex chars",
                entry.id,
                file.file
            );
            assert!(
                file.sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{}: {}: sha256 must be lowercase hex",
                entry.id,
                file.file
            );
            // 多源声明：ModelScope（首位）→ HF 官方 → hf-mirror，源路径均非空。
            assert!(
                file.sources.len() >= 3,
                "{}: {}: expected at least 3 download sources",
                entry.id,
                file.file
            );
            assert_eq!(
                file.sources[0].base_url, MODELSCOPE_BASE_URL,
                "{}: {}: first source must be ModelScope",
                entry.id,
                file.file
            );
            for source in file.sources {
                assert!(!source.repo_path.is_empty(), "{}: {} empty repo_path", entry.id, file.file);
            }
        }
    }
}

#[test]
fn sensevoice_small_has_three_files_locked_against_dsh_assets() {
    let entry = find("sensevoice-small").expect("sensevoice in catalog");
    assert_eq!(entry.kind, LocalModelKind::SenseVoice);
    assert_eq!(entry.files.len(), 3);
    let [model, tokens, vad] = entry.files else {
        panic!("sensevoice files must be exactly three");
    };
    assert_eq!(model.file, "model.int8.onnx");
    assert_eq!(model.bytes, 239_233_841);
    assert_eq!(
        model.sha256,
        "c71f0ce00bec95b07744e116345e33d8cbbe08cef896382cf907bf4b51a2cd51"
    );
    assert_eq!(tokens.file, "tokens.txt");
    assert_eq!(tokens.bytes, 315_894);
    assert_eq!(
        tokens.sha256,
        "f449eb28dc567533d7fa59be34e2abca8784f771850c78a47fb731a31429a1dc"
    );
    assert_eq!(vad.file, "silero_vad.onnx");
    assert_eq!(vad.bytes, 1_807_522);
    assert_eq!(
        vad.sha256,
        "a35ebf52fd3ce5f1469b2a36158dba761bc47b973ea3382b3186ca15b1f5af28"
    );
    // 权重/词表与 VAD 分属两个仓库（HF 官方源上对齐 dsh 下载源）。
    let hf_repo_path = |f: &crate::stt::catalog::ModelFile| {
        f.sources.iter().find(|s| s.base_url == HF_BASE_URL).expect("hf source").repo_path
    };
    assert_eq!(hf_repo_path(model), hf_repo_path(tokens));
    assert_ne!(hf_repo_path(model), hf_repo_path(vad));
}

#[test]
fn sensevoice_sources_cover_modelscope_hf_and_mirror() {
    let entry = find("sensevoice-small").expect("sensevoice in catalog");
    let model = &entry.files[0];
    let base_urls: Vec<_> = model.sources.iter().map(|s| s.base_url).collect();
    assert_eq!(
        base_urls,
        vec![MODELSCOPE_BASE_URL, HF_BASE_URL, HF_MIRROR_BASE_URL],
        "source order must be ModelScope → HF → hf-mirror"
    );
    // ModelScope 为独立重打包仓库（pengzhendong），路径与 HF 官方不同。
    assert_ne!(model.sources[0].repo_path, model.sources[1].repo_path);
    // hf-mirror 是官方路径代理，repo_path 与 HF 官方一致。
    assert_eq!(model.sources[1].repo_path, model.sources[2].repo_path);
    // VAD 在 ModelScope 取 v4 子目录。
    let vad = &entry.files[2];
    assert_eq!(
        vad.sources[0].repo_path,
        "pengzhendong/silero-vad/resolve/master/v4"
    );
}

#[test]
fn download_url_joins_source_base_repo_path_and_file() {
    let source = ModelSource {
        base_url: "https://example.com/",
        repo_path: "some/repo/resolve/main",
    };
    assert_eq!(
        source.download_url("model.bin"),
        "https://example.com/some/repo/resolve/main/model.bin",
        "trailing slash on base_url must be trimmed"
    );
}

#[test]
fn default_model_id_resolves_in_catalog() {
    let entry = find(DEFAULT_MODEL_ID).expect("default model in catalog");
    assert_eq!(entry.id, "sensevoice-small");
}

#[test]
fn find_returns_none_for_unknown_id() {
    assert!(find("no-such-model").is_none());
}
