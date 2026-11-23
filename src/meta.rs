//! 信息面板（按 I 打开）的内容：文件、图像 / 视频参数、拍摄参数、位置。
//! 读取在后台线程做；这里负责把原始数据整理成「分组 → 名称：值」。
use std::path::Path;
use std::time::SystemTime;

use crate::imageio::{self, Prop};
use crate::library::{Entry, Kind, fmt_bytes};
use crate::player::{self, fmt_time};

/// 一组信息：标题和若干行（名称，值）
pub type Group = (&'static str, Vec<(&'static str, String)>);

pub fn read(e: &Entry) -> Vec<Group> {
    let mut groups = vec![file_group(e)];
    match e.kind {
        Kind::Image => match imageio::properties(&e.path) {
            Ok((uti, props, frames)) => {
                groups[0].1.insert(1, ("格式", image_format(&uti)));
                groups.extend(image_groups(&props, frames));
            }
            Err(err) => groups.push(("图像", vec![("错误", err)])),
        },
        Kind::Video => match player::video_meta(&e.path) {
            Ok(m) => groups.extend(video_groups(&m)),
            Err(err) => groups.push(("视频", vec![("错误", err)])),
        },
    }
    groups.retain(|g| !g.1.is_empty());
    groups
}

fn file_group(e: &Entry) -> Group {
    let ext = e.path.extension().map(|x| x.to_string_lossy().to_uppercase()).unwrap_or_default();
    let mut rows = vec![("名称", e.name.clone())];
    if e.kind == Kind::Video {
        rows.push(("格式", ext));
    }
    rows.push(("大小", format!("{}（{} 字节）", fmt_bytes(e.size), group_digits(e.size))));
    rows.push(("修改时间", fmt_local(e.mtime)));
    if let Some(dir) = e.path.parent() {
        rows.push(("位置", tilde(dir)));
    }
    ("文件", rows)
}

fn image_groups(p: &Prop, frames: usize) -> Vec<Group> {
    let get = |path: &[&str]| path.iter().try_fold(p, |cur, k| cur.get(k));
    let num = |path: &[&str]| get(path).and_then(Prop::num);
    let text = |path: &[&str]| get(path).and_then(Prop::text);

    let mut image = Vec::new();
    if let (Some(w), Some(h)) = (num(&["PixelWidth"]), num(&["PixelHeight"])) {
        let orient = num(&["Orientation"]).unwrap_or(1.0) as u32;
        let (w, h) = if (5..=8).contains(&orient) { (h, w) } else { (w, h) };
        image.push(("尺寸", format!("{} × {}（{:.1} MP）", w as u64, h as u64, w * h / 1e6)));
    }
    if frames > 1 {
        image.push(("帧数", frames.to_string()));
    }
    let color = [text(&["ColorModel"]), num(&["Depth"]).map(|d| format!("{} 位", d as u32)), text(&["ProfileName"])]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    if !color.is_empty() {
        image.push(("颜色", color));
    }
    if num(&["HasAlpha"]) == Some(1.0) {
        image.push(("透明", "有".into()));
    }

    let mut shot = Vec::new();
    let make = text(&["{TIFF}", "Make"]).unwrap_or_default();
    let model = text(&["{TIFF}", "Model"]).unwrap_or_default();
    // 很多相机的型号里已经带了品牌名
    let camera = if model.to_lowercase().starts_with(&make.to_lowercase()) { model } else { format!("{make} {model}") };
    if !camera.trim().is_empty() {
        shot.push(("相机", camera.trim().to_string()));
    }
    if let Some(l) = text(&["{Exif}", "LensModel"]).or_else(|| text(&["{ExifAux}", "LensModel"])) {
        shot.push(("镜头", l));
    }
    if let Some(f) = num(&["{Exif}", "FocalLength"]) {
        let eq = num(&["{Exif}", "FocalLenIn35mmFilm"]).filter(|&e| e > 0.0 && (e - f).abs() > 0.5);
        shot.push(("焦距", match eq {
            Some(e) => format!("{} mm（等效 {} mm）", trim_num(f, 1), e as u32),
            None => format!("{} mm", trim_num(f, 1)),
        }));
    }
    if let Some(a) = num(&["{Exif}", "FNumber"]) {
        shot.push(("光圈", format!("f/{}", trim_num(a, 1))));
    }
    if let Some(t) = num(&["{Exif}", "ExposureTime"]) {
        shot.push(("快门", fmt_shutter(t)));
    }
    if let Some(iso) = num(&["{Exif}", "ISOSpeedRatings"]) {
        shot.push(("ISO", (iso as u32).to_string()));
    }
    if let Some(ev) = num(&["{Exif}", "ExposureBiasValue"]).filter(|ev| ev.abs() > 0.01) {
        shot.push(("曝光补偿", format!("{ev:+.1} EV")));
    }
    if let Some(d) = text(&["{Exif}", "DateTimeOriginal"]).or_else(|| text(&["{TIFF}", "DateTime"])) {
        shot.push(("拍摄时间", fmt_exif_date(&d)));
    }
    if let Some(sw) = text(&["{TIFF}", "Software"]) {
        shot.push(("软件", sw));
    }

    let mut place = Vec::new();
    if let (Some(lat), Some(lon)) = (num(&["{GPS}", "Latitude"]), num(&["{GPS}", "Longitude"])) {
        let lat = if text(&["{GPS}", "LatitudeRef"]).as_deref() == Some("S") { -lat } else { lat };
        let lon = if text(&["{GPS}", "LongitudeRef"]).as_deref() == Some("W") { -lon } else { lon };
        place.push(("坐标", fmt_coord(lat, lon)));
        if let Some(alt) = num(&["{GPS}", "Altitude"]) {
            let below = num(&["{GPS}", "AltitudeRef"]) == Some(1.0);
            place.push(("海拔", format!("{} m", trim_num(if below { -alt } else { alt }, 0))));
        }
    }
    vec![("图像", image), ("拍摄", shot), ("位置", place)]
}

