//! 记住排序方式、显示的类型、两个侧栏的开关和外观设置，下次打开还是一样。
//!
//! 存在 `~/Library/Application Support/Iris/prefs.txt`，每行 `名字=值`。
use std::path::PathBuf;

use crate::library::{Show, SortKey};
use crate::theme::{self, Look};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Prefs {
    pub sort: SortKey,
    pub reverse: bool,
    pub show: Show,
    /// 看视频时左边的视频列表
    pub sidebar: bool,
    /// 网格左边的文件夹树
    pub tree: bool,
    /// 主题、看图背景、字体、字号
    pub look: Look,
    /// 视频插帧（流畅模式）
    pub interp: bool,
    /// 网格格子的最小边长（⌘= / ⌘- 调）
    pub cell: u32,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { sort: SortKey::Name, reverse: false, show: Show::All, sidebar: true, tree: true, look: Look::default(), interp: true, cell: crate::viewer::DEFAULT_CELL }
    }
}

fn file() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Application Support/Iris/prefs.txt")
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
            "interp" => p.interp = v != "0",
            "cell" => p.cell = v.parse().ok().filter(|c| crate::viewer::CELL_SIZES.contains(c)).unwrap_or(p.cell),
            "theme" => p.look.mode = theme::Mode::from_id(v).unwrap_or(p.look.mode),
            "stage" => p.look.stage = theme::Stage::from_id(v).unwrap_or(p.look.stage),
            "font" if !v.is_empty() => p.look.font = v.to_string(),
            "size" => p.look.size = theme::Size::from_id(v).unwrap_or(p.look.size),
            _ => {}
        }
    }
    p
}

fn render(p: &Prefs) -> String {
    let l = &p.look;
    format!(
        "sort={}\nreverse={}\nshow={}\nsidebar={}\ntree={}\ninterp={}\ncell={}\ntheme={}\nstage={}\nfont={}\nsize={}\n",
        p.sort.id(),
        p.reverse as u8,
        p.show.id(),
        p.sidebar as u8,
        p.tree as u8,
        p.interp as u8,
        p.cell,
        l.mode.id(),
        l.stage.id(),
        l.font,
        l.size.id()
    )
}

/// 改名前叫 Lumen：把旧目录（缩略图缓存、播放位置、设置）搬到 Iris 下；新目录已经有了就不动
pub fn migrate_from_lumen() {
    if let Some(home) = std::env::var_os("HOME") {
        migrate_in(std::path::Path::new(&home));
    }
}

fn migrate_in(home: &std::path::Path) {
    for base in ["Library/Caches", "Library/Application Support"] {
        let (old, new) = (home.join(base).join("Lumen"), home.join(base).join("Iris"));
        if old.is_dir() && !new.exists() {
            match std::fs::rename(&old, &new) {
                Ok(()) => eprintln!("已把 {} 搬到 {}", old.display(), new.display()),
                Err(e) => eprintln!("搬 {} 失败：{e}", old.display()),
            }
        }
    }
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
    fn migrate() {
        let home = std::env::temp_dir().join(format!("iris-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let old = home.join("Library/Caches/Lumen/thumbs");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("a"), b"1").unwrap();
        // 新目录已经有了：不覆盖
        std::fs::create_dir_all(home.join("Library/Application Support/Lumen")).unwrap();
        std::fs::create_dir_all(home.join("Library/Application Support/Iris")).unwrap();
        std::fs::write(home.join("Library/Application Support/Iris/prefs.txt"), b"new").unwrap();
        migrate_in(&home);
        assert_eq!(std::fs::read(home.join("Library/Caches/Iris/thumbs/a")).unwrap(), b"1");
        assert!(!home.join("Library/Caches/Lumen").exists());
        assert!(home.join("Library/Application Support/Lumen").exists());
        assert_eq!(std::fs::read(home.join("Library/Application Support/Iris/prefs.txt")).unwrap(), b"new");
        // 再跑一次什么也不做
        migrate_in(&home);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn round_trip() {
        let look = Look { mode: theme::Mode::System, stage: theme::Stage::Gray, font: "PingFang SC".into(), size: theme::Size::Large };
        let p = Prefs { sort: SortKey::Taken, reverse: true, show: Show::Videos, sidebar: false, tree: false, look, interp: false, cell: 256 };
        assert_eq!(parse(&render(&p)), p);
        assert_eq!(parse("sort=什么\nshow=images\n乱写"), Prefs { show: Show::Images, ..Prefs::default() });
        assert_eq!(parse(""), Prefs::default());
    }
}
