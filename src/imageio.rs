//! 用 macOS 自带的 ImageIO 解码图片。
//!
//! - 格式由系统负责：JPEG、PNG、HEIC、AVIF、WebP、TIFF、RAW（相机原片）……
//! - 统一走 `CGImageSourceCreateThumbnailAtIndex`：自动按 EXIF 方向旋转，
//!   需要的尺寸比原图小时用降采样解码，比完整解码再缩小快得多。
//! - 输出 gpui 需要的 BGRA（非预乘 alpha）像素。
use std::ffi::c_void;
use std::path::Path;

use core_foundation::base::{CFRelease, CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::{CFURL, CFURLRef};
use image::{Delay, Frame, RgbaImage};

type CGImageSourceRef = *const c_void;
type CGImageRef = *const c_void;
type CGContextRef = *mut c_void;
type CGColorSpaceRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithURL(url: CFURLRef, options: CFDictionaryRef) -> CGImageSourceRef;
    fn CGImageSourceCreateWithData(data: CFDataRef, options: CFDictionaryRef) -> CGImageSourceRef;
    fn CGImageDestinationCreateWithData(data: *mut c_void, uti: CFStringRef, count: usize, options: CFDictionaryRef) -> *const c_void;
    fn CGImageDestinationAddImage(dest: *const c_void, img: CGImageRef, props: CFDictionaryRef);
    fn CGImageDestinationFinalize(dest: *const c_void) -> bool;
    static kCGImageDestinationLossyCompressionQuality: CFStringRef;
    fn CGImageSourceGetCount(src: CGImageSourceRef) -> usize;
    fn CGImageSourceGetType(src: CGImageSourceRef) -> CFStringRef;
    fn CGImageSourceCopyPropertiesAtIndex(src: CGImageSourceRef, index: usize, options: CFDictionaryRef) -> CFDictionaryRef;
    fn CGImageSourceCreateThumbnailAtIndex(src: CGImageSourceRef, index: usize, options: CFDictionaryRef) -> CGImageRef;
    static kCGImageSourceShouldCache: CFStringRef;
    static kCGImageSourceShouldCacheImmediately: CFStringRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
    static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
    static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
    static kCGImagePropertyPixelWidth: CFStringRef;
    static kCGImagePropertyPixelHeight: CFStringRef;
    static kCGImagePropertyOrientation: CFStringRef;
    static kCGImagePropertyGIFDictionary: CFStringRef;
    static kCGImagePropertyGIFDelayTime: CFStringRef;
    static kCGImagePropertyGIFUnclampedDelayTime: CFStringRef;
    static kCGImagePropertyPNGDictionary: CFStringRef;
    static kCGImagePropertyAPNGDelayTime: CFStringRef;
    static kCGImagePropertyAPNGUnclampedDelayTime: CFStringRef;
    static kCGImagePropertyWebPDictionary: CFStringRef;
    static kCGImagePropertyWebPDelayTime: CFStringRef;
    static kCGImagePropertyWebPUnclampedDelayTime: CFStringRef;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(img: CGImageRef) -> usize;
    fn CGImageGetHeight(img: CGImageRef) -> usize;
    fn CGImageRelease(img: CGImageRef);
    fn CGColorSpaceCreateWithName(name: CFStringRef) -> CGColorSpaceRef;
    fn CGColorSpaceRelease(cs: CGColorSpaceRef);
    fn CGBitmapContextCreate(data: *mut c_void, w: usize, h: usize, bpc: usize, bpr: usize, cs: CGColorSpaceRef, info: u32) -> CGContextRef;
    fn CGContextSetInterpolationQuality(ctx: CGContextRef, quality: i32);
    fn CGContextDrawImage(ctx: CGContextRef, rect: CGRect, img: CGImageRef);
    fn CGContextRelease(ctx: CGContextRef);
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const c_void,
        size: usize,
        release: Option<extern "C" fn(*mut c_void, *const c_void, usize)>,
    ) -> *const c_void;
    fn CGDataProviderRelease(provider: *const c_void);
    #[allow(clippy::too_many_arguments)]
    fn CGImageCreate(
        w: usize,
        h: usize,
        bpc: usize,
        bpp: usize,
        bpr: usize,
        cs: CGColorSpaceRef,
        info: u32,
        provider: *const c_void,
        decode: *const f64,
        interpolate: bool,
        intent: i32,
    ) -> CGImageRef;
    static kCGColorSpaceSRGB: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreateMutable(alloc: *const c_void, capacity: isize) -> *mut c_void;
}

