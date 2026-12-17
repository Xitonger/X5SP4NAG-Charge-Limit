//! 配置：%APPDATA%\\X5SP4NAG-Charge-Limit\\config.json
//! 只有两个字段，直接用 serde_json 读写，省掉 derive 宏的编译开销。

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("X5SP4NAG-Charge-Limit")
}

pub fn path() -> PathBuf {
    dir().join("config.json")
}

use std::io::{self, Write};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Missing,
    Invalid,
    Known(u8),
}

fn parse(text: &str) -> Target {
    match serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("limit")?.as_u64())
    {
        Some(n @ 50..=100) if super::LIMITS.contains(&(n as u8)) => Target::Known(n as u8),
        _ => Target::Invalid,
    }
}
fn marker() -> PathBuf {
    dir().join("unverified.flag")
}
pub fn begin_change() -> io::Result<()> {
    fs::create_dir_all(dir())?;
    replace(&marker(), b"unverified")
}
pub fn finish_change() -> io::Result<()> {
    fs::remove_file(marker())
}
pub fn load() -> Target {
    load_files(path(), marker())
}
fn load_files(config: PathBuf, flag: PathBuf) -> Target {
    // 写入与回读之间退出时，禁止下一次启动重放旧配置。
    if flag.try_exists().unwrap_or(true) {
        return Target::Invalid;
    }

    match fs::read_to_string(config) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Target::Missing,
        Err(_) => Target::Invalid,
    }
}
pub fn save(limit: u8, autostart: bool) -> io::Result<()> {
    fs::create_dir_all(dir())?;
    let text = serde_json::json!({"limit":limit,"autostart":autostart}).to_string();
    replace(&path(), text.as_bytes())
}
fn replace(dest: &std::path::Path, data: &[u8]) -> io::Result<()> {
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = fs::File::create_new(&tmp)?;
    let result = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, dest));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
#[test]
fn config_validation() {
    for bad in [
        "{",
        "{}",
        r#"{"limit":-1}"#,
        r#"{"limit":0}"#,
        r#"{"limit":101}"#,
        r#"{"limit":1}"#,
        r#"{"limit":55}"#,
        r#"{"limit":"80"}"#,
    ] {
        assert_eq!(parse(bad), Target::Invalid);
    }
    for n in super::LIMITS {
        assert_eq!(
            parse(&serde_json::json!({"limit":n}).to_string()),
            Target::Known(n)
        );
    }
}
#[test]
fn replace_existing() {
    let p = std::env::temp_dir().join(format!("charge-test-{}.json", std::process::id()));
    fs::File::create_new(&p).unwrap();
    replace(&p, b"new").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"new");
    fs::remove_file(p).unwrap();
}

#[test]
fn interrupted_change_blocks_replay() {
    let root = std::env::temp_dir().join(format!("charge-restart-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let cfg = root.join("config.json");
    let flag = root.join("unverified.flag");
    let read = || load_files(cfg.clone(), flag.clone());
    assert_eq!(read(), Target::Missing);
    replace(&cfg, br#"{"limit":80}"#).unwrap();
    assert_eq!(read(), Target::Known(80));
    replace(&flag, b"unverified").unwrap();
    assert_eq!(read(), Target::Invalid);
    replace(&cfg, br#"{"limit":60}"#).unwrap();
    assert_eq!(read(), Target::Invalid);
    fs::remove_file(&flag).unwrap();
    assert_eq!(read(), Target::Known(60));
    fs::remove_file(cfg).unwrap();
    fs::remove_dir(root).unwrap();
}
