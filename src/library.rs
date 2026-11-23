//! 媒体库：扫描一个文件夹里的图片和视频，并排序。
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Image,
    Video,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: Kind,
    pub size: u64,
    pub mtime: SystemTime,
    /// 文件创建时间（拿不到时等于修改时间）
    pub created: SystemTime,
    /// 拍摄时间（EXIF，本地时间换算成的秒数）；没读过或没有就是 None
    pub taken: Option<i64>,
}

impl Entry {
    /// 按拍摄时间排序用的时间（秒）：有 EXIF 就用它，否则取创建和修改时间里早的那个
    /// （拷贝过来的文件创建时间是拷贝那天，修改时间一般还是原来的）
    pub fn shot_secs(&self) -> i64 {
        self.taken.unwrap_or_else(|| secs(self.created.min(self.mtime)))
    }
}

fn secs(t: SystemTime) -> i64 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    /// 名称（自然排序：img2 排在 img10 前面）
    Name,
    /// 拍摄时间，新的在前
    Taken,
    /// 修改时间，新的在前
    Modified,
    /// 大小，大的在前
    Size,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Taken, SortKey::Modified, SortKey::Size];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "名称",
            SortKey::Taken => "拍摄时间",
            SortKey::Modified => "修改时间",
            SortKey::Size => "大小",
        }
    }

    /// 存到设置文件里的名字
    pub fn id(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Taken => "taken",
            SortKey::Modified => "modified",
            SortKey::Size => "size",
        }
    }

    pub fn from_id(s: &str) -> Option<SortKey> {
        SortKey::ALL.into_iter().find(|k| k.id() == s)
    }
}

/// 网格里显示哪些文件
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    All,
    Images,
    Videos,
}

impl Show {
    pub const ALL: [Show; 3] = [Show::All, Show::Images, Show::Videos];

    pub fn label(self) -> &'static str {
        match self {
            Show::All => "全部",
            Show::Images => "图片",
            Show::Videos => "视频",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Show::All => "all",
            Show::Images => "images",
            Show::Videos => "videos",
        }
    }

    pub fn from_id(s: &str) -> Option<Show> {
        Show::ALL.into_iter().find(|k| k.id() == s)
    }
}

/// 是否显示这个文件：类型符合，并且文件名包含搜索词里的每一个词（不分大小写）
pub fn matches(e: &Entry, show: Show, query: &str) -> bool {
    let kind_ok = match show {
        Show::All => true,
        Show::Images => e.kind == Kind::Image,
        Show::Videos => e.kind == Kind::Video,
    };
    if !kind_ok {
        return false;
    }
    let name = e.name.to_lowercase();
    query.split_whitespace().all(|w| name.contains(&w.to_lowercase()))
}

const IMAGE_EXTS: &[&str] = &[
    "jpg", "jpeg", "jpe", "png", "gif", "webp", "heic", "heif", "avif", "tif", "tiff", "bmp", "ico", "icns", "jp2", "psd",
    // 相机原片
    "dng", "cr2", "cr3", "nef", "nrw", "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "srw", "x3f",
];
const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "mov", "qt", "3gp", "mkv", "webm", "avi", "wmv", "flv", "ts", "mts", "m2ts"];

pub fn kind_of(name: &str) -> Option<Kind> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if IMAGE_EXTS.contains(&ext.as_str()) {
        Some(Kind::Image)
    } else if VIDEO_EXTS.contains(&ext.as_str()) {
        Some(Kind::Video)
    } else {
        None
    }
}

/// 列出文件夹里的图片和视频（不进子文件夹，跳过隐藏文件）
pub fn scan(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Some(kind) = kind_of(&name) else { continue };
        // 跟随符号链接取真实文件的信息
        let Ok(meta) = std::fs::metadata(e.path()) else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let created = meta.created().unwrap_or(mtime);
        out.push(Entry { path: e.path(), name, kind, size: meta.len(), mtime, created, taken: None });
    }
    Ok(out)
}

