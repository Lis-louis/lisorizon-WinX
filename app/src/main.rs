//! lisorizon-winX：PC を守りながら、ローカルの LLM を動かすアプリ（Windows 版）
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod cli_install;
mod commands;
mod login;
mod state;
mod tray;
mod updater;

use state::App;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

/// 起動の指定（サインイン時の起動は --at-login も付く）：--hidden（窓を出さない）・--serve（API を始める）・--port <番号>・--load-model <名前>
#[derive(Default, Debug)]
struct Args {
    hidden: bool,
    at_login: bool,
    serve: bool,
    port: Option<u16>,
    load_model: Option<String>,
}

fn parse(args: &[String]) -> Args {
    let mut a = Args::default();
    let mut it = args.iter().skip(1);
    while let Some(s) = it.next() {
        match s.as_str() {
            "--hidden" | "-hidden" => a.hidden = true,
            "--at-login" => a.at_login = true,
            "--serve" | "-serve" => a.serve = true,
            "--port" | "-port" => a.port = it.next().and_then(|p| p.parse().ok()).filter(|p| *p >= 1024),
            "--load-model" | "-loadModel" => a.load_model = it.next().cloned(),
            _ => {}
        }
    }
    a
}

pub fn show_main(h: &AppHandle) {
    if let Some(w) = h.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        // 窓を開くたびに起動画面を出す
        let _ = tauri::Emitter::emit(h, "shown", ());
    }
}

static QUITTING: AtomicBool = AtomicBool::new(false);

/// GPU の計算を終えてから閉じる
pub fn quit(h: &AppHandle) {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(w) = h.get_webview_window("main") {
        let _ = w.hide();
    }
    let app = h.state::<Arc<App>>().inner().clone();
    let h = h.clone();
    tauri::async_runtime::spawn(async move {
        // 新しい版の用意ができていれば、終わったあとに入れる（「今すぐ」のときは開き直す）
        let pending = state::UPDATE_ON_EXIT.lock().take().or_else(|| Some((app.pending_installer()?, updater::installed()?, None)));
        app.shutdown().await;
        state::remove_running();
        if let Some((installer, exe, relaunch)) = pending {
            app.note_update_attempt();
            if let Err(e) = updater::install_after_exit(&installer, &exe, relaunch) {
                eprintln!("couldn't start the update: {e}");
            }
        }
        h.exit(0);
    });
}

fn main() {
    let argv: Vec<String> = std::env::args().collect();
    // インストーラーから：lisorizon コマンドを PATH に入れる・外すだけで終わる
    match argv.get(1).map(String::as_str) {
        Some("--register-cli") => std::process::exit(cli_install::from_installer(true)),
        Some("--unregister-cli") => std::process::exit(cli_install::from_installer(false)),
        _ => {}
    }
    let args = parse(&argv);
    // 画面の命令・通知領域のメニュー・窓の出来事は、この（主の）スレッドで動く。
    // そこから非同期の仕事を始められるよう、tokio をずっと使える状態にしておく
    let runtime = tauri::async_runtime::handle();
    let _tokio = runtime.inner().enter();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|h, argv, _cwd| {
            // 2 つめに開いたときは、動いている方で受ける（CLI の「起こす」もここに来る）
            let a = parse(&argv);
            let app = h.state::<Arc<App>>().inner().clone();
            if a.serve {
                tauri::async_runtime::spawn(async move { app.toggle_server(true, false).await });
            }
            if !a.hidden {
                show_main(h);
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let state = App::new(handle.clone(), args.hidden, args.port);
            app.manage(state.clone());
            tray::create(&handle)?;
            let (serve, load, at_login) = (args.serve, args.load_model.clone(), args.at_login);
            tauri::async_runtime::spawn(async move {
                state.report_failed_update();
                // 前に取ってきた新しい版を、サインイン時の起動ならここで入れて開き直す
                if !state.restore_update(at_login).await {
                    state.launch(serve, load).await
                }
            });
            if !args.hidden {
                show_main(&handle);
            }
            Ok(())
        })
        .on_window_event(|w, e| {
            if let WindowEvent::CloseRequested { api, .. } = e {
                if w.label() != "main" || QUITTING.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                let app = w.app_handle().state::<Arc<App>>().inner().clone();
                let keep = app.ui.lock().config.general.keep_running || app.hidden;
                if keep {
                    // 窓を閉じても、通知領域で動き続ける
                    let _ = w.hide();
                } else {
                    quit(w.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::current,
            commands::set_config,
            commands::reset_section,
            commands::set_settings_tab,
            commands::dismiss_error,
            commands::new_conversation,
            commands::open_conversation,
            commands::delete_conversation,
            commands::export_conversation,
            commands::rename_conversation,
            commands::search,
            commands::send,
            commands::stop,
            commands::answer,
            commands::attach,
            commands::remove_attachment,
            commands::set_workspace,
            commands::set_conversation_options,
            commands::review,
            commands::compact,
            commands::rewind,
            commands::restore_files,
            commands::select_project,
            commands::save_project,
            commands::delete_project,
            commands::move_to_project,
            commands::run_schedule_now,
            commands::refresh_skills,
            commands::import_skill,
            commands::create_skill,
            commands::delete_skill,
            commands::reveal_skill,
            commands::refresh_models,
            commands::set_chat_model,
            commands::load_model,
            commands::unload_model,
            commands::unload_all,
            commands::set_vision,
            commands::start_download,
            commands::cancel_download,
            commands::refresh_library,
            commands::stop_library,
            commands::train_add_files,
            commands::train_add_chats,
            commands::train_clear,
            commands::train_start,
            commands::train_resume,
            commands::train_discard,
            commands::train_stop,
            commands::train_samples,
            commands::train_delete,
            commands::create_media,
            commands::stop_create,
            commands::add_style,
            commands::delete_style,
            commands::delete_media,
            commands::reveal_media,
            commands::media_file,
            commands::media_source,
            commands::forget,
            commands::forget_all,
            commands::reload_memory,
            commands::toggle_server,
            commands::add_key,
            commands::remove_key,
            commands::update_key,
            commands::clear_new_key,
            commands::check_updates,
            commands::install_update,
            commands::open_link,
            commands::open_release,
            commands::memory_refresh,
            commands::memory_close,
            commands::memory_allow,
            commands::memory_never,
            commands::memory_close_registered,
            commands::reveal,
            commands::reveal_models,
            commands::copy_text,
            commands::voice_typing,
            commands::license,
            commands::cli_installed,
            commands::cli_install,
            commands::quit,
        ])
        .build(tauri::generate_context!())
        .expect("error while building lisorizon-winX")
        .run(|h, e| {
            if let RunEvent::ExitRequested { code, api, .. } = e {
                // 窓をすべて閉じても、終了の操作をするまでは動き続ける
                if code.is_none() && !QUITTING.load(Ordering::SeqCst) {
                    api.prevent_exit();
                    let _ = h;
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launch_arguments() {
        let a = parse(&["x".into(), "--serve".into(), "--hidden".into(), "--port".into(), "18081".into(), "--load-model".into(), "gemma".into()]);
        assert!(a.serve && a.hidden);
        assert_eq!(a.port, Some(18081));
        assert_eq!(a.load_model.as_deref(), Some("gemma"));
        assert_eq!(parse(&["x".into(), "--port".into(), "80".into()]).port, None);
    }
}