fn video_groups(m: &player::VideoMeta) -> Vec<Group> {
    let mut video = Vec::new();
    if let Some(d) = m.duration {
        video.push(("时长", fmt_time(d)));
    }
    if let Some((codec, w, h, fps, rate)) = m.video {
        video.push(("编码", video_codec(codec)));
        video.push(("尺寸", format!("{w} × {h}")));
        if fps > 0.0 {
            video.push(("帧率", format!("{} fps", trim_num(fps as f64, 2))));
        }
        if rate > 0.0 {
            video.push(("码率", fmt_bitrate(rate as f64)));
        }
    }
    let mut audio = Vec::new();
    if let Some((codec, sample_rate, channels, rate)) = m.audio {
        audio.push(("编码", audio_codec(codec)));
        if sample_rate > 0.0 {
            audio.push(("采样率", format!("{} kHz", trim_num(sample_rate / 1000.0, 1))));
        }
        if channels > 0 {
            audio.push(("声道", match channels {
                1 => "单声道".to_string(),
                2 => "立体声".to_string(),
                n => format!("{n} 声道"),
            }));
        }
        if rate > 0.0 {
            audio.push(("码率", fmt_bitrate(rate as f64)));
        }
    }
    let mut info = Vec::new();
    let tag = |k: &str| m.tags.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    let camera = [tag("make"), tag("model")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    if !camera.is_empty() {
        info.push(("设备", camera));
    }
    if let Some(d) = tag("creationDate") {
        info.push(("拍摄时间", fmt_iso_date(&d)));
    }
    if let Some(sw) = tag("software") {
        info.push(("软件", sw));
    }
    if let Some((lat, lon)) = tag("location").as_deref().and_then(parse_iso6709) {
        info.push(("坐标", fmt_coord(lat, lon)));
    }
    vec![("视频", video), ("音频", audio), ("拍摄", info)]
}

// ------------------------------------------------------------------ 格式化

fn image_format(uti: &str) -> String {
    let known = [
        ("public.jpeg", "JPEG"),
        ("public.png", "PNG"),
        ("public.heic", "HEIC"),
        ("public.heif", "HEIF"),
        ("public.avif", "AVIF"),
        ("com.compuserve.gif", "GIF"),
        ("org.webmproject.webp", "WebP"),
        ("public.tiff", "TIFF"),
        ("com.microsoft.bmp", "BMP"),
        ("public.jpeg-2000", "JPEG 2000"),
        ("com.adobe.photoshop-image", "PSD"),
        ("com.adobe.raw-image", "DNG（RAW）"),
    ];
    if let Some((_, name)) = known.iter().find(|(u, _)| *u == uti) {
        return name.to_string();
    }
    if uti.contains("raw-image") {
        return format!("RAW（{}）", uti.split('.').nth(1).unwrap_or("相机").to_uppercase());
    }
    uti.rsplit('.').next().unwrap_or(uti).to_uppercase()
}

fn fourcc(c: u32) -> String {
    let b = c.to_be_bytes();
    if b.iter().all(|x| x.is_ascii_graphic() || *x == b' ') { String::from_utf8_lossy(&b).trim().to_string() } else { format!("0x{c:08x}") }
}

fn video_codec(c: u32) -> String {
    let f = fourcc(c);
    let name = match f.as_str() {
        "avc1" | "avc3" => "H.264",
        "hvc1" | "hev1" => "HEVC（H.265）",
        "dvh1" | "dvhe" => "HEVC（杜比视界）",
        "av01" => "AV1",
        "vp09" => "VP9",
        "ap4h" | "ap4x" => "ProRes 4444",
        "apch" => "ProRes 422 HQ",
        "apcn" => "ProRes 422",
        "apcs" => "ProRes 422 LT",
        "apco" => "ProRes 422 Proxy",
        "aprn" | "aprh" => "ProRes RAW",
        "mp4v" => "MPEG-4",
        "jpeg" => "Motion JPEG",
        "" => return "未知".into(),
        _ => return f,
    };
    format!("{name}（{f}）")
}

fn audio_codec(c: u32) -> String {
    let f = fourcc(c);
    match f.as_str() {
        "aac" => "AAC".into(),
        "lpcm" => "PCM".into(),
        "alac" => "Apple Lossless".into(),
        "ac-3" => "AC-3".into(),
        "ec-3" => "E-AC-3".into(),
        "opus" => "Opus".into(),
        "flac" => "FLAC".into(),
        ".mp3" => "MP3".into(),
        "" => "未知".into(),
        _ => f,
    }
}

/// 快门：1 秒以下写成 1/x
fn fmt_shutter(t: f64) -> String {
    if t <= 0.0 {
        return "-".into();
    }
    if t >= 0.3 { format!("{} s", trim_num(t, 1)) } else { format!("1/{} s", (1.0 / t).round() as u64) }
}

fn fmt_bitrate(bps: f64) -> String {
    if bps >= 1e6 { format!("{:.1} Mbps", bps / 1e6) } else { format!("{:.0} kbps", bps / 1e3) }
}

fn fmt_coord(lat: f64, lon: f64) -> String {
    format!(
        "{:.5}° {}，{:.5}° {}",
        lat.abs(),
        if lat >= 0.0 { "N" } else { "S" },
        lon.abs(),
        if lon >= 0.0 { "E" } else { "W" }
    )
}

/// ISO 6709 坐标（视频元数据里的位置），例如 `+31.2304+121.4737+012.000/`
fn parse_iso6709(s: &str) -> Option<(f64, f64)> {
    let s = s.trim().trim_end_matches('/');
    let starts: Vec<usize> = s.char_indices().filter(|(_, c)| *c == '+' || *c == '-').map(|(i, _)| i).collect();
    if starts.len() < 2 || starts[0] != 0 {
        return None;
    }
    let end = starts.get(2).copied().unwrap_or(s.len());
    Some((s[starts[0]..starts[1]].parse().ok()?, s[starts[1]..end].parse().ok()?))
}

/// 图片的拍摄时间（EXIF 原始时间，按本机时区换成秒数），排序用；只读文件头，很快
pub fn shot_time(path: &Path) -> Option<i64> {
    let (_, p, _) = imageio::properties(path).ok()?;
    let get = |a: &str, b: &str| p.get(a).and_then(|m| m.get(b)).and_then(Prop::text);
    let s = get("{Exif}", "DateTimeOriginal").or_else(|| get("{Exif}", "DateTimeDigitized")).or_else(|| get("{TIFF}", "DateTime"))?;
    parse_exif_date(&s)
}

/// `2024:05:01 10:20:30` → 本地时间的秒数
fn parse_exif_date(s: &str) -> Option<i64> {
    let n: Vec<i32> = s.trim().split([':', ' ', '-', 'T']).filter(|x| !x.is_empty()).take(6).map(|x| x.parse().ok()).collect::<Option<_>>()?;
    if n.len() < 6 || n[0] < 1900 || !(1..=12).contains(&n[1]) || !(1..=31).contains(&n[2]) {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = n[0] - 1900;
    tm.tm_mon = n[1] - 1;
    tm.tm_mday = n[2];
    tm.tm_hour = n[3];
    tm.tm_min = n[4];
    tm.tm_sec = n[5];
    tm.tm_isdst = -1;
    let t = unsafe { libc::mktime(&mut tm) };
    (t != -1).then_some(t as i64)
}

/// EXIF 时间 `2024:05:01 10:20:30` → `2024-05-01 10:20:30`
fn fmt_exif_date(s: &str) -> String {
    match s.split_once(' ') {
        Some((d, t)) => format!("{} {t}", d.replace(':', "-")),
        None => s.to_string(),
    }
}

/// ISO 8601 时间 `2024-05-01T10:20:30+0800` → `2024-05-01 10:20:30`
fn fmt_iso_date(s: &str) -> String {
    let s = s.replace('T', " ");
    s.get(..19).map(str::to_string).unwrap_or(s)
}

/// 按本地时区显示时间
fn fmt_local(t: SystemTime) -> String {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as libc::time_t).unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return "-".into();
    }
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn tilde(p: &Path) -> String {
    let s = p.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && s.starts_with(&home) => format!("~{}", &s[home.len()..]),
        _ => s,
    }
}