/// 排序；`reverse` 把默认方向反过来（名称默认从 A 到 Z，其余默认新的、大的在前）
/// 文件夹树里不显示的「文件夹」：其实是软件包（照片图库、App 等），点进去也没意义
const PACKAGE_EXTS: &[&str] = &["app", "photoslibrary", "photolibrary", "aplibrary", "migratedphotolibrary", "bundle", "framework", "xcassets", "fcpbundle", "imovielibrary", "tvlibrary", "musiclibrary", "lrdata", "lrlibrary"];

fn is_tree_dir(e: &std::fs::DirEntry) -> bool {
    let name = e.file_name();
    let name = name.to_string_lossy();
    if name.starts_with('.') {
        return false;
    }
    // 不跟随符号链接，免得绕圈
    if !e.file_type().is_ok_and(|t| t.is_dir()) {
        return false;
    }
    match name.rsplit_once('.') {
        Some((_, ext)) => !PACKAGE_EXTS.contains(&ext.to_ascii_lowercase().as_str()),
        None => true,
    }
}

/// 文件夹树的一个子文件夹：路径、名字、里面还有没有子文件夹（决定显示不显示展开箭头）
#[derive(Clone, Debug, PartialEq)]
pub struct SubDir {
    pub path: PathBuf,
    pub name: String,
    pub has_sub: bool,
}

/// 列出子文件夹（按名称自然排序），顺便看看每个里面还有没有子文件夹
pub fn subdirs(dir: &Path) -> std::io::Result<Vec<SubDir>> {
    let mut out: Vec<SubDir> = std::fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(is_tree_dir)
        .map(|e| {
            let path = e.path();
            let has_sub = std::fs::read_dir(&path).is_ok_and(|mut it| it.any(|c| c.is_ok_and(|c| is_tree_dir(&c))));
            SubDir { name: e.file_name().to_string_lossy().into_owned(), path, has_sub }
        })
        .collect();
    out.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    Ok(out)
}

pub fn sort(entries: &mut [Entry], key: SortKey, reverse: bool) {
    let by_name = |a: &Entry, b: &Entry| natural_cmp(&a.name, &b.name);
    entries.sort_by(|a, b| {
        let o = match key {
            SortKey::Name => by_name(a, b),
            SortKey::Taken => b.shot_secs().cmp(&a.shot_secs()).then_with(|| by_name(a, b)),
            SortKey::Modified => b.mtime.cmp(&a.mtime).then_with(|| by_name(a, b)),
            SortKey::Size => b.size.cmp(&a.size).then_with(|| by_name(a, b)),
        };
        if reverse { o.reverse() } else { o }
    });
}

