//! `model_store` 模块单元测试（经 `#[path]` 挂载为兄弟测试模块）。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::{verify_model_file, ModelStatus, ModelStore};
use crate::stt::catalog::{LocalModelEntry, ModelSource};
use crate::stt::SttError;

/// 测试仓库路径（所有本地服务器共用；源区分仅靠 base_url）。
const TEST_REPO_PATH: &str = "test/repo/resolve/main";

/// 1MiB 确定性内容，模拟模型文件。
fn fake_body(seed: u8) -> Vec<u8> {
    (0..(1024 * 1024)).map(|i| ((i as usize) % 251) as u8 ^ seed).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// 测试专用目录（进程内唯一 + 测试名隔离，结束清理）。
fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ava_audio_{}_{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// 由 base_url 列表构造文件源声明（'static 泄漏，测试生命周期足够）。
fn sources_for(base_urls: &[&str]) -> &'static [ModelSource] {
    Box::leak(
        base_urls
            .iter()
            .map(|base| ModelSource {
                base_url: Box::leak((*base).to_string().into_boxed_str()),
                repo_path: TEST_REPO_PATH,
            })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    )
}

fn fake_entry(id: &'static str, body: &[u8], sha256: &'static str) -> LocalModelEntry {
    entry_with_sources(id, sources_for(&["unused"]), body, sha256)
}

/// 单源条目：`base_url` 指向本地测试服务器。
fn single_source_entry(
    id: &'static str,
    base_url: &str,
    body: &[u8],
    sha256: &'static str,
) -> LocalModelEntry {
    entry_with_sources(id, sources_for(&[base_url]), body, sha256)
}

/// 多源条目：`base_urls` 按降级序排列（同一 repo_path，仅 base_url 不同）。
fn multi_source_entry(
    id: &'static str,
    base_urls: &[&str],
    body: &[u8],
    sha256: &'static str,
) -> LocalModelEntry {
    entry_with_sources(id, sources_for(base_urls), body, sha256)
}

fn entry_with_sources(
    id: &'static str,
    sources: &'static [ModelSource],
    body: &[u8],
    sha256: &'static str,
) -> LocalModelEntry {
    let file: &'static str = Box::leak(format!("ggml-{id}.bin").into_boxed_str());
    let bytes = body.len() as u64;
    LocalModelEntry {
        id,
        kind: crate::stt::catalog::LocalModelKind::SenseVoice,
        files: Box::leak(
            vec![crate::stt::catalog::ModelFile {
                file,
                sources,
                bytes,
                sha256,
            }]
            .into_boxed_slice(),
        ),
        languages: crate::stt::catalog::ModelLanguages::Multilingual,
        description: "test model",
    }
}

/// 确定性内容（`len` 字节）。
fn body_of(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8 ^ seed).collect()
}

/// 多文件条目：`specs = [(文件名, 内容)]`，sha256 逐文件按内容计算。
fn fake_multi_entry(id: &'static str, base_url: &str, specs: &[(&'static str, &[u8])]) -> LocalModelEntry {
    let sources = sources_for(&[base_url]);
    let files: Vec<crate::stt::catalog::ModelFile> = specs
        .iter()
        .map(|(name, body)| crate::stt::catalog::ModelFile {
            file: name,
            sources,
            bytes: body.len() as u64,
            sha256: Box::leak(sha256_hex(body).into_boxed_str()),
        })
        .collect();
    LocalModelEntry {
        id,
        kind: crate::stt::catalog::LocalModelKind::SenseVoice,
        files: Box::leak(files.into_boxed_slice()),
        languages: crate::stt::catalog::ModelLanguages::Multilingual,
        description: "test multi-file model",
    }
}

/// 本地 HTTP 服务器：只服务**一个**连接后线程退出（保证 join 可收尾）。
fn spawn_server(
    handler: Arc<dyn Fn(TcpStream) + Send + Sync>,
) -> (String, std::thread::JoinHandle<()>) {
    spawn_server_n(1, handler)
}

