//! 画面（Web）から呼ぶ命令

use crate::state::{self, App};
use lisorizon_core::access::APIKey;
use lisorizon_core::agent::ApprovalDecision;
use lisorizon_core::config::{paths, AppConfig};
use lisorizon_core::conversation::{Conversation, ConversationMode};
use lisorizon_core::scheduling::Priority;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;
use uuid::Uuid;

type S<'a> = State<'a, Arc<App>>;

#[tauri::command]
pub fn snapshot(app: S) -> Value {
    app.snapshot()
}
#[tauri::command]
pub fn current(app: S) -> Conversation {
    app.current()
}
#[tauri::command]
pub fn set_config(app: S, config: AppConfig) {
    app.inner().set_config(config);
}
#[tauri::command]
pub fn reset_section(app: S, section: String) {
    let mut c = app.ui.lock().config.clone();
    c.reset(&section);
    app.inner().set_config(c);
}
#[tauri::command]
pub fn set_settings_tab(app: S, tab: String) {
    app.ui.lock().settings_tab = tab;
}
#[tauri::command]
pub fn dismiss_error(app: S) {
    app.ui.lock().error = None;
    app.emit_state();
}

// 会話

#[tauri::command]
pub fn new_conversation(app: S, work: bool, workspace: Option<String>) {
    app.new_conversation(if work { ConversationMode::Work } else { ConversationMode::Chat }, workspace);
}
#[tauri::command]
pub fn open_conversation(app: S, id: Uuid) {
    app.open(id);
}
/// 会話を Markdown のファイルに書き出す
#[tauri::command]
pub fn export_conversation(app: S, id: Uuid, path: String) -> Result<(), String> {
    let c = {
        let ui = app.ui.lock();
        if ui.current.id == id { Some(ui.current.clone()) } else { None }
    };
    let c = c.or_else(|| app.store.load(&id)).ok_or_else(|| lisorizon_core::lang::say("会話が見つかりません。", "Conversation not found."))?;
    let p = PathBuf::from(&path);
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("txt") || e.eq_ignore_ascii_case("markdown")) {
        return Err(lisorizon_core::lang::say("保存先は .md か .txt にしてください。", "Save as .md or .txt."));
    }
    std::fs::write(&p, c.to_markdown()).map_err(|e| e.to_string())?;
    state::reveal(&p);
    Ok(())
}
#[tauri::command]
pub fn delete_conversation(app: S, id: Uuid) {
    app.delete(id);
}
#[tauri::command]
pub fn rename_conversation(app: S, id: Uuid, title: String) {
    app.rename(id, &title);
}
#[tauri::command]
pub fn search(app: S, query: String) {
    app.set_query(&query);
}
#[tauri::command]
pub fn send(app: S, text: String) {
    app.inner().send(&text);
}
#[tauri::command]
pub fn stop(app: S) {
    app.stop();
}
#[tauri::command]
pub fn answer(app: S, decision: ApprovalDecision) {
    app.answer(decision);
}
#[tauri::command]
pub fn attach(app: S, paths: Vec<String>) {
    app.attach(paths);
}
#[tauri::command]
pub fn remove_attachment(app: S, id: Uuid) {
    app.remove_attachment(id);
}
#[tauri::command]
pub fn set_workspace(app: S, path: String) {
    app.set_workspace(path);
}
#[tauri::command]
pub fn set_conversation_options(app: S, tools: Option<bool>, approval: Option<String>) {
    app.set_conversation_options(tools, approval);
}
#[tauri::command]
pub fn rewind(app: S, id: Uuid, text: Option<String>, restore: bool) {
    app.inner().rewind(id, text, restore);
}
#[tauri::command]
pub fn restore_files(app: S, id: Uuid) {
    app.restore_files(id);
}
#[tauri::command]
pub fn review(app: S) {
    app.inner().review();
}
#[tauri::command]
pub fn compact(app: S) {
    app.inner().compact_now();
}

// プロジェクト

#[tauri::command]
pub fn select_project(app: S, id: Option<Uuid>) {
    app.inner().select_project(id);
}
#[tauri::command]
pub fn save_project(app: S, project: lisorizon_core::project::Project) {
    app.inner().save_project(project);
}
#[tauri::command]
pub fn delete_project(app: S, id: Uuid) {
    app.inner().delete_project(id);
}
#[tauri::command]
pub fn move_to_project(app: S, conversation: Uuid, project: Option<Uuid>) {
    app.move_to_project(conversation, project);
}

// 定期実行

#[tauri::command]
pub fn run_schedule_now(app: S, id: Uuid) {
    app.inner().run_schedule_now(id);
}

// スキル

