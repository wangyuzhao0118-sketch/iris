//! 记住排序方式、显示的类型和两个侧栏的开关，下次打开还是一样。
//!
//! 存在 `~/Library/Application Support/Lumen/prefs.txt`，每行 `名字=值`。
use std::path::PathBuf;

use crate::library::{Show, SortKey};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Prefs {
    pub sort: SortKey,
    pub reverse: bool,
    pub show: Show,
    /// 看视频时左边的视频列表
    pub sidebar: bool,
    /// 网格左边的文件夹树
    pub tree: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sort: SortKey::Name, reverse: false, show: Show::All, sidebar: true, tree: true }
    }
}

fn file() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Application Support/Lumen/prefs.txt")
}

fn parse(text: &str) -> Prefs {
    let mut p = Prefs::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "sort" => p.sort = SortKey::from_id(v).unwrap_or(p.sort),
            "reverse" => p.reverse = v == "1",
            "show" => p.show = Show::from_id(v).unwrap_or(p.show),
            "sidebar" => p.sidebar = v != "0",
            "tree" => p.tree = v != "0",
            _ => {}
        }
    }
    p
}

fn render(p: &Prefs) -> String {
    format!("sort={}\nreverse={}\nshow={}\nsidebar={}\ntree={}\n", p.sort.id(), p.reverse as u8, p.show.id(), p.sidebar as u8, p.tree as u8)
}

pub fn load() -> Prefs {
    std::fs::read_to_string(file()).map(|t| parse(&t)).unwrap_or_default()
}

pub fn save(p: &Prefs) {
    let f = file();
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, render(p)).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let p = Prefs { sort: SortKey::Taken, reverse: true, show: Show::Videos, sidebar: false, tree: false };
        assert_eq!(parse(&render(&p)), p);
        assert_eq!(parse("sort=什么\nshow=images\n乱写"), Prefs { show: Show::Images, ..Prefs::default() });
        assert_eq!(parse(""), Prefs::default());
    }
}
