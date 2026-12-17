//! 运行时用 GDI 画电池图标（不依赖图标文件/资源编译器）。
//!
//! 尺寸来自 GetSystemMetricsForDpi(SM_CXSMICON)：100% 缩放是 16px，150% 是 24px，200% 是 32px …
//! 内部按 32 单位的设计栅格等比缩放，所以任何尺寸都是重新绘制而不是拉伸放大。

use std::ffi::c_void;
use std::mem::size_of;

use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS,
    HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

const GRID: f32 = 32.0;

const BORDER: [u8; 4] = [0xF6, 0x82, 0x3B, 0xFF]; // 蓝 #3B82F6
const FILL_OK: [u8; 4] = [0x5E, 0xC5, 0x22, 0xFF]; // 绿 #22C55E
const FILL_STOP: [u8; 4] = [0x0B, 0x9E, 0xF5, 0xFF]; // 橙 #F59E0B
const FILL_LOW: [u8; 4] = [0x44, 0x44, 0xEF, 0xFF]; // 红 #EF4444

fn rect(px: &mut [u8], size: i32, x0: f32, y0: f32, x1: f32, y1: f32, color: [u8; 4]) {
    let unit = size as f32 / GRID;
    let ix0 = (x0 * unit).round() as i32;
    let iy0 = (y0 * unit).round() as i32;
    let ix1 = (x1 * unit).round() as i32;
    let iy1 = (y1 * unit).round() as i32;
    for y in iy0..=iy1 {
        for x in ix0..=ix1 {
            if x < 0 || y < 0 || x >= size || y >= size {
                continue;
            }
            let idx = ((y * size + x) * 4) as usize;
            px[idx..idx + 4].copy_from_slice(&color);
        }
    }
}

fn draw(px: &mut [u8], size: i32, pct: Option<u8>, stopped: bool) {
    let fill = match pct {
        Some(p) if p < 20 => FILL_LOW,
        _ if stopped => FILL_STOP,
        _ => FILL_OK,
    };
    // 外壳（32 单位栅格：主体 1..24 / 8..23，电极 25..27 / 12..18）
    rect(px, size, 1.0, 8.0, 24.0, 9.0, BORDER);
    rect(px, size, 1.0, 22.0, 24.0, 23.0, BORDER);
    rect(px, size, 1.0, 8.0, 2.0, 23.0, BORDER);
    rect(px, size, 23.0, 8.0, 24.0, 23.0, BORDER);
    rect(px, size, 25.0, 12.0, 27.0, 18.0, BORDER);

    // 电量填充：内腔 x 4..=21（宽 18），y 11..=20
    let level = pct.unwrap_or(0).min(100) as f32;
    let width = (18.0 * level / 100.0).round();
    if width > 0.0 {
        rect(px, size, 4.0, 11.0, 3.0 + width, 20.0, fill);
    }
}

/// 按给定像素尺寸画并创建一个图标；失败返回 None。
pub fn create(pct: Option<u8>, stopped: bool, size: i32) -> Option<HICON> {
    let size = size.clamp(16, 64);
    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size; // 自上而下
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = 0; // BI_RGB

        let mut bits: *mut c_void = std::ptr::null_mut();
        let color_bmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let px = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
        draw(px, size, pct, stopped);

        let mask_bmp = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info).ok();

        let _ = DeleteObject(HGDIOBJ(color_bmp.0));
        let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
        icon
    }
}