/// 本地 HTTP 服务器：服务 `n` 个连接后线程退出（join 可收尾）。
fn spawn_server_n(
    n: usize,
    handler: Arc<dyn Fn(TcpStream) + Send + Sync>,
) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let handle = std::thread::spawn(move || {
        let mut remaining = n;
        for mut stream in listener.incoming().flatten() {
            // 读完请求头再交给 handler（GET 无 body）。
            let mut buf = [0_u8; 4096];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(len) => {
                        if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            handler(stream);
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    });
    (format!("http://{addr}"), handle)
}

/// 向单个连接写出一个 200 响应体。
fn write_body(mut stream: TcpStream, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    for chunk in body.chunks(64 * 1024) {
        if stream.write_all(chunk).is_err() {
            return;
        }
        let _ = stream.flush();
    }
}

fn serve_bytes(body: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
    serve_bytes_n(1, body)
}

/// 每个连接都返回同一份内容；服务 `n` 个连接后退出。
fn serve_bytes_n(n: usize, body: Vec<u8>) -> (String, std::thread::JoinHandle<()>) {
    let body = Arc::new(body);
    spawn_server_n(n, Arc::new(move |stream| write_body(stream, &body)))
}

/// 按连接序号依次返回各份内容（服务 `bodies.len()` 个连接后退出）。
fn serve_bodies_in_order(bodies: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<()>) {
    let bodies = Arc::new(bodies);
    let served = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    spawn_server_n(bodies.len(), Arc::new(move |stream| {
        let index = served
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .min(bodies.len() - 1);
        write_body(stream, &bodies[index]);
    }))
}

fn serve_status(status: u16) -> (String, std::thread::JoinHandle<()>) {
    spawn_server(std::sync::Arc::new(move |mut stream| {
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = stream.write_all(response.as_bytes());
    }))
}

/// 先延迟再响应完整内容：制造"可取消窗口"（CAS 占位已在 HTTP 前完成）。
fn serve_delayed_bytes(body: Vec<u8>, delay: Duration) -> (String, std::thread::JoinHandle<()>) {
    let body = Arc::new(body);
    spawn_server(Arc::new(move |mut stream| {
        std::thread::sleep(delay);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n",
            body.len()
        );
        if stream.write_all(header.as_bytes()).is_err() {
            return;
        }
        for chunk in body.chunks(64 * 1024) {
            if stream.write_all(chunk).is_err() {
                return;
            }
            let _ = stream.flush();
        }
    }))
}

