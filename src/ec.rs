//! EC 协议（照抄实测可用的 charge.pyw 实现，未改动协议本身）
//!
//! - 设备：\.\ACPIDriver / \.\ACPIH，CreateFileW + GENERIC_READ|WRITE + FILE_SHARE_READ|WRITE，OPEN_EXISTING
//! - 读   IOCTL 0x9C40A488：输入 4 字节小端地址，输出 4 字节（取低 8 位）
//! - 写   IOCTL 0x9C40A48C：输入 8 字节（地址 + 值，各 4 字节小端）
//! - 寄存器 0x07B9 = 充电上限百分比（0..100），读回值 AND 0x7F 才是有效上限

use std::ffi::c_void;

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

const IOCTL_EC_READ: u32 = 0x9C40A488;
const IOCTL_EC_WRITE: u32 = 0x9C40A48C;
const DEVICE_PATHS: [&str; 2] = ["\\\\.\\ACPIDriver", "\\\\.\\ACPIH"];

pub const REG_LIMIT: u32 = 0x07B9;

struct Ec(HANDLE);

impl Drop for Ec {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Ec {
    fn open() -> Option<Ec> {
        for path in DEVICE_PATHS {
            let wide = HSTRING::from(path);
            let handle = unsafe {
                CreateFileW(
                    PCWSTR::from_raw(wide.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            if let Ok(h) = handle {
                return Some(Ec(h));
            }
        }
        None
    }

    fn read(&self, addr: u32) -> Option<u8> {
        let input = addr.to_le_bytes();
        let mut output = [0u8; 4];
        let mut returned: u32 = 0;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_EC_READ,
                Some(input.as_ptr() as *const c_void),
                4,
                Some(output.as_mut_ptr() as *mut c_void),
                4,
                Some(&mut returned),
                None,
            )
            .ok()?;
        }
        decode(output, returned)
    }

    fn write(&self, addr: u32, value: u32) -> bool {
        let mut input = [0u8; 8];
        input[..4].copy_from_slice(&addr.to_le_bytes());
        input[4..].copy_from_slice(&value.to_le_bytes());
        let mut output = [0u8; 4];
        let mut returned: u32 = 0;
        unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_EC_WRITE,
                Some(input.as_ptr() as *const c_void),
                input.len() as u32,
                Some(output.as_mut_ptr() as *mut c_void),
                4,
                Some(&mut returned),
                None,
            )
            .is_ok()
        }
    }
}

/// 读当前上限百分比（0..100；0 表示不限制）。
pub fn read_limit() -> Option<u8> {
    let ec = Ec::open()?;
    ec.read(REG_LIMIT)
}

/// 写上限百分比。成功仅代表 DeviceIoControl 成功，不代表固件已接受。
pub fn write_limit(percent: u32) -> bool {
    if !matches!(percent, 0 | 50 | 60 | 70 | 80 | 90) {
        return false;
    }
    match Ec::open() {
        Some(ec) => ec.write(REG_LIMIT, percent),
        None => false,
    }
}

fn decode(output: [u8; 4], returned: u32) -> Option<u8> {
    let raw = output[0] & 0x7f;
    (returned == 4 && raw <= 100).then_some(raw)
}
#[test]
fn validate_reply() {
    for n in [0, 1, 2, 3, 5] {
        assert_eq!(decode([0; 4], n), None);
    }
    assert_eq!(decode([0xff; 4], 4), None);
    assert_eq!(decode([0xd0; 4], 4), Some(80));
    assert_eq!(decode([0; 4], 4), Some(0));
}
