use crate::{OperationState, UsageCache};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::future::{Either, select};
use semver::Version;
use serde::Serialize;
use std::time::{Duration, Instant};
use tauri::{Manager, State, ipc::Channel};
use tauri_plugin_updater::{Error, Update, UpdaterExt};
use tokio::sync::{Mutex, oneshot};

const RELEASES: &str = "https://github.com/lm10rm/codex-account-hub/releases";
const BUSY: &str = "更新任务正在进行，请稍候。";
const INVALID: &str = "更新包的来源、版本或签名不符，已停止更新。请重新检查更新。";

#[derive(Default)]
pub(crate) struct Updates {
    // Keep URLs, signatures and the exact offer the user saw on the native side.
    pending: Mutex<Option<Update>>,
    cancel: Mutex<Option<oneshot::Sender<()>>>,
}

#[derive(Serialize)]
pub(crate) struct Offer {
    version: String,
    notes: String,
}

#[derive(Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub(crate) enum Progress {
    Downloading { received: u64, total: Option<u64> },
    Verifying,
    Waiting,
    Installing,
}

fn newer_stable(current: &Version, remote: &Version) -> bool {
    remote.pre.is_empty() && remote.build.is_empty() && remote > current
}

fn asset(version: &str) -> String {
    format!("Codex-Account-Hub_{version}_x64-setup.exe")
}

fn offer(update: &Update) -> Result<Offer, &'static str> {
    let version = &update.version;
    let url = format!("{RELEASES}/download/v{version}/{}", asset(version));
    if update.download_url.as_str() != url || update.signature.trim().is_empty() {
        return Err(INVALID);
    }
    Ok(Offer {
        version: version.clone(),
        notes: update
            .body
            .as_deref()
            .unwrap_or_default()
            .trim()
            .chars()
            .take(4000)
            .collect(),
    })
}

// The pinned CLI signs a versioned filename in its trusted comment. Only use
// that comment AFTER Update::download has verified both minisign signatures.
fn signed_for(signature: &str, version: &str) -> bool {
    let Ok(raw) = STANDARD.decode(signature) else {
        return false;
    };
    let Ok(decoded) = std::str::from_utf8(&raw) else {
        return false;
    };
    let Ok(sig) = minisign_verify::Signature::decode(decoded) else {
        return false;
    };
    let filename = format!("file:{}", asset(version));
    sig.trusted_comment()
        .split('\t')
        .any(|field| field == filename)
}

fn github_client(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    client
        .https_only(true)
        .referer(false)
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() < 5
                && url.scheme() == "https"
                && url.port().is_none()
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
}

#[tauri::command]
pub(crate) async fn check_update(
    app: tauri::AppHandle,
    state: State<'_, Updates>,
) -> Result<Option<Offer>, &'static str> {
    let mut pending = state.pending.try_lock().map_err(|_| BUSY)?;
    *pending = None;
    let updater = app
        .updater_builder()
        .timeout(Duration::from_secs(15))
        .configure_client(github_client)
        .version_comparator(|current, release| newer_stable(&current, &release.version))
        .build()
        .map_err(|_| "无法初始化更新，请前往发布页。")?;
    let Some(mut update) = updater
        .check()
        .await
        .map_err(|_| "未能获取更新清单，请检查网络后重试，或前往发布页。")?
    else {
        return Ok(None);
    };
    let result = offer(&update)?;
    update.timeout = Some(Duration::from_secs(300));
    *pending = Some(update);
    Ok(Some(result))
}

async fn download(update: &Update, progress: &Channel<Progress>) -> Result<Vec<u8>, &'static str> {
    let mut received = 0u64;
    let mut last = Instant::now();
    let bytes = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                if received == chunk as u64
                    || Some(received) == total
                    || last.elapsed() >= Duration::from_millis(100)
                {
                    let _ = progress.send(Progress::Downloading { received, total });
                    last = Instant::now();
                }
            },
            || {
                let _ = progress.send(Progress::Verifying);
            },
        )
        .await
        .map_err(|error| match error {
            Error::Reqwest(_) | Error::Network(_) => "下载失败，请检查网络后重试。",
            _ => INVALID,
        })?;
    if !signed_for(&update.signature, &update.version) {
        return Err(INVALID);
    }
    Ok(bytes)
}