#[test]
fn verify_rejects_wrong_size_and_checksum() {
    let dir = temp_dir("verify");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("model.bin");
    std::fs::write(&path, vec![0_u8; 100]).expect("write");
    assert!(verify_model_file(&path, 200, "ab").is_err());
    assert!(verify_model_file(&path, 100, &"a".repeat(64)).is_err());
    let good_sha = sha256_hex(&[0_u8; 100]);
    assert!(verify_model_file(&path, 100, &good_sha).is_ok());
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[tokio::test]
async fn status_lifecycle_follows_install_state_machine() {
    let dir = temp_dir("lifecycle");
    let body = fake_body(0);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let entry = fake_entry("lifecycle", &body, sha);
    let store = ModelStore::new(&dir).expect("model store");

    assert_eq!(store.status_with(&entry).expect("status"), ModelStatus::NotInstalled);

    // 大小正确但未写标记 → 已安装未验证。
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join(entry.files[0].file), &body).expect("write model");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: false }
    );

    // 写入正确标记（经实现写入路径，mtime 与文件一致）→ 已验证。
    let model_path = dir.join(entry.files[0].file);
    let marker = dir.join(format!("{}.verified", entry.files[0].file));
    super::write_verification_marker(&model_path, &marker, sha)
        .await
        .expect("write marker via impl");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );

    // 删除 → NotInstalled。
    store.delete_with(&entry).await.expect("delete");
    assert_eq!(store.status_with(&entry).expect("status"), ModelStatus::NotInstalled);

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[tokio::test]
async fn download_installs_verified_model_and_reports_progress() {
    let dir = temp_dir("download_ok");
    let body = fake_body(1);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let (base_url, server) = serve_bytes(body.clone());
    let entry = single_source_entry("dl-ok", &base_url, &body, sha);
    let store = ModelStore::new(&dir).expect("model store");

    let mut last_progress = None;
    store
        .download_with(&entry, |p| last_progress = Some(p))
        .await
        .expect("download");

    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );
    assert_eq!(
        last_progress,
        Some(super::DownloadProgress {
            downloaded_bytes: entry.files[0].bytes,
            total_bytes: entry.files[0].bytes,
        })
    );
    assert!(!dir.join(format!("{}.part", entry.files[0].file)).exists(), ".part should be gone");
    // 幂等：重复下载直接 Ok。
    store
        .download_with(&entry, |_| {})
        .await
        .expect("idempotent download");

    store.delete_with(&entry).await.expect("delete");
    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn download_with_corrupted_body_fails_and_never_installs() {
    let dir = temp_dir("download_bad");
    let served = fake_body(2);
    let expected_sha: &'static str =
        Box::leak(sha256_hex(&fake_body(3)).into_boxed_str()); // 与实际内容不符
    let (base_url, server) = serve_bytes(served.clone());
    let entry = single_source_entry("dl-bad", &base_url, &served, expected_sha);
    let store = ModelStore::new(&dir).expect("model store");

    let result = store.download_with(&entry, |_| {}).await;
    assert!(matches!(result, Err(SttError::Network(_))), "got {result:?}");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::NotInstalled
    );
    // .part 保留便于诊断，但正式模型文件绝不存在。
    assert!(dir.join(format!("{}.part", entry.files[0].file)).exists());
    assert!(!dir.join(entry.files[0].file).exists());

    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn download_maps_http_status_to_auth_and_network_errors() {
    let dir = temp_dir("download_http");
    let body = fake_body(4);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let store = ModelStore::new(&dir).expect("model store");

    // 单源 401 → Auth（全部源均鉴权失败时保留 Auth 语义）。
    let (unauthorized, server) = serve_status(401);
    let auth_entry = single_source_entry("dl-http-auth", &unauthorized, &body, sha);
    let result = store.download_with(&auth_entry, |_| {}).await;
    assert!(matches!(result, Err(SttError::Auth(_))), "got {result:?}");
    server.join().expect("server thread");

    // 单源 404 → Network（非鉴权失败聚合为 Network 并携带原因）。
    let (not_found, server) = serve_status(404);
    let nf_entry = single_source_entry("dl-http-404", &not_found, &body, sha);
    let result = store.download_with(&nf_entry, |_| {}).await;
    assert!(matches!(result, Err(SttError::Network(_))), "got {result:?}");
    server.join().expect("server thread");

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[tokio::test]
async fn concurrent_download_is_rejected_and_cancelled_download_cleans_up() {
    let dir = temp_dir("download_cas");
    let body = fake_body(5);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let (base_url, server) = serve_delayed_bytes(body.clone(), Duration::from_millis(400));
    let entry = single_source_entry("dl-cas", &base_url, &body, sha);
    let store = Arc::new(ModelStore::new(&dir).expect("model store"));

    let first = {
        let store = store.clone();
        tokio::spawn(async move { store.download_with(&entry, |_| {}).await })
    };
    // CAS 占位在任何 await 之前完成；轮询至状态机进入 Downloading。
    let mut downloading = false;
    for _ in 0..100 {
        if store.status_with(&entry).expect("status")
            == (ModelStatus::Downloading {
                downloaded_bytes: 0,
                total_bytes: entry.files[0].bytes,
            })
        {
            downloading = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(downloading, "download should enter Downloading state");

    // 并发第二任务被拒绝。
    let second = store
        .download_with(&entry, |_| {})
        .await
        .expect_err("second download must be rejected");
    assert!(matches!(second, SttError::AlreadyDownloading(_)), "got {second:?}");

    // 取消后首任务在首个分片检查点返回 Cancelled，.part 清理，状态回 NotInstalled。
    store.cancel(entry.id);
    let result = first.await.expect("join").expect_err("cancelled download errs");
    assert!(matches!(result, SttError::Cancelled), "got {result:?}");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::NotInstalled
    );
    assert!(!dir.join(format!("{}.part", entry.files[0].file)).exists());

    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn multi_file_download_installs_all_files_and_reports_progress() {
    let dir = temp_dir("multi_ok");
    let body_a = body_of(1, 512 * 1024 + 7);
    let body_b = body_of(2, 300 * 1024);
    let body_c = body_of(3, 100 * 1024);
    let (base_url, server) = serve_bodies_in_order(vec![body_a.clone(), body_b.clone(), body_c.clone()]);
    let entry = fake_multi_entry(
        "multi-ok",
        &base_url,
        &[("ggml-a.bin", &body_a), ("ggml-b.bin", &body_b), ("ggml-c.bin", &body_c)],
    );
    let total = entry.total_bytes();
    let store = ModelStore::new(&dir).expect("model store");

    let mut last_progress = None;
    store
        .download_with(&entry, |p| last_progress = Some(p))
        .await
        .expect("download");

    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );
    for file in entry.files {
        assert!(dir.join(file.file).is_file(), "{} should be installed", file.file);
        assert!(!dir.join(format!("{}.part", file.file)).exists(), "part gone");
    }
    assert_eq!(
        last_progress,
        Some(super::DownloadProgress { downloaded_bytes: total, total_bytes: total })
    );

    store.delete_with(&entry).await.expect("delete");
    assert_eq!(store.status_with(&entry).expect("status"), ModelStatus::NotInstalled);
    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn multi_file_status_aggregates_partial_installs() {
    let dir = temp_dir("multi_status");
    let body_a = body_of(4, 64 * 1024);
    let body_b = body_of(5, 64 * 1024);
    let entry = fake_multi_entry(
        "multi-status",
        "unused",
        &[("ggml-a.bin", &body_a), ("ggml-b.bin", &body_b)],
    );
    let store = ModelStore::new(&dir).expect("model store");
    let path_a = dir.join("ggml-a.bin");
    let path_b = dir.join("ggml-b.bin");
    let marker_a = dir.join("ggml-a.bin.verified");
    let marker_b = dir.join("ggml-b.bin.verified");

    // 全新：NotInstalled。
    assert_eq!(store.status_with(&entry).expect("status"), ModelStatus::NotInstalled);

    // 仅文件 A（无标记）→ 已安装未验证。
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(&path_a, &body_a).expect("write a");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: false }
    );

    // A 标记齐但 B 缺失 → 仍未验证（全部文件标记齐才算已验证）。
    super::write_verification_marker(&path_a, &marker_a, entry.files[0].sha256)
        .await
        .expect("marker a");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: false }
    );

    // B 仅 .part（无模型文件）→ 聚合口径不变（.part 不算已安装）。
    std::fs::write(dir.join("ggml-b.bin.part"), b"partial").expect("write part");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: false }
    );

    // B 文件 + 标记齐 → 全部已验证。
    std::fs::write(&path_b, &body_b).expect("write b");
    super::write_verification_marker(&path_b, &marker_b, entry.files[1].sha256)
        .await
        .expect("marker b");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );

    // 删除清理全部文件/标记/.part。
    store.delete_with(&entry).await.expect("delete");
    assert_eq!(store.status_with(&entry).expect("status"), ModelStatus::NotInstalled);
    for path in [path_a, path_b, marker_a, marker_b, dir.join("ggml-b.bin.part")] {
        assert!(!path.exists(), "{} should be removed", path.display());
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[tokio::test]
async fn multi_file_download_skips_already_verified_files() {
    let dir = temp_dir("multi_repair");
    let body_a = body_of(6, 64 * 1024);
    let body_b = body_of(7, 64 * 1024);
    let (base_url, server) = serve_bytes_n(1, body_b.clone());
    let entry = fake_multi_entry(
        "multi-repair",
        &base_url,
        &[("ggml-a.bin", &body_a), ("ggml-b.bin", &body_b)],
    );
    let store = ModelStore::new(&dir).expect("model store");

    // 预装 A（文件 + 标记）：修复下载应跳过 A，只请求 B（连接数 = 1）。
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("ggml-a.bin"), &body_a).expect("write a");
    super::write_verification_marker(
        &dir.join("ggml-a.bin"),
        &dir.join("ggml-a.bin.verified"),
        entry.files[0].sha256,
    )
    .await
    .expect("marker a");

    store
        .download_with(&entry, |_| {})
        .await
        .expect("repair download");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );
    // A 内容未被覆盖。
    assert_eq!(std::fs::read(dir.join("ggml-a.bin")).expect("read a"), body_a);
    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn multi_file_corrupted_second_file_fails_and_keeps_first_verified() {
    let dir = temp_dir("multi_bad");
    let body_a = body_of(8, 64 * 1024);
    let body_b = body_of(9, 64 * 1024);
    // 第二个连接返回与声明 sha256 不符的内容。
    let corrupted_b = body_of(10, 64 * 1024);
    let (base_url, server) = serve_bodies_in_order(vec![body_a.clone(), corrupted_b]);
    let entry = fake_multi_entry(
        "multi-bad",
        &base_url,
        &[("ggml-a.bin", &body_a), ("ggml-b.bin", &body_b)],
    );
    let store = ModelStore::new(&dir).expect("model store");

    let result = store.download_with(&entry, |_| {}).await;
    assert!(matches!(result, Err(SttError::Network(_))), "got {result:?}");
    // A 已验证安装；B 未落正式文件（.part 保留诊断）→ 聚合为未验证。
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: false }
    );
    assert!(dir.join("ggml-a.bin").is_file());
    assert!(!dir.join("ggml-b.bin").exists());
    assert!(dir.join("ggml-b.bin.part").exists());

    std::fs::remove_dir_all(&dir).expect("cleanup");
    server.join().expect("server thread");
}

