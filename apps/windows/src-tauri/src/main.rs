#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{
    menu::{CheckMenuItem, CheckMenuItemBuilder, MenuBuilder, MenuEvent, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, Wry,
};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt as AutostartExt};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use tauri_plugin_store::StoreExt;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, VIRTUAL_KEY, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_MENU,
    VK_RCONTROL, VK_RMENU,
};

const BACKGROUND_WINDOW_LABEL: &str = "background";
const COPY_MENU_ID: &str = "copy";
const HOTKEY_PASTE_MENU_ID: &str = "toggle-paste-on-hotkey";
const STARTUP_MENU_ID: &str = "toggle-launch-on-startup";
const QUIT_MENU_ID: &str = "quit";
const SETTINGS_STORE_PATH: &str = "settings.json";
const SETTINGS_KEY: &str = "windows";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct AppSettings {
    launch_on_startup: bool,
    paste_on_hotkey: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CopyRequestPayload {
    insert_after_copy: bool,
}

struct AppState {
    settings: Mutex<AppSettings>,
}

fn emit_copy_request(app: &AppHandle, insert_after_copy: bool) {
    if let Some(window) = app.get_webview_window(BACKGROUND_WINDOW_LABEL) {
        let _ = window.emit(
            "copy-request",
            CopyRequestPayload {
                insert_after_copy,
            },
        );
    }
}

fn load_settings(app: &AppHandle) -> Result<AppSettings, String> {
    let store = app
        .store(SETTINGS_STORE_PATH)
        .map_err(|error| error.to_string())?;

    Ok(store
        .get(SETTINGS_KEY)
        .and_then(|value| serde_json::from_value::<AppSettings>(value).ok())
        .unwrap_or_default())
}

fn save_settings(app: &AppHandle, settings: &AppSettings) -> Result<(), String> {
    let store = app
        .store(SETTINGS_STORE_PATH)
        .map_err(|error| error.to_string())?;
    store.set(SETTINGS_KEY, json!(settings));
    store.save().map_err(|error| error.to_string())?;
    Ok(())
}

fn get_settings(app: &AppHandle) -> Result<AppSettings, String> {
    let state = app.state::<AppState>();
    let settings = state
        .settings
        .lock()
        .map_err(|_| "Unable to read app settings.".to_string())?;

    Ok(settings.clone())
}

fn replace_settings(app: &AppHandle, settings: AppSettings) -> Result<(), String> {
    save_settings(app, &settings).map_err(|error| error.to_string())?;

    let state = app.state::<AppState>();
    let mut current = state
        .settings
        .lock()
        .map_err(|_| "Unable to update app settings.".to_string())?;

    *current = settings;
    Ok(())
}

fn sync_autostart(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let manager = app.autolaunch();

    if enabled {
        manager.enable().map_err(|error| error.to_string())
    } else {
        match manager.disable() {
            Ok(()) => Ok(()),
            Err(error) => {
                let message = error.to_string();
                if message.contains("os error 2") || message.contains("cannot find the file") {
                    Ok(())
                } else {
                    Err(message)
                }
            }
        }
    }
}

fn toggle_paste_on_hotkey(app: &AppHandle, item: &CheckMenuItem<Wry>) -> Result<(), String> {
    let mut settings = get_settings(app)?;
    settings.paste_on_hotkey = !settings.paste_on_hotkey;

    replace_settings(app, settings.clone())?;
    item.set_checked(settings.paste_on_hotkey)
        .map_err(|error| error.to_string())
}

fn toggle_launch_on_startup(app: &AppHandle, item: &CheckMenuItem<Wry>) -> Result<(), String> {
    let mut settings = get_settings(app)?;
    settings.launch_on_startup = !settings.launch_on_startup;

    sync_autostart(app, settings.launch_on_startup)?;
    replace_settings(app, settings.clone())?;
    item.set_checked(settings.launch_on_startup)
        .map_err(|error| error.to_string())
}

fn unicode_keyboard_input(scan_code: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: scan_code,
                dwFlags: flags | KEYEVENTF_UNICODE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn is_key_pressed(state: i16) -> bool {
    state < 0
}

fn any_modifier_pressed_with<F>(key_state: F) -> bool
where
    F: Fn(VIRTUAL_KEY) -> i16,
{
    [
        VK_CONTROL,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_MENU,
        VK_LMENU,
        VK_RMENU,
    ]
    .into_iter()
    .any(|key| is_key_pressed(key_state(key)))
}

fn any_modifier_pressed() -> bool {
    any_modifier_pressed_with(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) })
}