#[tauri::command]
pub fn refresh_skills(app: S) {
    app.refresh_skills();
}
#[tauri::command]
pub fn import_skill(app: S, path: String) {
    app.import_skill(&path);
}
#[tauri::command]
pub fn create_skill(app: S, name: String, description: String, body: String) -> Result<(), String> {
    app.create_skill(&name, &description, &body)
}
#[tauri::command]
pub fn delete_skill(app: S, name: String) {
    app.delete_skill(&name);
}
#[tauri::command]
pub fn reveal_skill(app: S, name: Option<String>) {
    let found = name.and_then(|n| app.ui.lock().skills.iter().find(|k| k.name == n).map(|k| k.dir.clone()));
    state::reveal(&found.unwrap_or_else(lisorizon_core::skills::user_dir));
}

// モデル

#[tauri::command]
pub fn refresh_models(app: S) {
    app.refresh();
    app.emit_state();
}
#[tauri::command]
pub fn set_chat_model(app: S, name: String) {
    app.inner().set_chat_model(&name);
}
#[tauri::command]
pub async fn load_model(app: S<'_>, name: String) -> Result<(), ()> {
    app.inner().load(&name).await;
    Ok(())
}
#[tauri::command]
pub async fn unload_model(app: S<'_>, name: String) -> Result<(), ()> {
    app.inner().unload(&name).await;
    Ok(())
}
#[tauri::command]
pub async fn unload_all(app: S<'_>) -> Result<(), ()> {
    app.inner().unload_all().await;
    Ok(())
}
#[tauri::command]
pub fn set_vision(app: S, name: String, mode: String) {
    app.inner().set_vision(&name, &mode);
}
#[tauri::command]
pub fn start_download(app: S, repo: String) {
    if let Err(e) = app.inner().pull(&repo) {
        app.ui.lock().error = Some(e.message);
        app.emit_state();
    }
}
#[tauri::command]
pub fn cancel_download(app: S) {
    app.downloader.cancel();
}

// 資料

#[tauri::command]
pub fn refresh_library(app: S) {
    app.inner().refresh_library();
}
#[tauri::command]
pub fn stop_library(app: S) {
    app.stop_library();
}

// 学習

#[tauri::command]
pub fn train_add_files(app: S, files: Vec<String>) {
    app.train_add_files(files);
}
#[tauri::command]
pub fn train_add_chats(app: S, ids: Vec<uuid::Uuid>) {
    let chats = ids.into_iter().filter_map(|id| app.store.load(&id)).collect();
    app.train_add_chats(chats);
}
#[tauri::command]
pub fn train_clear(app: S) {
    app.train_clear();
}
#[tauri::command]
pub fn train_start(app: S, form: crate::state::training::TrainForm) -> Result<(), String> {
    app.inner().train_start(form)
}
#[tauri::command]
pub fn train_resume(app: S) {
    app.inner().train_resume();
}
#[tauri::command]
pub fn train_discard(app: S) {
    app.train_discard();
}
#[tauri::command]
pub fn train_stop(app: S) {
    app.train_stop();
}
#[tauri::command]
pub fn train_samples(app: S, model: String) -> Vec<crate::state::training::Compared> {
    app.train_samples(&model)
}
#[tauri::command]
pub async fn train_delete(app: S<'_>, model: String) -> Result<(), String> {
    app.inner().train_delete(&model).await;
    Ok(())
}

// 画像・動画をつくる

#[tauri::command]
pub fn create_media(app: S, form: state::create::Form) -> Result<(), String> {
    app.inner().create(form)
}
#[tauri::command]
pub fn stop_create(app: S) {
    app.stop_create();
}
#[tauri::command]
pub fn add_style(app: S, folder: String) -> Result<(), String> {
    app.add_style(std::path::Path::new(&folder))
}
#[tauri::command]
pub fn delete_style(app: S, name: String) {
    app.delete_style(&name);
}
#[tauri::command]
pub fn delete_media(app: S, file: String) {
    app.delete_media(&file);
}
#[tauri::command]
pub fn reveal_media(file: String) {
    if let Some(p) = state::create::media_path(&file) {
        state::reveal(&p);
    }
}
/// 作った画像・動画の中身（画面に出すため）
#[tauri::command]
pub async fn media_file(file: String) -> Result<tauri::ipc::Response, String> {
    let p = state::create::media_path(&file).ok_or("not found")?;
    tokio::fs::read(p).await.map(tauri::ipc::Response::new).map_err(|e| e.to_string())
}
/// 作った画像の場所（元の画像として使うため）
#[tauri::command]
pub fn media_source(file: String) -> Option<String> {
    state::create::media_path(&file).map(|p| p.to_string_lossy().into_owned())
}

// 覚えておくこと

#[tauri::command]
pub fn forget(app: S, id: Uuid) {
    app.forget(id);
}
#[tauri::command]
pub fn forget_all(app: S) {
    app.forget_all();
}
#[tauri::command]
pub fn reload_memory(app: S) {
    app.reload_memory();
}

// API