#[tokio::test]
async fn download_falls_back_to_next_source_when_primary_fails() {
    let dir = temp_dir("download_fallback");
    let body = fake_body(11);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let store = ModelStore::new(&dir).expect("model store");

    // 首源始终 500（网络类错误），镜像源返回正确内容。
    let (primary, primary_server) = serve_status(500);
    let (mirror, mirror_server) = serve_bytes(body.clone());
    let (mirror2, mirror2_server) = serve_bytes(body.clone());
    let entry = multi_source_entry("dl-fallback", &[&primary, &mirror, &mirror2], &body, sha);
    store
        .download_with(&entry, |_| {})
        .await
        .expect("fallback download");
    assert_eq!(
        store.status_with(&entry).expect("status"),
        ModelStatus::Installed { verified: true }
    );

    // 成功源已缓存：再次下载（修复场景）优先走已缓存源（其已退出），
    // 自动落到剩余可用镜像，无需重试主源。
    store.delete_with(&entry).await.expect("delete");
    store
        .download_with(&entry, |_| {})
        .await
        .expect("cached source download");

    std::fs::remove_dir_all(&dir).expect("cleanup");
    primary_server.join().expect("primary thread");
    mirror_server.join().expect("mirror thread");
    mirror2_server.join().expect("mirror2 thread");
}