/// 非预乘 alpha 在最前 + 32 位小端（B G R A），以及忽略 alpha 的版本
const BITMAP_BGRA_STRAIGHT: u32 = 4 | (2 << 12);
const BITMAP_BGRX: u32 = 6 | (2 << 12);
/// 预乘 alpha 放在最前 + 32 位小端：内存里的字节顺序就是 B G R A
const BITMAP_BGRA_PREMUL: u32 = 2 | (2 << 12);
const INTERPOLATION_HIGH: i32 = 3;
/// 动图最多解码的帧数，以及每帧的最大边长，避免几百帧的大 GIF 吃光内存
const MAX_ANIM_FRAMES: usize = 600;
const MAX_ANIM_PX: u32 = 2048;

/// 解码结果
pub struct Decoded {
    /// BGRA 帧；静态图只有一帧
    pub frames: Vec<Frame>,
    /// 原图尺寸（已按 EXIF 方向转正）
    pub orig_w: u32,
    pub orig_h: u32,
}

impl Decoded {
    pub fn width(&self) -> u32 {
        self.frames[0].buffer().width()
    }
    pub fn height(&self) -> u32 {
        self.frames[0].buffer().height()
    }
}

/// 原图信息（不解码像素，很快）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    pub frames: usize,
}

fn key(k: CFStringRef) -> CFString {
    unsafe { CFString::wrap_under_get_rule(k) }
}

/// 打开后自动释放的 CGImageSource
struct Source(CGImageSourceRef);

impl Drop for Source {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}

impl Source {
    fn open(path: &Path) -> Result<Source, String> {
        let url = CFURL::from_path(path, false).ok_or("路径无效")?;
        // 不让 ImageIO 自己缓存解码结果，缓存由我们管理
        let opts: CFDictionary<CFString, CFType> =
            CFDictionary::from_CFType_pairs(&[(key(unsafe { kCGImageSourceShouldCache }), CFBoolean::false_value().as_CFType())]);
        let src = unsafe { CGImageSourceCreateWithURL(url.as_concrete_TypeRef(), opts.as_concrete_TypeRef()) };
        if src.is_null() {
            return Err("无法读取文件".into());
        }
        Ok(Source(src))
    }

    /// 从内存里的图片数据打开（磁盘缩略图缓存用）
    fn from_data(bytes: &[u8]) -> Result<Source, String> {
        let data = CFData::from_buffer(bytes);
        let src = unsafe { CGImageSourceCreateWithData(data.as_concrete_TypeRef(), std::ptr::null()) };
        if src.is_null() {
            return Err("数据无效".into());
        }
        Ok(Source(src))
    }

    fn count(&self) -> usize {
        unsafe { CGImageSourceGetCount(self.0) }
    }

    fn props(&self, index: usize) -> Option<CFDictionary<CFString, CFType>> {
        let d = unsafe { CGImageSourceCopyPropertiesAtIndex(self.0, index, std::ptr::null()) };
        if d.is_null() { None } else { Some(unsafe { CFDictionary::wrap_under_create_rule(d) }) }
    }