#[tauri::command]
pub async fn toggle_server(app: S<'_>, on: bool) -> Result<(), ()> {
    app.inner().toggle_server(on, true).await;
    Ok(())
}
#[tauri::command]
pub fn add_key(app: S, name: String, priority: Priority, can_manage: bool) {
    app.inner().add_key(&name, priority, can_manage);
}
#[tauri::command]
pub fn remove_key(app: S, id: Uuid) {
    app.inner().remove_key(id);
}
#[tauri::command]
pub fn update_key(app: S, id: Uuid, priority: Priority, can_manage: bool, auto_load: Option<bool>, models: Option<Vec<String>>, max_tokens: Option<u32>) {
    let k = app.ui.lock().keys.iter().find(|k| k.id == id).cloned();
    if let Some(k) = k {
        app.inner().update_key(APIKey { priority, can_manage, auto_load, models, max_tokens, ..k });
    }
}
#[tauri::command]
pub fn clear_new_key(app: S) {
    app.ui.lock().new_key = None;
    app.emit_state();
}

// そのほか

#[tauri::command]
pub async fn check_updates(app: S<'_>) -> Result<(), ()> {
    app.inner().check_for_updates(true).await;
    Ok(())
}
/// 用意のできた新しい版を今すぐ入れる（アプリを終えて、入れたあとに開き直す）
#[tauri::command]
pub fn install_update(app: S) {
    app.inner().install_update_now();
}
/// 返事の中の住所を開く（https だけ）
#[tauri::command]
pub fn open_link(url: String) {
    state::open_url(&url);
}
#[tauri::command]
pub fn open_release(app: S) {
    app.open_release();
}
#[tauri::command]
pub fn reveal(what: String) {
    let p = match what.as_str() {
        "config" => paths::config(),
        "conversations" => paths::conversations(),
        _ => return,
    };
    state::reveal(&p);
}
#[tauri::command]
pub fn reveal_models(app: S) {
    state::reveal(&app.folder());
}
/// Windows の音声入力（Win+H）を始める。入力欄に話した言葉が入る
#[tauri::command]
pub fn voice_typing() -> Result<(), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_H, VK_LWIN};
    let key = |vk: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, time: 0, dwExtraInfo: 0 } },
    };
    let inputs = [key(VK_LWIN, false), key(VK_H, false), key(VK_H, true), key(VK_LWIN, true)];
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        return Err(lisorizon_core::lang::say("音声入力を始められませんでした。Windows キー + H を押してください。", "Could not start voice typing. Press Windows key + H."));
    }
    Ok(())
}
#[tauri::command]
pub fn copy_text(text: String) {
    let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
}
/// ライセンスの文（アプリに同梱したもの）
#[tauri::command]
pub fn license(handle: tauri::AppHandle, page: String) -> String {
    use tauri::Manager;
    let name = match page.as_str() {
        "brand" => "BRAND_GUIDELINES.md",
        "parts" => "THIRD_PARTY_LICENSES.txt",
        _ => "LICENSE.txt",
    };
    let mut places: Vec<PathBuf> = vec![];
    if let Ok(r) = handle.path().resource_dir() {
        places.push(r.join(name));
    }
    // 開発中のビルドは、リポジトリの中の文を読む
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    places.push(root.join(if name == "LICENSE.txt" { "LICENSE" } else { name }));
    places.iter().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|| lisorizon_core::lang::say("ライセンス文が見つかりません。", "License text not found."))
}
#[tauri::command]
pub fn cli_installed() -> Option<String> {
    crate::cli_install::installed()
}
#[tauri::command]
pub fn cli_install(app: S, install: bool) -> String {
    let message = if install { crate::cli_install::install() } else { crate::cli_install::uninstall() };
    // できたときだけ設定に残す（外したら、次に開いたときに、また入れない）
    if crate::cli_install::installed().is_some() == install {
        let mut c = app.inner().ui.lock().config.clone();
        c.cli.install = install;
        app.inner().set_config(c);
    }
    message
}
#[tauri::command]
pub fn quit(handle: tauri::AppHandle) {
    crate::quit(&handle);
}

// MARK: メモリを空ける

#[tauri::command]
pub fn memory_refresh(app: S) {
    app.inner().refresh_reclaim();
}
#[tauri::command]
pub fn memory_close(app: S, pid: u32) {
    app.inner().close_by_hand(pid);
}
#[tauri::command]
pub fn memory_allow(app: S, pid: u32) {
    app.inner().allow_closing(pid);
}
#[tauri::command]
pub fn memory_never(app: S, pid: u32) {
    app.inner().never_close(pid);
}
#[tauri::command]
pub async fn memory_close_registered(app: S<'_>) -> Result<(), ()> {
    let app = app.inner().clone();
    app.reclaim_memory(None, true, &lisorizon_core::lang::say("画面から", "by hand")).await;
    Ok(())
}
