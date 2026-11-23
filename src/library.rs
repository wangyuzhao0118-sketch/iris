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
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    /// 名称（自然排序：img2 排在 img10 前面）
    Name,
    /// 修改时间，新的在前
    Modified,
    /// 大小，大的在前
    Size,
}

impl SortKey {
    pub const ALL: [SortKey; 3] = [SortKey::Name, SortKey::Modified, SortKey::Size];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "名称",
            SortKey::Modified => "修改时间",
            SortKey::Size => "大小",
        }
    }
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
        out.push(Entry { path: e.path(), name, kind, size: meta.len(), mtime: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH) });
    }
    Ok(out)
}

pub fn sort(entries: &mut [Entry], key: SortKey) {
    match key {
        SortKey::Name => entries.sort_by(|a, b| natural_cmp(&a.name, &b.name)),
        SortKey::Modified => entries.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| natural_cmp(&a.name, &b.name))),
        SortKey::Size => entries.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| natural_cmp(&a.name, &b.name))),
    }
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
        sort(&mut e, SortKey::Name);
        let names: Vec<_> = e.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["b9.png", "b10.png", "v.mp4"]);
        sort(&mut e, SortKey::Size);
        assert_eq!(e[0].name, "b9.png");
        let (d, f) = resolve(&dir.join("b9.png")).unwrap();
        assert_eq!(d, std::fs::canonicalize(&dir).unwrap());
        assert_eq!(f.unwrap().file_name().unwrap(), "b9.png");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