    /// 按最长边不超过 `max_px` 解码第 `index` 帧，并按 EXIF 方向转正
    fn image(&self, index: usize, max_px: u32) -> Option<CGImageRef> {
        let yes = CFBoolean::true_value().as_CFType();
        let opts: CFDictionary<CFString, CFType> = CFDictionary::from_CFType_pairs(&[
            (key(unsafe { kCGImageSourceCreateThumbnailFromImageAlways }), yes.clone()),
            (key(unsafe { kCGImageSourceCreateThumbnailWithTransform }), yes.clone()),
            (key(unsafe { kCGImageSourceShouldCacheImmediately }), yes),
            (key(unsafe { kCGImageSourceThumbnailMaxPixelSize }), CFNumber::from(max_px.max(1) as i64).as_CFType()),
        ]);
        let img = unsafe { CGImageSourceCreateThumbnailAtIndex(self.0, index, opts.as_concrete_TypeRef()) };
        if img.is_null() { None } else { Some(img) }
    }
}

fn num(d: &CFDictionary<CFString, CFType>, k: CFStringRef) -> Option<f64> {
    d.find(key(k)).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_f64())
}

fn sub(d: &CFDictionary<CFString, CFType>, k: CFStringRef) -> Option<CFDictionary<CFString, CFType>> {
    d.find(key(k))
        .and_then(|v| v.downcast::<CFDictionary>())
        .map(|x| unsafe { CFDictionary::wrap_under_get_rule(x.as_concrete_TypeRef()) })
}

/// 动图某一帧的时长（秒）；不是动图返回 None
fn frame_delay(d: &CFDictionary<CFString, CFType>) -> Option<f64> {
    let pairs = unsafe {
        [
            (kCGImagePropertyGIFDictionary, kCGImagePropertyGIFUnclampedDelayTime, kCGImagePropertyGIFDelayTime),
            (kCGImagePropertyPNGDictionary, kCGImagePropertyAPNGUnclampedDelayTime, kCGImagePropertyAPNGDelayTime),
            (kCGImagePropertyWebPDictionary, kCGImagePropertyWebPUnclampedDelayTime, kCGImagePropertyWebPDelayTime),
        ]
    };
    for (dict, unclamped, clamped) in pairs {
        if let Some(s) = sub(d, dict) {
            let t = num(&s, unclamped).filter(|&t| t > 0.0).or_else(|| num(&s, clamped));
            if let Some(t) = t {
                return Some(t);
            }
        }
    }
    None
}

/// 和浏览器一致：太短（≤ 10ms）的帧按 100ms 播放
fn normalize_delay(secs: f64) -> u32 {
    if secs <= 0.011 { 100 } else { (secs * 1000.0).round() as u32 }
}

/// 图片属性（EXIF、TIFF、GPS 等），转成普通的 Rust 数据，方便格式化和测试
#[derive(Clone, Debug, PartialEq)]
pub enum Prop {
    Num(f64),
    Str(String),
    List(Vec<Prop>),
    Map(std::collections::BTreeMap<String, Prop>),
}

impl Prop {
    pub fn get(&self, k: &str) -> Option<&Prop> {
        match self {
            Prop::Map(m) => m.get(k),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Prop::Num(n) => Some(*n),
            Prop::Str(s) => s.trim().parse().ok(),
            Prop::List(l) => l.first()?.num(),
            Prop::Map(_) => None,
        }
    }
    pub fn text(&self) -> Option<String> {
        match self {
            Prop::Str(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
            Prop::Num(n) => Some(if n.fract() == 0.0 { format!("{}", *n as i64) } else { format!("{n}") }),
            Prop::List(l) => l.first()?.text(),
            Prop::Map(_) => None,
        }
    }
}

fn to_prop(v: &CFType) -> Option<Prop> {
    use core_foundation::array::CFArray;
    if let Some(n) = v.downcast::<CFNumber>() {
        return n.to_f64().map(Prop::Num);
    }
    if let Some(b) = v.downcast::<CFBoolean>() {
        return Some(Prop::Num(if bool::from(b) { 1.0 } else { 0.0 }));
    }
    if let Some(s) = v.downcast::<CFString>() {
        return Some(Prop::Str(s.to_string()));
    }
    if let Some(a) = v.downcast::<CFArray>() {
        let a: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(a.as_concrete_TypeRef()) };
        return Some(Prop::List(a.iter().filter_map(|x| to_prop(&x)).collect()));
    }
    if let Some(d) = v.downcast::<CFDictionary>() {
        let d: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(d.as_concrete_TypeRef()) };
        return Some(dict_to_prop(&d));
    }
    None
}

