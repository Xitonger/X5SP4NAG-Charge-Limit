//! 开机自启：HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\\X5SP4NAG-Charge-Limit

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "X5SP4NAG-Charge-Limit";

fn open_run_key() -> Option<HKEY> {
    let mut key = HKEY::default();
    let sub = HSTRING::from(RUN_KEY);
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(sub.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut key,
        )
    };
    if rc == ERROR_SUCCESS {
        Some(key)
    } else {
        None
    }
}

/// 注册表里是否存在 X5SP4NAG-Charge-Limit 项。
pub fn is_enabled() -> bool {
    let Some(key) = open_run_key() else {
        return false;
    };
    let name = HSTRING::from(VALUE_NAME);
    let mut size: u32 = 0;
    let rc = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR::from_raw(name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    rc == ERROR_SUCCESS
}

/// 开启/关闭自启，返回是否成功。
pub fn set(on: bool) -> bool {
    let Some(key) = open_run_key() else {
        return false;
    };
    let name = HSTRING::from(VALUE_NAME);
    let ok = if on {
        let exe = std::env::current_exe().unwrap_or_default();
        let quoted = format!("\"{}\"", exe.display());
        let wide: Vec<u16> = quoted.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
        let rc = unsafe {
            RegSetValueExW(
                key,
                PCWSTR::from_raw(name.as_ptr()),
                None,
                REG_SZ,
                Some(&bytes),
            )
        };
        rc == ERROR_SUCCESS
    } else {
        let rc = unsafe { RegDeleteValueW(key, PCWSTR::from_raw(name.as_ptr())) };
        rc == ERROR_SUCCESS
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    ok
}