/// 自然排序：数字按数值比较，字母不分大小写
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(&c) = it.peek().filter(|c| c.is_ascii_digit()) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (mt, nt) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let o = mt.len().cmp(&nt.len()).then_with(|| mt.cmp(nt)).then_with(|| m.len().cmp(&n.len()));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Finder「打开方式」/ 拖到 Dock 图标时系统给的是 `file:///…` 地址，转回本地路径
pub fn path_from_url(url: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let raw = rest.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(b) = hex {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    if out.first() != Some(&b'/') {
        return None;
    }
    // 文件夹地址末尾带 /
    if out.len() > 1 && out.last() == Some(&b'/') {
        out.pop();
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// 根据打开的路径决定文件夹和初始选中的文件
pub fn resolve(path: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let path = std::fs::canonicalize(path).ok()?;
    if path.is_dir() {
        Some((path, None))
    } else {
        let dir = path.parent()?.to_path_buf();
        Some((dir, Some(path)))
    }
}

pub fn fmt_bytes(n: u64) -> String {
    let n = n as f64;
    if n < 1024.0 {
        format!("{n:.0} B")
    } else if n < 1024.0 * 1024.0 {
        format!("{:.1} KB", n / 1024.0)
    } else if n < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", n / 1024.0 / 1024.0)
    } else {
        format!("{:.2} GB", n / 1024.0 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(path_from_url("file:///Users/a/Pictures/"), Some(PathBuf::from("/Users/a/Pictures")));
        assert_eq!(path_from_url("file:///tmp/%E7%85%A7%E7%89%87%20a.jpg"), Some(PathBuf::from("/tmp/照片 a.jpg")));
        assert_eq!(path_from_url("file://localhost/tmp/x%2"), Some(PathBuf::from("/tmp/x%2")));
        assert_eq!(path_from_url("file:///"), Some(PathBuf::from("/")));
        assert_eq!(path_from_url("https://example.com/a.jpg"), None);
    }

    #[test]
    fn natural() {
        let mut v = vec!["img10.jpg", "IMG2.jpg", "img1.jpg", "a.png", "img02.jpg", "B.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["a.png", "B.png", "img1.jpg", "IMG2.jpg", "img02.jpg", "img10.jpg"]);
        assert_eq!(natural_cmp("x", "x"), Ordering::Equal);
        assert_eq!(natural_cmp("照片9", "照片10"), Ordering::Less);
    }

    #[test]
    fn subfolders() {
        let dir = std::env::temp_dir().join(format!("lumen-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["b10", "b9/深一层", "a", ".hidden", "Photos Library.photoslibrary/x"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("a/x.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink(dir.join("a"), dir.join("link")).unwrap();
        let s = subdirs(&dir).unwrap();
        let names: Vec<_> = s.iter().map(|d| (d.name.as_str(), d.has_sub)).collect();
        assert_eq!(names, [("a", false), ("b9", true), ("b10", false)]);
        assert!(subdirs(&dir.join("没有")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn filter() {
        let t = SystemTime::UNIX_EPOCH;
        let mk = |name: &str, kind| Entry { path: PathBuf::from(name), name: name.into(), kind, size: 0, mtime: t, created: t, taken: None };
        let a = mk("IMG_2024 海边.JPG", Kind::Image);
        let v = mk("clip 海边.mov", Kind::Video);
        assert!(matches(&a, Show::All, ""));
        assert!(matches(&a, Show::Images, "img"));
        assert!(!matches(&v, Show::Images, ""));
        assert!(matches(&v, Show::Videos, "海边"));
        assert!(matches(&a, Show::All, "  海边  2024 "));
        assert!(!matches(&a, Show::All, "海边 2025"));
        assert_eq!(SortKey::from_id("taken"), Some(SortKey::Taken));
        assert_eq!(Show::from_id("videos"), Some(Show::Videos));
    }

    #[test]
    fn kinds() {
        assert_eq!(kind_of("a.JPG"), Some(Kind::Image));
        assert_eq!(kind_of("a.HEIC"), Some(Kind::Image));
        assert_eq!(kind_of("b.mkv"), Some(Kind::Video));
        assert_eq!(kind_of("c.txt"), None);
        assert_eq!(kind_of("jpg"), None);
    }

    #[test]
    fn scan_and_sort() {
        let dir = std::env::temp_dir().join(format!("lumen-lib-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub.jpg")).unwrap();
        std::fs::write(dir.join("b10.png"), b"xx").unwrap();
        std::fs::write(dir.join("b9.png"), b"xxx").unwrap();
        std::fs::write(dir.join(".hidden.png"), b"x").unwrap();
        std::fs::write(dir.join("v.mp4"), b"x").unwrap();
        std::fs::write(dir.join("note.txt"), b"x").unwrap();
        let mut e = scan(&dir).unwrap();
        sort(&mut e, SortKey::Name, false);
        let names: Vec<_> = e.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["b9.png", "b10.png", "v.mp4"]);
        sort(&mut e, SortKey::Name, true);
        assert_eq!(e[0].name, "v.mp4");
        sort(&mut e, SortKey::Size, false);
        assert_eq!(e[0].name, "b9.png");
        // 拍摄时间：有 EXIF 的按 EXIF，没有的按文件时间
        e[0].taken = Some(0);
        sort(&mut e, SortKey::Taken, false);
        assert_eq!(e[2].name, "b9.png");
        sort(&mut e, SortKey::Taken, true);
        assert_eq!(e[0].name, "b9.png");
        let (d, f) = resolve(&dir.join("b9.png")).unwrap();
        assert_eq!(d, std::fs::canonicalize(&dir).unwrap());
        assert_eq!(f.unwrap().file_name().unwrap(), "b9.png");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