fn dict_to_prop(d: &CFDictionary<CFString, CFType>) -> Prop {
    let (keys, values) = d.get_keys_and_values();
    let mut m = std::collections::BTreeMap::new();
    for (k, v) in keys.into_iter().zip(values) {
        let k = unsafe { CFString::wrap_under_get_rule(k as CFStringRef) }.to_string();
        let v = unsafe { CFType::wrap_under_get_rule(v as _) };
        if let Some(p) = to_prop(&v) {
            m.insert(k, p);
        }
    }
    Prop::Map(m)
}

/// 读取第一帧的全部属性和文件类型（UTI，例如 public.jpeg），不解码像素
pub fn properties(path: &Path) -> Result<(String, Prop, usize), String> {
    let src = Source::open(path)?;
    let props = src.props(0).ok_or("不是图片，或格式不支持")?;
    let uti = unsafe { CGImageSourceGetType(src.0) };
    let uti = if uti.is_null() { String::new() } else { unsafe { CFString::wrap_under_get_rule(uti) }.to_string() };
    Ok((uti, dict_to_prop(&props), src.count()))
}

/// 读取尺寸和帧数，不解码像素
pub fn info(path: &Path) -> Result<Info, String> {
    info_of(&Source::open(path)?)
}

fn info_of(src: &Source) -> Result<Info, String> {
    let props = src.props(0).ok_or("不是图片，或格式不支持")?;
    let w = num(&props, unsafe { kCGImagePropertyPixelWidth }).unwrap_or(0.0) as u32;
    let h = num(&props, unsafe { kCGImagePropertyPixelHeight }).unwrap_or(0.0) as u32;
    let orient = num(&props, unsafe { kCGImagePropertyOrientation }).unwrap_or(1.0) as u32;
    // EXIF 方向 5~8 表示旋转了 90°，宽高互换
    let (w, h) = if (5..=8).contains(&orient) { (h, w) } else { (w, h) };
    Ok(Info { width: w, height: h, frames: src.count() })
}

/// 解码图片：最长边不超过 `max_px`（不放大）；`animate` 为 true 时动图解出所有帧
pub fn decode(path: &Path, max_px: u32, animate: bool) -> Result<Decoded, String> {
    decode_source(&Source::open(path)?, max_px, animate)
}

/// 从内存里的图片数据解码（单帧）
pub fn decode_data(bytes: &[u8], max_px: u32) -> Result<Decoded, String> {
    decode_source(&Source::from_data(bytes)?, max_px, false)
}

fn decode_source(src: &Source, max_px: u32, animate: bool) -> Result<Decoded, String> {
    let count = src.count();
    if count == 0 {
        return Err("不是图片，或格式不支持".into());
    }
    let inf = info_of(src)?;
    let long = inf.width.max(inf.height).max(1);
    let first_props = src.props(0);
    let animated = animate && count > 1 && first_props.as_ref().and_then(frame_delay).is_some();
    let mut frames = Vec::new();
    if animated {
        let px = max_px.min(MAX_ANIM_PX).min(long);
        for i in 0..count.min(MAX_ANIM_FRAMES) {
            let Some(img) = src.image(i, px) else { break };
            let delay = src.props(i).as_ref().and_then(frame_delay).unwrap_or(0.1);
            let buf = cgimage_to_bgra(img);
            unsafe { CGImageRelease(img) };
            frames.push(Frame::from_parts(buf, 0, 0, Delay::from_numer_denom_ms(normalize_delay(delay), 1)));
        }
    }
    if frames.is_empty() {
        let img = src.image(0, max_px.min(long)).ok_or("解码失败（文件可能已损坏）")?;
        let buf = cgimage_to_bgra(img);
        unsafe { CGImageRelease(img) };
        frames.push(Frame::new(buf));
    }
    Ok(Decoded { frames, orig_w: inf.width, orig_h: inf.height })
}

