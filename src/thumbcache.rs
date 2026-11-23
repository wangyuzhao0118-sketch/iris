//! 磁盘缩略图缓存：`~/Library/Caches/Lumen/thumbs`。
//!
//! - 键由「路径 + 文件大小 + 修改时间 + 缩略图尺寸」算出，文件一改就自动失效。
//! - 每个文件：`LTH1` + 时长（f64，小端，NaN 表示没有）+ JPEG/PNG 数据。
//! - 按键的前两位分子目录，避免一个目录里几万个文件。
//! - 总量超过 `MAX_BYTES` 时，删掉最久没用的，降到 `TRIM_TO`。
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::RgbaImage;

use crate::imageio;

const MAGIC: &[u8; 4] = b"LTH1";
/// 编码方式或缩略图算法变了就加一，旧缓存自动作废
const VERSION: u32 = 1;
const MAX_BYTES: u64 = 512 * 1024 * 1024;
const TRIM_TO: u64 = 400 * 1024 * 1024;
/// 命中时如果这么久没更新过时间就更新一下，用来判断「最久没用」
const TOUCH_AFTER: Duration = Duration::from_secs(24 * 3600);

pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("LUMEN_CACHE_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Caches/Lumen/thumbs")
}

/// FNV-1a：结果固定，不随 Rust 版本变化
fn fnv1a(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.iter().chain(&[0xffu8]) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn key(path: &Path, size: u64, mtime: SystemTime, px: u32) -> String {
    let nanos = mtime.duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let h = fnv1a(&[
        path.as_os_str().as_encoded_bytes(),
        &size.to_le_bytes(),
        &nanos.to_le_bytes(),
        &px.to_le_bytes(),
        &VERSION.to_le_bytes(),
    ]);
    format!("{h:016x}")
}

fn file_for_in(root: &Path, path: &Path, px: u32) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    let k = key(path, meta.len(), meta.modified().ok()?, px);
    Some(root.join(&k[..2]).join(k))
}

/// 读缓存：返回 BGRA 像素和视频时长
pub fn load(path: &Path, px: u32) -> Option<(RgbaImage, Option<f64>)> {
    load_in(&dir(), path, px)
}

fn load_in(root: &Path, path: &Path, px: u32) -> Option<(RgbaImage, Option<f64>)> {
    let file = file_for_in(root, path, px)?;
    let bytes = std::fs::read(&file).ok()?;
    if bytes.len() < 12 || &bytes[..4] != MAGIC {
        return None;
    }
    let dur = f64::from_le_bytes(bytes[4..12].try_into().ok()?);
    let decoded = imageio::decode_data(&bytes[12..], px).ok()?;
    let img = decoded.frames.into_iter().next()?.into_buffer();
    // 记录最近使用时间（清理时先删最久没用的）
    if let Ok(meta) = std::fs::metadata(&file) {
        if meta.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e > TOUCH_AFTER) {
            if let Ok(f) = std::fs::File::options().write(true).open(&file) {
                let _ = f.set_modified(SystemTime::now());
            }
        }
    }
    Some((img, dur.is_finite().then_some(dur)))
}

/// 写缓存；失败就算了，下次重新解码
pub fn store(path: &Path, px: u32, img: &RgbaImage, dur: Option<f64>) {
    store_in(&dir(), path, px, img, dur);
}

fn store_in(root: &Path, path: &Path, px: u32, img: &RgbaImage, dur: Option<f64>) {
    let Some(file) = file_for_in(root, path, px) else { return };
    let Some(data) = imageio::encode(img) else { return };
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&dur.unwrap_or(f64::NAN).to_le_bytes());
    out.extend_from_slice(&data);
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // 先写临时文件再改名，并发写同一个文件也不会读到半截
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, &out).is_ok() && std::fs::rename(&tmp, &file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// 缓存超过上限时删掉最久没用的；返回（清理前总量，删掉的文件数）
pub fn trim() -> (u64, usize) {
    trim_in(&dir(), MAX_BYTES, TRIM_TO)
}

fn trim_in(root: &Path, max: u64, to: u64) -> (u64, usize) {
    let mut files = Vec::new();
    for sub in std::fs::read_dir(root).into_iter().flatten().flatten() {
        for f in std::fs::read_dir(sub.path()).into_iter().flatten().flatten() {
            if let Ok(m) = f.metadata() {
                files.push((m.modified().unwrap_or(UNIX_EPOCH), m.len(), f.path()));
            }
        }
    }
    let total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max {
        return (total, 0);
    }
    files.sort();
    let (mut left, mut removed) = (total, 0);
    for (_, len, p) in files {
        if left <= to {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            left -= len;
            removed += 1;
        }
    }
    (total, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lumen-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn keys_change_with_file() {
        let t = UNIX_EPOCH + Duration::from_secs(1000);
        let p = Path::new("/a/b.jpg");
        assert_eq!(key(p, 10, t, 384), key(p, 10, t, 384));
        assert_ne!(key(p, 10, t, 384), key(p, 11, t, 384));
        assert_ne!(key(p, 10, t, 384), key(p, 10, t + Duration::from_secs(1), 384));
        assert_ne!(key(p, 10, t, 384), key(p, 10, t, 256));
        assert_ne!(key(p, 10, t, 384), key(Path::new("/a/c.jpg"), 10, t, 384));
    }

    #[test]
    fn roundtrip() {
        let root = tmpdir("rt");
        let src = root.join("source.bin");
        std::fs::write(&src, b"pretend this is a video").unwrap();
        // 不透明（走 JPEG）和半透明（走 PNG）各一张
        let mut opaque = RgbaImage::new(40, 30);
        for (i, p) in opaque.pixels_mut().enumerate() {
            p.0 = [(i % 255) as u8, 80, 160, 255];
        }
        let mut alpha = RgbaImage::new(20, 20);
        for p in alpha.pixels_mut() {
            p.0 = [200, 100, 50, 128];
        }
        let cache = root.join("cache");
        assert!(load_in(&cache, &src, 384).is_none());
        store_in(&cache, &src, 384, &opaque, Some(12.5));
        let (img, dur) = load_in(&cache, &src, 384).unwrap();
        assert_eq!((img.width(), img.height(), dur), (40, 30, Some(12.5)));
        assert!(img.pixels().all(|p| p.0[3] == 255));
        store_in(&cache, &src, 256, &alpha, None);
        let (img, dur) = load_in(&cache, &src, 256).unwrap();
        assert_eq!(dur, None);
        let p = img.get_pixel(10, 10).0;
        assert!((p[3] as i32 - 128).abs() <= 1 && (p[0] as i32 - 200).abs() <= 3, "{p:?}");
        // 文件变了：缓存失效
        std::fs::write(&src, b"changed!").unwrap();
        assert!(load_in(&cache, &src, 384).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn trimming() {
        let root = tmpdir("trim");
        for i in 0..10u64 {
            let d = root.join(format!("{i:02}"));
            std::fs::create_dir_all(&d).unwrap();
            let f = d.join("x");
            std::fs::write(&f, vec![0u8; 100]).unwrap();
            let t = UNIX_EPOCH + Duration::from_secs(1_000_000 + i);
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(t).unwrap();
        }
        assert_eq!(trim_in(&root, 2000, 500), (1000, 0));
        assert_eq!(trim_in(&root, 900, 500), (1000, 5));
        // 留下的是最新的 5 个
        assert!(!root.join("00/x").exists() && root.join("09/x").exists() && root.join("05/x").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