fn wait_for_hotkey_modifiers_to_clear(timeout: Duration, poll_interval: Duration) -> Result<(), String> {
    let started_at = Instant::now();

    while started_at.elapsed() < timeout {
        if !any_modifier_pressed() {
            return Ok(());
        }

        sleep(poll_interval);
    }

    Err("Ctrl or Alt stayed pressed too long, so the timestamp was only copied.".to_string())
}

fn build_unicode_inputs(value: &str) -> Vec<INPUT> {
    let mut inputs = Vec::with_capacity(value.encode_utf16().count() * 2);

    for code_unit in value.encode_utf16() {
        inputs.push(unicode_keyboard_input(code_unit, KEYBD_EVENT_FLAGS(0)));
        inputs.push(unicode_keyboard_input(code_unit, KEYEVENTF_KEYUP));
    }

    inputs
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err("Unable to inject the timestamp text into the focused app.".to_string());
    }

    Ok(())
}

#[tauri::command]
fn insert_timestamp_text(value: String) -> Result<(), String> {
    if value.is_empty() {
        return Ok(());
    }

    wait_for_hotkey_modifiers_to_clear(Duration::from_millis(750), Duration::from_millis(10))?;
    send_inputs(&build_unicode_inputs(&value))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state == ShortcutState::Pressed
                        && *shortcut
                            == Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyT)
                    {
                        let insert_after_copy = get_settings(app)
                            .map(|settings| settings.paste_on_hotkey)
                            .unwrap_or(false);

                        emit_copy_request(app, insert_after_copy);
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![insert_timestamp_text])
        .setup(|app| {
            app.handle().plugin(tauri_plugin_autostart::init(
                MacosLauncher::LaunchAgent,
                None::<Vec<&str>>,
            ))?;

            let settings = load_settings(app.handle()).map_err(std::io::Error::other)?;
            sync_autostart(app.handle(), settings.launch_on_startup).map_err(std::io::Error::other)?;
            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
            });

            let copy_item = MenuItemBuilder::with_id(COPY_MENU_ID, "Copy current time").build(app)?;
            let paste_on_hotkey_item =
                CheckMenuItemBuilder::with_id(HOTKEY_PASTE_MENU_ID, "Paste current time with Ctrl+Alt+T")
                    .checked(settings.paste_on_hotkey)
                    .build(app)?;
            let launch_on_startup_item =
                CheckMenuItemBuilder::with_id(STARTUP_MENU_ID, "Launch on Windows startup")
                    .checked(settings.launch_on_startup)
                    .build(app)?;
            let quit_item = MenuItemBuilder::with_id(QUIT_MENU_ID, "Quit").build(app)?;
            let menu = MenuBuilder::new(app)
                .items(&[
                    &copy_item,
                    &paste_on_hotkey_item,
                    &launch_on_startup_item,
                    &quit_item,
                ])
                .build()?;

            let paste_on_hotkey_handle = paste_on_hotkey_item.clone();
            let launch_on_startup_handle = launch_on_startup_item.clone();

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event: MenuEvent| match event.id().as_ref() {
                    COPY_MENU_ID => emit_copy_request(app, false),
                    HOTKEY_PASTE_MENU_ID => {
                        if let Err(error) = toggle_paste_on_hotkey(app, &paste_on_hotkey_handle) {
                            eprintln!("failed to toggle paste-on-hotkey: {error}");
                        }
                    }
                    STARTUP_MENU_ID => {
                        if let Err(error) =
                            toggle_launch_on_startup(app, &launch_on_startup_handle)
                        {
                            eprintln!("failed to toggle launch-on-startup: {error}");
                        }
                    }
                    QUIT_MENU_ID => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray: &TrayIcon<_>, event: TrayIconEvent| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        emit_copy_request(tray.app_handle(), false);
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }

            tray_builder.build(app)?;

            app.global_shortcut().register(Shortcut::new(
                Some(Modifiers::CONTROL | Modifiers::ALT),
                Code::KeyT,
            ))?;

            if let Some(window) = app.get_webview_window(BACKGROUND_WINDOW_LABEL) {
                let _ = window.hide();
            }

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running timestamp-copy");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_unicode_inputs_for_each_utf16_code_unit() {
        let inputs = build_unicode_inputs("3:56:07PM");

        assert_eq!(inputs.len(), 18);
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wVk, VIRTUAL_KEY(0));
            assert_eq!(inputs[0].Anonymous.ki.wScan, '3' as u16);
            assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE);
            assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn detects_pressed_modifiers_from_async_key_state_values() {
        assert!(any_modifier_pressed_with(|key| {
            if key == VK_MENU {
                -1
            } else {
                0
            }
        }));

        assert!(!any_modifier_pressed_with(|_| 0));
    }
}