/// 把 BGRA（非预乘）像素编码成图片文件数据：不透明的用 JPEG（小），有透明的用 PNG
pub fn encode(img: &RgbaImage) -> Option<Vec<u8>> {
    encode_as(img, false)
}

/// 无损 PNG（自测导出对比图用）
pub fn encode_png(img: &RgbaImage) -> Option<Vec<u8>> {
    encode_as(img, true)
}

fn encode_as(img: &RgbaImage, png: bool) -> Option<Vec<u8>> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let raw = img.as_raw();
    let opaque = raw.chunks_exact(4).all(|p| p[3] == 255);
    unsafe {
        let provider = CGDataProviderCreateWithData(std::ptr::null_mut(), raw.as_ptr() as *const c_void, raw.len(), None);
        let cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        // alpha 在最前 + 32 位小端 = 内存里 B G R A；非预乘
        let info = if opaque { BITMAP_BGRX } else { BITMAP_BGRA_STRAIGHT };
        let cg = CGImageCreate(w, h, 8, 32, w * 4, cs, info, provider, std::ptr::null(), false, 0);
        CGColorSpaceRelease(cs);
        CGDataProviderRelease(provider);
        if cg.is_null() {
            return None;
        }
        let out = CFDataCreateMutable(std::ptr::null(), 0);
        let uti = CFString::new(if opaque && !png { "public.jpeg" } else { "public.png" });
        let dest = CGImageDestinationCreateWithData(out, uti.as_concrete_TypeRef(), 1, std::ptr::null());
        let mut ok = false;
        if !dest.is_null() {
            let props: CFDictionary<CFString, CFType> = CFDictionary::from_CFType_pairs(&[(
                key(kCGImageDestinationLossyCompressionQuality),
                CFNumber::from(0.82f64).as_CFType(),
            )]);
            CGImageDestinationAddImage(dest, cg, props.as_concrete_TypeRef());
            ok = CGImageDestinationFinalize(dest);
            CFRelease(dest);
        }
        CGImageRelease(cg);
        let data = CFData::wrap_under_create_rule(out as CFDataRef);
        ok.then(|| data.bytes().to_vec())
    }
}

/// 把 CGImage 画进 sRGB 的 BGRA 缓冲区，再去掉预乘（gpui 用的是非预乘 alpha）
pub fn cgimage_to_bgra(img: CGImageRef) -> RgbaImage {
    let (w, h) = unsafe { (CGImageGetWidth(img), CGImageGetHeight(img)) };
    let mut buf = vec![0u8; w * h * 4];
    unsafe {
        let cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        let ctx = CGBitmapContextCreate(buf.as_mut_ptr() as *mut c_void, w, h, 8, w * 4, cs, BITMAP_BGRA_PREMUL);
        if !ctx.is_null() {
            CGContextSetInterpolationQuality(ctx, INTERPOLATION_HIGH);
            CGContextDrawImage(ctx, CGRect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, img);
            CGContextRelease(ctx);
        }
        CGColorSpaceRelease(cs);
    }
    unpremultiply(&mut buf);
    RgbaImage::from_raw(w as u32, h as u32, buf).expect("缓冲区大小和尺寸一致")
}

fn unpremultiply(buf: &mut [u8]) {
    for p in buf.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremul() {
        let mut b = [64, 32, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0];
        unpremultiply(&mut b);
        assert_eq!(b, [128, 64, 0, 128, 10, 20, 30, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn delays() {
        assert_eq!(normalize_delay(0.0), 100);
        assert_eq!(normalize_delay(0.01), 100);
        assert_eq!(normalize_delay(0.04), 40);
    }
}
