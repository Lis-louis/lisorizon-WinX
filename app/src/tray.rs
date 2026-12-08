//! 通知領域のアイコン（窓を閉じても動き続けるとき）。Mac のメニューバーと同じ中身

use crate::state::App;
use lisorizon_core::lang::say;
use std::sync::Arc;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

pub struct Tray {
    speed: MenuItem<Wry>,
    api: MenuItem<Wry>,
    models: MenuItem<Wry>,
    update: MenuItem<Wry>,
    serve: CheckMenuItem<Wry>,
    unload: MenuItem<Wry>,
    last: parking_lot::Mutex<String>,
}

pub fn create(handle: &AppHandle) -> tauri::Result<()> {
    let speed = MenuItem::with_id(handle, "speed", "", false, None::<&str>)?;
    let api = MenuItem::with_id(handle, "api", "", false, None::<&str>)?;
    let models = MenuItem::with_id(handle, "models", "", false, None::<&str>)?;
    let update = MenuItem::with_id(handle, "update", "", false, None::<&str>)?;
    let open = MenuItem::with_id(handle, "open", say("lisorizon-winX を開く", "Open lisorizon-winX"), true, None::<&str>)?;
    let serve = CheckMenuItem::with_id(handle, "serve", say("ほかのアプリから使う（API）", "Allow other apps (API)"), true, false, None::<&str>)?;
    let unload = MenuItem::with_id(handle, "unload", say("モデルをすべて降ろす", "Unload all models"), false, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "quit", say("終了", "Quit"), true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(handle);
    let menu = Menu::with_items(handle, &[&speed, &api, &models, &update, &sep()?, &open, &serve, &unload, &sep()?, &quit])?;
    TrayIconBuilder::with_id("main")
        .icon(handle.default_window_icon().cloned().expect("icon"))
        .tooltip("lisorizon-winX")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|h, e| {
            let app = h.state::<Arc<App>>().inner().clone();
            match e.id.as_ref() {
                "open" => crate::show_main(h),
                "serve" => {
                    let on = !app.ui.lock().server_on;
                    tauri::async_runtime::spawn(async move { app.toggle_server(on, true).await });
                }
                "unload" => {
                    tauri::async_runtime::spawn(async move { app.unload_all().await });
                }
                "update" => {
                    if app.ui.lock().update_ready.is_some() {
                        app.install_update_now();
                    } else {
                        app.open_release();
                    }
                }
                "quit" => crate::quit(h),
                _ => {}
            }
        })
        .on_tray_icon_event(|t, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                crate::show_main(t.app_handle());
            }
        })
        .build(handle)?;
    handle.manage(Tray { speed, api, models, update, serve, unload, last: parking_lot::Mutex::new(String::new()) });
    Ok(())
}

/// 様子に合わせて文を変える（変わったときだけ）
pub fn update(app: &Arc<App>) {
    let Some(t) = app.handle.try_state::<Tray>() else { return };
    let (speed, api, models, update, on, any) = {
        let ui = app.ui.lock();
        let d = &ui.decision;
        let speed = if d.is_halted() {
            say("保護のため停止中", "Paused for protection")
        } else if d.duty < 0.999 {
            say(&format!("速さ {}%", (d.duty * 100.0) as i64), &format!("Speed {}%", (d.duty * 100.0) as i64))
        } else {
            say("全速", "Full speed")
        };
        let port = app.port_override_or(&ui.config);
        let api = if ui.server_on { format!("API: http://127.0.0.1:{port}/v1") } else { say("API は止まっています", "API is off") };
        let ready: Vec<String> = ui.loaded.iter().filter(|m| !m.loading).map(|m| m.name.clone()).collect();
        let models = if ready.is_empty() { say("読み込んだモデルはありません", "No models loaded") } else { ready.join(", ") };
        let update = ui.update.as_ref().map(|u| {
            if ui.update_ready.is_some() {
                say(&format!("再起動して {} にアップデート", u.version), &format!("Restart to Update to {}", u.version))
            } else {
                say(&format!("新しい版 {} を入手…", u.version), &format!("Get Version {}…", u.version))
            }
        });
        (speed, api, models, update, ui.server_on, !ui.loaded.is_empty())
    };
    let key = format!("{speed}|{api}|{models}|{update:?}|{on}|{any}");
    {
        let mut last = t.last.lock();
        if *last == key {
            return;
        }
        *last = key;
    }
    let _ = t.speed.set_text(&speed);
    let _ = t.api.set_text(&api);
    let _ = t.models.set_text(&models);
    let _ = t.update.set_text(update.clone().unwrap_or_default());
    let _ = t.update.set_enabled(update.is_some());
    let _ = t.serve.set_checked(on);
    let _ = t.unload.set_enabled(any);
    if let Some(icon) = app.handle.tray_by_id("main") {
        let _ = icon.set_tooltip(Some(format!("lisorizon-winX — {speed}")));
    }
}