#[tokio::test]
async fn all_sources_failing_aggregates_reasons() {
    let dir = temp_dir("download_all_fail");
    let body = fake_body(12);
    let sha: &'static str = Box::leak(sha256_hex(&body).into_boxed_str());
    let store = ModelStore::new(&dir).expect("model store");

    let (a, server_a) = serve_status(500);
    let (b, server_b) = serve_status(404);
    let entry = multi_source_entry("dl-all-fail", &[&a, &b], &body, sha);
    let result = store
        .download_with(&entry, |_| {})
        .await
        .expect_err("all sources fail");
    let SttError::Network(message) = result else {
        panic!("expected Network error, got {result:?}")
    };
    assert!(message.contains(a.as_str()), "reason should mention source A: {message}");
    assert!(message.contains(b.as_str()), "reason should mention source B: {message}");

    std::fs::remove_dir_all(&dir).expect("cleanup");
    server_a.join().expect("server a");
    server_b.join().expect("server b");
}

#[test]
fn last_error_is_recorded_read_and_cleared() {
    let dir = temp_dir("last_error");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let store = ModelStore::new(&dir).expect("model store");
    assert_eq!(store.last_error("m"), None);
    store.set_last_error("m", "boom".to_owned());
    assert_eq!(store.last_error("m"), Some("boom".to_owned()));
    store.set_last_error("m", "boom2".to_owned());
    assert_eq!(store.last_error("m"), Some("boom2".to_owned()));
    store.clear_last_error("m");
    assert_eq!(store.last_error("m"), None);
    // 清空不存在条目：空操作。
    store.clear_last_error("no-such");
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
