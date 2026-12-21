//! Opt-in smoke test of the packaged HUD, using a hidden WebView2 with a disposable profile.
use super::*;
use serde_json::json;
use tauri::Listener;

#[test]
#[ignore = "requires WebView2, npm run build and --features tauri/custom-protocol"]
fn packaged_hud_ipc() {
    assert!(!tauri::is_dev(), "use --features tauri/custom-protocol");
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("profile");
    let mut ctx = tauri::generate_context!();
    ctx.config_mut().identifier = "local.codexaccounthub.hudtest".into();
    ctx.config_mut().app.windows.clear();
    ctx.config_mut().build.dev_url = None;
    let state = State::load(dir.path());
    let settings = Settings {
        enabled: true,
        ..Default::default()
    };
    state.data().prefs.settings = settings;
    // Keep requested=false: even a working page cannot show or focus a window.
    let mut summary = json!({
        "theme":"dark", "label":"test", "canRefresh":true, "capturedAt":null,
        "status":"ready", "windows":[{"remainingPercent":42,"windowDurationMins":300,"resetsAt":null}]
    });
    state.data().summary = Some(summary.clone());
    let app = tauri::Builder::default()
        .any_thread()
        .manage(state)
        .invoke_handler(crate::route_command)
        .setup(move |app| {
            let window = builder(app.handle(), settings)
                .data_directory(profile)
                .initialization_script(
                    r#"
                    let sent = false, dismissed = false;
                    const timer = setInterval(() => {
                      const close = document.querySelector('.hud-guide header button');
                      if (close) {
                        close.click();
                        dismissed = true;
                        return;
                      }
                      const ball = document.querySelector('.hud-ball');
                      if (ball && (!sent || dismissed)) ball.click();
                      const detail = document.querySelector('.hud-detail');
                      if (!detail) return;
                      if (!sent && detail.textContent.includes('42%')) {
                        sent = true;
                        detail.querySelector('.hud-refresh').click();
                      } else if (sent && dismissed && detail.textContent.includes('17%')) {
                        clearInterval(timer);
                        detail.querySelector('.hud-refresh').click();
                      }
                    }, 100);
                "#,
                )
                .build()?;
            let app = app.handle().clone();
            let handle = app.clone();
            summary["windows"][0]["remainingPercent"] = json!(17);
            app.once_any("hud-refresh-requested", move |_| {
                let active = handle.clone();
                handle.once_any("hud-refresh-requested", move |_| active.exit(0));
                // Exercise the real monitor, scale factor and native size without showing it.
                if !matches!(window.is_visible(), Ok(false))
                    || resize(&window, View::Guide).is_err()
                {
                    handle.exit(2);
                    return;
                }
                if publish_hud(handle.clone(), summary).is_err() {
                    handle.exit(3);
                }
            });
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_secs(20)).await;
                app.exit(4);
            });
            Ok(())
        })
        .build(ctx)
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}