#[tauri::command]
pub(crate) async fn cancel_update(state: State<'_, Updates>) -> Result<(), &'static str> {
    if let Some(cancel) = state.cancel.lock().await.take() {
        let _ = cancel.send(());
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn install_update(
    app: tauri::AppHandle,
    state: State<'_, Updates>,
    operation: State<'_, OperationState>,
    version: String,
    progress: Channel<Progress>,
) -> Result<(), &'static str> {
    let pending = state.pending.try_lock().map_err(|_| BUSY)?;
    let update = pending
        .as_ref()
        .filter(|u| u.version == version)
        .ok_or("版本信息已变化，请重新检查更新。")?;
    let (cancel, cancelled) = oneshot::channel();
    *state.cancel.lock().await = Some(cancel);
    let _ = progress.send(Progress::Downloading {
        received: 0,
        total: None,
    });
    let transfer = std::pin::pin!(download(update, &progress));
    let result = select(cancelled, transfer).await;
    let active = state.cancel.lock().await.take().is_some();
    let bytes = match result {
        Either::Right((result, _)) if active => result?,
        _ => return Err("已取消下载。"),
    };

    // NSIS starts a new process and Tauri exits without running the tray quit handler.
    let _ = progress.send(Progress::Waiting);
    let _guard = tokio::time::timeout(Duration::from_secs(45), operation.gate.write())
        .await
        .map_err(|_| "仍有操作在进行，请等待完成后再更新。")?;
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法访问应用数据目录。")?;
    app.state::<UsageCache>()
        .flush(&dir)
        .await
        .map_err(|_| "本地缓存未能保存，已停止安装。请检查磁盘空间和写入权限。")?;
    let _ = progress.send(Progress::Installing);
    update
        .install(bytes)
        .map_err(|_| "无法启动安装程序，请重试或前往发布页。")
}

#[cfg(test)]
mod tests {
    use super::*;
    // mock_builder links TaskDialogIndirect, which needs the same Common Controls
    // v6 manifest that tauri-build links automatically for the Windows binary.
    #[cfg(all(windows, target_env = "msvc"))]
    #[link(name = "resource", kind = "static", modifiers = "-bundle")]
    unsafe extern "C" {}

    use std::io::{BufRead, BufReader, Write};
    use tauri::test::{mock_builder, mock_context, noop_assets};

    #[test]
    fn only_newer_stable_versions_are_offered() {
        let current = Version::parse("1.9.0").unwrap();
        let available = |v| newer_stable(&current, &Version::parse(v).unwrap());
        assert!(available("1.10.2"));
        for version in ["1.8.9", "1.9.0", "2.0.0-rc.1", "2.0.0+dev"] {
            assert!(!available(version));
        }
    }

    fn serve_once(body: Vec<u8>) -> reqwest::Url {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            for line in BufReader::new(&stream).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        });
        url.parse().unwrap()
    }

    fn mock_update(manifest: Vec<u8>) -> Update {
        let mut ctx = mock_context(noop_assets());
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut plugin = config["plugins"]["updater"].clone();
        assert_eq!(
            plugin["endpoints"][0],
            format!("{RELEASES}/latest/download/latest.json")
        );
        // Test-only loopback endpoint. The public key and platform stay real.
        plugin["dangerousInsecureTransportProtocol"] = true.into();
        ctx.config_mut().plugins.0.insert("updater".into(), plugin);
        let app = mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(ctx)
            .unwrap();
        let updater = app
            .updater_builder()
            .no_proxy()
            .target("windows-x86_64")
            .endpoints(vec![serve_once(manifest)])
            .unwrap()
            .timeout(Duration::from_secs(10))
            .version_comparator(|current, release| newer_stable(&current, &release.version))
            .build()
            .unwrap();
        tauri::async_runtime::block_on(updater.check())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn only_a_release_asset_for_the_announced_version_is_allowed() {
        let mut update = mock_update(
            serde_json::to_vec(&serde_json::json!({
                "version":"1.4.0",
                "notes":"  Update notes  ",
                "platforms":{"windows-x86_64":{
                    "signature":"dummy",
                    "url":format!("{RELEASES}/download/v1.4.0/{}", asset("1.4.0"))
                }}
            }))
            .unwrap(),
        );
        assert_eq!(offer(&update).unwrap().notes, "Update notes");
        let url = update.download_url.to_string();
        for invalid in [
            url.replace("https:", "http:"),
            url.replace("lm10rm", "another-owner"),
            url.replace("1.4.0", "1.3.3"),
            format!("{url}?redirect=other"),
        ] {
            update.download_url = invalid.parse().unwrap();
            assert!(offer(&update).is_err());
        }
    }

    #[test]
    #[ignore = "requires the staged release from scripts/prepare-update.ps1"]
    fn signed_release_roundtrip() {
        let version = env!("CARGO_PKG_VERSION");
        let dir = std::path::Path::new("target/updates").join(format!("v{version}"));
        let mut update = mock_update(std::fs::read(dir.join("latest.json")).unwrap());
        assert_eq!(offer(&update).unwrap().version, version);
        assert!(!signed_for(&update.signature, "0.0.1"));
        let mut installer = std::fs::read(dir.join(asset(version))).unwrap();
        let channel = Channel::new(|_| Ok(()));
        update.timeout = Some(Duration::from_secs(30));
        update.download_url = serve_once(installer.clone());
        let verified = tauri::async_runtime::block_on(download(&update, &channel)).unwrap();
        assert_eq!(verified.len(), installer.len());
        installer[0] ^= 1;
        update.download_url = serve_once(installer);
        let tampered = tauri::async_runtime::block_on(download(&update, &channel));
        assert!(matches!(tampered, Err(INVALID)));
    }
}
