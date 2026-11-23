//! 记住每个视频播放到哪里，下次打开从那里继续。
//!
//! 存在 `~/Library/Application Support/Lumen/positions.txt`，每行 `秒数<TAB>路径`，
//! 最近写入的在最后；超过上限时丢掉最早的。
use std::path::{Path, PathBuf};

/// 最多记住多少个视频
const MAX: usize = 500;
/// 开头这么多秒以内不记（刚点开就关掉）
pub const MIN_SECS: f64 = 5.0;
/// 离结尾这么近就当作看完了，不再记
pub const END_MARGIN: f64 = 8.0;

fn file() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Application Support/Lumen/positions.txt")
}

fn parse(text: &str) -> Vec<(f64, String)> {
    text.lines()
        .filter_map(|l| {
            let (s, p) = l.split_once('\t')?;
            Some((s.parse().ok()?, p.to_string()))
        })
        .collect()
}

fn render(entries: &[(f64, String)]) -> String {
    entries.iter().map(|(s, p)| format!("{s:.1}\t{p}\n")).collect()
}

/// 在列表里更新一个视频的位置；`secs` 为 None 表示删除
fn update(entries: &mut Vec<(f64, String)>, path: &str, secs: Option<f64>) {
    entries.retain(|(_, p)| p != path);
    if let Some(s) = secs {
        entries.push((s, path.to_string()));
    }
    if entries.len() > MAX {
        let drop = entries.len() - MAX;
        entries.drain(..drop);
    }
}

/// 读取上次的位置
pub fn load(path: &Path) -> Option<f64> {
    load_from(&file(), path)
}

fn load_from(store: &Path, path: &Path) -> Option<f64> {
    let key = path.to_string_lossy();
    let text = std::fs::read_to_string(store).ok()?;
    parse(&text).into_iter().rev().find(|(_, p)| *p == key).map(|(s, _)| s)
}

/// 记下当前位置；太靠前或已经看完就删除记录
pub fn save(path: &Path, pos: f64, duration: Option<f64>) {
    save_to(&file(), path, pos, duration);
}

fn should_keep(pos: f64, duration: Option<f64>) -> bool {
    pos >= MIN_SECS && duration.is_none_or(|d| pos < d - END_MARGIN)
}

fn save_to(store: &Path, path: &Path, pos: f64, duration: Option<f64>) {
    let key = path.to_string_lossy();
    // 路径里有换行或制表符的就不记了，免得弄坏文件格式
    if key.contains(['\n', '\t']) {
        return;
    }
    let mut entries = std::fs::read_to_string(store).map(|t| parse(&t)).unwrap_or_default();
    let keep = should_keep(pos, duration);
    if !keep && !entries.iter().any(|(_, p)| *p == key) {
        return;
    }
    update(&mut entries, &key, keep.then_some(pos));
    if let Some(dir) = store.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 先写临时文件再改名，写到一半退出也不会弄坏原文件
    let tmp = store.with_extension("tmp");
    if std::fs::write(&tmp, render(&entries)).is_ok() {
        let _ = std::fs::rename(&tmp, store);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        assert!(!should_keep(3.0, Some(100.0)));
        assert!(should_keep(30.0, Some(100.0)));
        assert!(!should_keep(95.0, Some(100.0)));
        assert!(should_keep(30.0, None));
    }

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("lumen-resume-{}", std::process::id()));
        let store = dir.join("positions.txt");
        let a = Path::new("/videos/a b.mp4");
        let b = Path::new("/videos/b.mov");
        assert_eq!(load_from(&store, a), None);
        save_to(&store, a, 42.5, Some(600.0));
        save_to(&store, b, 10.0, Some(600.0));
        assert_eq!(load_from(&store, a), Some(42.5));
        save_to(&store, a, 120.0, Some(600.0));
        assert_eq!(load_from(&store, a), Some(120.0));
        // 看完了：删除记录
        save_to(&store, a, 598.0, Some(600.0));
        assert_eq!(load_from(&store, a), None);
        assert_eq!(load_from(&store, b), Some(10.0));
        // 奇怪的路径不写
        save_to(&store, Path::new("/x\ty.mp4"), 50.0, None);
        assert_eq!(std::fs::read_to_string(&store).unwrap().lines().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cap() {
        let mut v = Vec::new();
        for i in 0..MAX + 10 {
            update(&mut v, &format!("/v/{i}.mp4"), Some(10.0));
        }
        assert_eq!(v.len(), MAX);
        assert_eq!(v[0].1, "/v/10.mp4");
    }
}