/// 最多保留 `digits` 位小数，去掉末尾的 0
fn trim_num(v: f64, digits: usize) -> String {
    let s = format!("{v:.digits$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

fn group_digits(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn exif_dates() {
        let a = parse_exif_date("2024:05:01 10:20:30").unwrap();
        let b = parse_exif_date("2024:05:01 10:20:31").unwrap();
        assert_eq!(b - a, 1);
        assert_eq!(parse_exif_date("2024:05:02 10:20:30").unwrap() - a, 86400);
        assert!(fmt_local(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(a as u64)).starts_with("2024-05-01 10:20:30"));
        assert_eq!(parse_exif_date("0000:00:00 00:00:00"), None);
        assert_eq!(parse_exif_date("    :  :     :  :  "), None);
        assert_eq!(parse_exif_date("垃圾"), None);
    }

    fn map(pairs: Vec<(&str, Prop)>) -> Prop {
        Prop::Map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<BTreeMap<_, _>>())
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_shutter(1.0 / 250.0), "1/250 s");
        assert_eq!(fmt_shutter(2.5), "2.5 s");
        assert_eq!(trim_num(1.80, 1), "1.8");
        assert_eq!(trim_num(29.97, 2), "29.97");
        assert_eq!(trim_num(30.0, 2), "30");
        assert_eq!(group_digits(1234567), "1,234,567");
        assert_eq!(fmt_exif_date("2024:05:01 10:20:30"), "2024-05-01 10:20:30");
        assert_eq!(fmt_iso_date("2024-05-01T10:20:30+0800"), "2024-05-01 10:20:30");
        assert_eq!(parse_iso6709("+31.2304+121.4737+012.000/"), Some((31.2304, 121.4737)));
        assert_eq!(parse_iso6709("-33.8688+151.2093/"), Some((-33.8688, 151.2093)));
        assert_eq!(parse_iso6709("garbage"), None);
        assert_eq!(fmt_coord(-33.8688, 151.2093), "33.86880° S，151.20930° E");
        assert_eq!(video_codec(u32::from_be_bytes(*b"hvc1")), "HEVC（H.265）（hvc1）");
        assert_eq!(audio_codec(u32::from_be_bytes(*b"aac ")), "AAC");
        assert_eq!(image_format("public.heic"), "HEIC");
        assert_eq!(image_format("com.sony.arw-raw-image"), "RAW（SONY）");
        assert_eq!(fmt_bitrate(8_200_000.0), "8.2 Mbps");
    }

    #[test]
    fn exif_groups() {
        let p = map(vec![
            ("PixelWidth", Prop::Num(4032.0)),
            ("PixelHeight", Prop::Num(3024.0)),
            ("Orientation", Prop::Num(6.0)),
            ("ColorModel", Prop::Str("RGB".into())),
            ("Depth", Prop::Num(8.0)),
            ("ProfileName", Prop::Str("Display P3".into())),
            ("{TIFF}", map(vec![("Make", Prop::Str("Apple".into())), ("Model", Prop::Str("iPhone 17 Pro".into()))])),
            (
                "{Exif}",
                map(vec![
                    ("FNumber", Prop::Num(1.78)),
                    ("ExposureTime", Prop::Num(1.0 / 120.0)),
                    ("ISOSpeedRatings", Prop::List(vec![Prop::Num(64.0)])),
                    ("FocalLength", Prop::Num(6.86)),
                    ("FocalLenIn35mmFilm", Prop::Num(24.0)),
                    ("DateTimeOriginal", Prop::Str("2026:10:01 08:30:00".into())),
                ]),
            ),
            (
                "{GPS}",
                map(vec![
                    ("Latitude", Prop::Num(31.2304)),
                    ("LatitudeRef", Prop::Str("N".into())),
                    ("Longitude", Prop::Num(121.4737)),
                    ("LongitudeRef", Prop::Str("E".into())),
                ]),
            ),
        ]);
        let g = image_groups(&p, 1);
        let find = |k: &str| g.iter().flat_map(|(_, rows)| rows).find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(find("尺寸"), Some("3024 × 4032（12.2 MP）"));
        assert_eq!(find("颜色"), Some("RGB · 8 位 · Display P3"));
        assert_eq!(find("相机"), Some("Apple iPhone 17 Pro"));
        assert_eq!(find("焦距"), Some("6.9 mm（等效 24 mm）"));
        assert_eq!(find("光圈"), Some("f/1.8"));
        assert_eq!(find("快门"), Some("1/120 s"));
        assert_eq!(find("ISO"), Some("64"));
        assert_eq!(find("拍摄时间"), Some("2026-10-01 08:30:00"));
        assert_eq!(find("坐标"), Some("31.23040° N，121.47370° E"));
    }
}
