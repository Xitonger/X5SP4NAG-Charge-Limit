//! 极简日志：%APPDATA%\\X5SP4NAG-Charge-Limit\\log.txt（每次只追加一行，便于排障）

use std::fs::OpenOptions;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn write(msg: &str) {
    let dir = super::config::dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("log.txt");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= 1024 * 1024) {
        let _ = std::fs::rename(&path, dir.join("log.previous.txt"));
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] {msg}");
    }
}
