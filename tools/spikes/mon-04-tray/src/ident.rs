//! Application identity for toasts of an unpackaged app, per user (HKCU), the layout the
//! Windows App SDK writes for unpackaged apps (`AppNotificationUtility.cpp`, `RegisterAssets`
//! and `RegisterComServer`):
//!
//! - `HKCU\Software\Classes\AppUserModelId\<AUMID>`: `DisplayName`, `IconUri`, `CustomActivator`
//! - `HKCU\Software\Classes\CLSID\<CLSID>\LocalServer32`: `"<exe>" -ToastActivated`

use std::path::Path;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

use crate::{clsid_str, AUMID};

pub const COM_ARG: &str = "-ToastActivated";

pub fn aumid_key() -> String {
    format!(r"Software\Classes\AppUserModelId\{AUMID}")
}

pub fn clsid_key() -> String {
    format!(r"Software\Classes\CLSID\{}", clsid_str())
}

fn set(subkey: &str, name: Option<&str>, value: &str, kind: REG_VALUE_TYPE) -> Result<(), String> {
    let mut key = HKEY::default();
    // SAFETY: valid strings and an out pointer that outlives the call.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(subkey),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyExW {subkey}: {err:?}"));
    }
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: reinterprets the u16 buffer as bytes for the length of the buffer.
    let bytes = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
    let name = name.map(HSTRING::from);
    let name_ptr = name.as_ref().map_or(PCWSTR::null(), |n| PCWSTR(n.as_ptr()));
    // SAFETY: `key` is open; the name and data buffers outlive the call.
    let err = unsafe { RegSetValueExW(key, name_ptr, None, kind, Some(bytes)) };
    // SAFETY: closes the key opened above, once.
    unsafe {
        let _ = RegCloseKey(key);
    }
    if err != ERROR_SUCCESS {
        return Err(format!("RegSetValueExW {subkey}: {err:?}"));
    }
    Ok(())
}

/// Writes the identity. Returns the lines to log.
pub fn register(exe: &Path, icon: &Path, extra: &str) -> Result<Vec<String>, String> {
    let display = "Senvakara spike MON-04";
    let icon = icon.display().to_string();
    let server = format!("\"{}\" {COM_ARG}{extra}", exe.display());
    set(&aumid_key(), Some("DisplayName"), display, REG_EXPAND_SZ)?;
    set(&aumid_key(), Some("IconUri"), &icon, REG_EXPAND_SZ)?;
    set(&aumid_key(), Some("CustomActivator"), &clsid_str(), REG_SZ)?;
    let server_key = format!(r"{}\LocalServer32", clsid_key());
    set(&server_key, None, &server, REG_SZ)?;
    Ok(vec![
        format!(r"HKCU\{} DisplayName={display}", aumid_key()),
        format!(r"HKCU\{} IconUri={icon}", aumid_key()),
        format!(r"HKCU\{} CustomActivator={}", aumid_key(), clsid_str()),
        format!(r"HKCU\{server_key} (default)={server}"),
    ])
}

/// The per-app key Windows itself creates once toasts of this AUMID were shown
/// (`LastNotificationAddedTime`, `PeriodicNotificationCount`, seen 2026-12-11).
pub fn windows_settings_key() -> String {
    format!(r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{AUMID}")
}

/// Removes our two keys and the one Windows made for this AUMID; a missing key is fine.
pub fn unregister() -> Vec<String> {
    let mut lines = Vec::new();
    for key in [aumid_key(), clsid_key(), windows_settings_key()] {
        // SAFETY: valid string; deletes only the spike's own keys below HKCU.
        let err = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key.as_str())) };
        let state = if err == ERROR_SUCCESS {
            "deleted".to_string()
        } else if err == ERROR_FILE_NOT_FOUND {
            "was not there".to_string()
        } else {
            format!("error {err:?}")
        };
        lines.push(format!(r"HKCU\{key}: {state}"));
    }
    lines
}
