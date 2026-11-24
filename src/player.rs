#![allow(unexpected_cfgs)] // objc 0.2 的宏会触发这个警告
//! 视频播放：用 macOS 自带的 AVPlayer 解码（硬件加速、带声音），
//! 通过 AVPlayerItemVideoOutput 取出每一帧，交给 gpui 的 surface 元素用 Metal 直接绘制。
//! 移植自 prj22（Lithium）的播放器，去掉了远程播放，加上：
//! - 手机竖拍视频按旋转信息转正（AVVideoComposition）
//! - 记住播放位置（见 `resume`）
//! - 视频缩略图和时长（AVAssetImageGenerator）
use std::cell::Cell;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_foundation::base::TCFType;
use core_video::pixel_buffer::{CVPixelBuffer, CVPixelBufferRef};
use std::sync::Arc;

use gpui::{Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, RenderImage, Task, Window, canvas, div, img, prelude::*, px, surface};
use image::Frame;
use objc::runtime::{BOOL, NO, Object, YES};
use objc::{class, msg_send, sel, sel_impl};

use crate::interp::{self, Engine, Interp, Out};
use crate::superres::{self, SuperRes};
use crate::theme::{self, z};
use crate::{imageio, resume};

type Id = *mut Object;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct CGAffineTransform {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: Id;
    static AVMediaTypeAudio: Id;
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMTimeGetSeconds(time: CMTime) -> f64;
    fn CMTimeMakeWithSeconds(seconds: f64, preferred_timescale: i32) -> CMTime;
    fn CMFormatDescriptionGetMediaSubType(desc: *const c_void) -> u32;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(desc: *const c_void) -> *const AudioStreamBasicDescription;
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {
    fn CACurrentMediaTime() -> f64;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Id;
    static kCVPixelBufferMetalCompatibilityKey: Id;
    static kCVPixelBufferIOSurfacePropertiesKey: Id;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageRelease(img: *const c_void);
}

/// gpui 的 surface 只接受这种像素格式（'420f'）
const PIXEL_FORMAT_420F: u32 = 0x3432_3066;

fn seconds(t: CMTime) -> Option<f64> {
    let s = unsafe { CMTimeGetSeconds(t) };
    (s.is_finite() && s >= 0.0).then_some(s)
}

unsafe fn nsstring(s: &str) -> Id {
    let c = CString::new(s.replace('\0', "")).unwrap_or_default();
    unsafe { msg_send![class!(NSString), stringWithUTF8String: c.as_ptr()] }
}

/// 视频文件的信息（信息面板用）
#[derive(Clone, Debug, Default)]
pub struct VideoMeta {
    pub duration: Option<f64>,
    /// 编码（FourCC，例如 avc1、hvc1）、画面尺寸（已按旋转转正）、帧率、码率（bit/s）
    pub video: Option<(u32, u32, u32, f32, f32)>,
    /// 编码（FourCC）、采样率、声道数、码率（bit/s）
    pub audio: Option<(u32, f64, u32, f32)>,
    /// 通用元数据：make、model、software、creationDate、location 等
    pub tags: Vec<(String, String)>,
}

unsafe fn ns_to_string(s: Id) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let p: *const c_char = unsafe { msg_send![s, UTF8String] };
    if p.is_null() { None } else { Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()) }
}

unsafe fn first_track(asset: Id, kind: Id) -> Option<Id> {
    unsafe {
        let tracks: Id = msg_send![asset, tracksWithMediaType: kind];
        let n: usize = msg_send![tracks, count];
        if n == 0 { None } else { Some(msg_send![tracks, objectAtIndex: 0usize]) }
    }
}

unsafe fn first_format(track: Id) -> Option<*const c_void> {
    unsafe {
        let descs: Id = msg_send![track, formatDescriptions];
        let n: usize = msg_send![descs, count];
        if n == 0 { None } else { Some(msg_send![descs, objectAtIndex: 0usize]) }
    }
}

/// 读取视频信息；可以在后台线程调用
pub fn video_meta(path: &Path) -> Result<VideoMeta, String> {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let asset = asset_for(path);
        let result = if asset.is_null() {
            Err("无法读取文件".to_string())
        } else {
            let mut m = VideoMeta { duration: seconds(msg_send![asset, duration]), ..Default::default() };
            if let Some(t) = first_track(asset, AVMediaTypeVideo) {
                let size: CGSize = msg_send![t, naturalSize];
                let tf: CGAffineTransform = msg_send![t, preferredTransform];
                let (w, h) = (size.width.abs().round() as u32, size.height.abs().round() as u32);
                // 旋转了 90°：宽高互换
                let (w, h) = if tf.a.abs() < 0.5 && tf.b.abs() > 0.5 { (h, w) } else { (w, h) };
                let fps: f32 = msg_send![t, nominalFrameRate];
                let rate: f32 = msg_send![t, estimatedDataRate];
                let codec = first_format(t).map(|d| CMFormatDescriptionGetMediaSubType(d)).unwrap_or(0);
                m.video = Some((codec, w, h, fps, rate));
            }
            if let Some(t) = first_track(asset, AVMediaTypeAudio) {
                let rate: f32 = msg_send![t, estimatedDataRate];
                let asbd = first_format(t).map(|d| CMAudioFormatDescriptionGetStreamBasicDescription(d)).filter(|p| !p.is_null()).map(|p| *p);
                let a = asbd.unwrap_or_default();
                m.audio = Some((a.format_id, a.sample_rate, a.channels_per_frame, rate));
            }
            let items: Id = msg_send![asset, commonMetadata];
            let n: usize = msg_send![items, count];
            for i in 0..n {
                let item: Id = msg_send![items, objectAtIndex: i];
                let k = ns_to_string(msg_send![item, commonKey]);
                let v = ns_to_string(msg_send![item, stringValue]);
                if let (Some(k), Some(v)) = (k, v) {
                    m.tags.push((k, v));
                }
            }
            Ok(m)
        };
        let _: () = msg_send![pool, drain];
        result
    }
}

/// 本地文件 → AVURLAsset（autorelease）
unsafe fn asset_for(path: &Path) -> Id {
    unsafe {
        let nsurl: Id = msg_send![class!(NSURL), fileURLWithPath: nsstring(&path.to_string_lossy())];
        if nsurl.is_null() {
            return std::ptr::null_mut();
        }
        msg_send![class!(AVURLAsset), URLAssetWithURL: nsurl options: std::ptr::null_mut::<Object>()]
    }
}

/// 视频轨的旋转信息不是单位矩阵（手机竖拍的视频）
unsafe fn has_rotation(asset: Id) -> bool {
    unsafe {
        let tracks: Id = msg_send![asset, tracksWithMediaType: AVMediaTypeVideo];
        let n: usize = msg_send![tracks, count];
        if n == 0 {
            return false;
        }
        let track: Id = msg_send![tracks, objectAtIndex: 0usize];
        let t: CGAffineTransform = msg_send![track, preferredTransform];
        t != CGAffineTransform { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 }
    }
}

/// 对 AVPlayer 的最小封装；只在主线程使用
struct Native {
    player: Id,
    item: Id,
    output: Id,
    /// 片源帧率（视频轨标称的），读不到是 0
    fps: f32,
}

impl Native {
    fn open(path: &Path) -> Option<Native> {
        unsafe {
            let pool: Id = msg_send![class!(NSAutoreleasePool), new];
            let asset = asset_for(path);
            let result = if asset.is_null() {
                None
            } else {
                let item: Id = msg_send![class!(AVPlayerItem), playerItemWithAsset: asset];
                let _: Id = msg_send![item, retain];
                // 竖拍视频：让 AVFoundation 按旋转信息输出转正后的画面
                if has_rotation(asset) {
                    let comp: Id = msg_send![class!(AVVideoComposition), videoCompositionWithPropertiesOfAsset: asset];
                    let _: () = msg_send![item, setVideoComposition: comp];
                }
                let fmt: Id = msg_send![class!(NSNumber), numberWithUnsignedInt: PIXEL_FORMAT_420F];
                let yes: Id = msg_send![class!(NSNumber), numberWithBool: YES];
                let empty: Id = msg_send![class!(NSDictionary), dictionary];
                let keys = [kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferIOSurfacePropertiesKey];
                let vals = [fmt, yes, empty];
                let attrs: Id = msg_send![class!(NSDictionary), dictionaryWithObjects: vals.as_ptr() forKeys: keys.as_ptr() count: 3usize];
                let output: Id = msg_send![class!(AVPlayerItemVideoOutput), alloc];
                let output: Id = msg_send![output, initWithPixelBufferAttributes: attrs];
                let _: () = msg_send![item, addOutput: output];
                let player: Id = msg_send![class!(AVPlayer), playerWithPlayerItem: item];
                let _: Id = msg_send![player, retain];
                let fps: f32 = first_track(asset, AVMediaTypeVideo).map(|t| msg_send![t, nominalFrameRate]).unwrap_or(0.0);
                Some(Native { player, item, output, fps })
            };
            let _: () = msg_send![pool, drain];
            result
        }
    }

    fn play(&self, rate: f32) {
        unsafe {
            let _: () = msg_send![self.player, play];
            let _: () = msg_send![self.player, setRate: rate];
        }
    }

    fn pause(&self) {
        unsafe {
            let _: () = msg_send![self.player, pause];
        }
    }

    fn set_muted(&self, muted: bool) {
        unsafe {
            let _: () = msg_send![self.player, setMuted: if muted { YES } else { NO }];
        }
    }

    /// 精确跳转。默认的 seekToTime 只会落在关键帧上，关键帧间隔长的视频会跳回很远
    fn seek(&self, secs: f64) {
        unsafe {
            let t = CMTimeMakeWithSeconds(secs.max(0.0), 600);
            let zero = CMTime { value: 0, timescale: 1, flags: 1, epoch: 0 };
            let _: () = msg_send![self.player, seekToTime: t toleranceBefore: zero toleranceAfter: zero];
        }
    }

    /// 前后走 `n` 帧（负数往回）。会先停下播放
    fn step(&self, n: isize) {
        unsafe {
            let _: () = msg_send![self.item, stepByCount: n];
        }
    }

    fn current(&self) -> f64 {
        unsafe {
            let t: CMTime = msg_send![self.player, currentTime];
            seconds(t).unwrap_or(0.0)
        }
    }

    fn duration(&self) -> Option<f64> {
        unsafe {
            let t: CMTime = msg_send![self.item, duration];
            seconds(t).filter(|d| *d > 0.0)
        }
    }

    /// 0 未就绪, 1 可播放, 2 失败
    fn status(&self) -> isize {
        unsafe { msg_send![self.item, status] }
    }

    fn error(&self) -> Option<String> {
        unsafe {
            let err: Id = msg_send![self.item, error];
            if err.is_null() {
                return None;
            }
            let desc: Id = msg_send![err, localizedDescription];
            let p: *const c_char = msg_send![desc, UTF8String];
            (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
        }
    }

    /// 视频现在播到的时刻（秒），按显示用的时钟算
    fn now(&self) -> f64 {
        unsafe {
            let it: CMTime = msg_send![self.output, itemTimeForHostTime: CACurrentMediaTime()];
            CMTimeGetSeconds(it)
        }
    }

    /// 取时刻不晚于 `at` 的最新一帧（上次取过的不再给），连同它该显示的时刻。
    /// `at` 可以比现在晚一点：播放器会提前解码，插帧要靠这个提前拿到下一帧
    fn fetch(&self, at: f64) -> Option<(f64, CVPixelBuffer)> {
        unsafe {
            let it = CMTimeMakeWithSeconds(at.max(0.0), 90000);
            let has: BOOL = msg_send![self.output, hasNewPixelBufferForItemTime: it];
            if has == NO {
                return None;
            }
            let mut shown = CMTime { value: 0, timescale: 0, flags: 0, epoch: 0 };
            let pb: *mut c_void = msg_send![self.output, copyPixelBufferForItemTime: it itemTimeForDisplay: &mut shown as *mut CMTime];
            if pb.is_null() {
                return None;
            }
            let buf = CVPixelBuffer::wrap_under_create_rule(pb as CVPixelBufferRef);
            let pts = seconds(shown).unwrap_or(at);
            (buf.get_pixel_format() == PIXEL_FORMAT_420F).then_some((pts, buf))
        }
    }

    /// 取当前时刻应显示的新帧
    fn frame(&self) -> Option<CVPixelBuffer> {
        self.fetch(self.now()).map(|x| x.1)
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.player, pause];
            let _: () = msg_send![self.player, replaceCurrentItemWithPlayerItem: std::ptr::null_mut::<Object>()];
            let _: () = msg_send![self.item, removeOutput: self.output];
            let _: () = msg_send![self.output, release];
            let _: () = msg_send![self.item, release];
            let _: () = msg_send![self.player, release];
        }
    }
}

// ==================================================================== 缩略图

/// 视频缩略图：取 10% 处（最多第 3 秒）的一帧，按旋转信息转正；同时返回时长。
/// 在后台线程调用。
pub fn thumbnail(path: &Path, max_px: u32) -> Result<(Frame, Option<f64>), String> {
    unsafe {
        let pool: Id = msg_send![class!(NSAutoreleasePool), new];
        let res = (|| {
            let asset = asset_for(path);
            if asset.is_null() {
                return Err("无法读取文件".to_string());
            }
            let dur_t: CMTime = msg_send![asset, duration];
            let dur = seconds(dur_t).filter(|d| *d > 0.0);
            let gen_: Id = msg_send![class!(AVAssetImageGenerator), assetImageGeneratorWithAsset: asset];
            let _: () = msg_send![gen_, setAppliesPreferredTrackTransform: YES];
            let size = CGSize { width: max_px as f64, height: max_px as f64 };
            let _: () = msg_send![gen_, setMaximumSize: size];
            let at = dur.map(|d| (d * 0.1).min(3.0)).unwrap_or(0.0);
            let t = CMTimeMakeWithSeconds(at, 600);
            let mut err: Id = std::ptr::null_mut();
            let img: *const c_void =
                msg_send![gen_, copyCGImageAtTime: t actualTime: std::ptr::null_mut::<CMTime>() error: &mut err as *mut Id];
            if img.is_null() {
                let msg = if err.is_null() {
                    "无法取出画面".to_string()
                } else {
                    let desc: Id = msg_send![err, localizedDescription];
                    let p: *const c_char = msg_send![desc, UTF8String];
                    if p.is_null() { "无法取出画面".to_string() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                };
                return Err(msg);
            }
            let buf = imageio::cgimage_to_bgra(img);
            CGImageRelease(img);
            Ok((Frame::new(buf), dur))
        })();
        let _: () = msg_send![pool, drain];
        res
    }
}

// ==================================================================== 界面

pub struct VideoView {
    native: Option<Native>,
    path: Option<PathBuf>,
    /// 屏幕上显示的帧（超分后的，或者就是原帧）
    frame: Option<CVPixelBuffer>,
    /// 解码出来的原帧；暂停时改窗口大小或开关超分要用它重新处理
    raw: Option<CVPixelBuffer>,
    /// MetalFX 超分：第一次用到时创建；不支持时记下原因
    sr: Option<Result<SuperRes, String>>,
    /// 用户开关（S 键），整个会话有效
    sr_on: bool,
    /// 当前帧用了超分：（原尺寸，输出尺寸，GPU 耗时 ms）
    sr_state: Option<((u32, u32), (u32, u32), f64)>,
    /// 上次处理时想要的输出尺寸；变了（改窗口大小）就重新处理
    sr_target: Option<(u32, u32)>,
    /// 拖动改窗口大小时尺寸一直在变：新尺寸稳定一会儿再换（重建 MetalFX 放大器要十几毫秒）
    sr_pending: Option<((u32, u32), Instant)>,
    /// 插帧（流畅模式）：用户开关（C 键，由 Viewer 管理并记在设置里）
    interp_on: bool,
    /// 插帧线程：第一次用到时创建；不支持或出错时记下原因
    interp: Option<Result<Interp, String>>,
    /// 已经拿到、还没到时间显示的帧（原帧和插出来的帧），按时刻排好
    queue: VecDeque<Queued>,
    /// 正在显示的帧的时刻
    shown_pts: Option<f64>,
    /// 最后拿到的原帧的时刻；新拿到的比它还早，说明跳转过
    fetched_pts: Option<f64>,
    /// 跳转、换视频时加一：插帧线程送回来的旧帧不要，跳转前后两段之间也不插
    epoch: u64,
    /// 每秒显示了多少原帧、多少插出来的帧
    rate: FrameRate,
    /// 画面区域（逻辑像素）和缩放系数，渲染时量出来
    screen: Rc<Cell<Option<(Bounds<Pixels>, f32)>>>,
    playing: bool,
    speed: f32,
    muted: bool,
    pos: f64,
    dur: Option<f64>,
    error: Option<String>,
    /// 打开后等播放器就绪再跳到上次的位置
    pending_seek: Option<f64>,
    /// 画面下方的临时提示，比如「从 03:20 继续播放」
    notice: Option<(String, Instant)>,
    seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    dragging: bool,
    last_ui: Instant,
    last_save: Instant,
    /// 第一帧出来之前先显示的缩略图（切换视频时不黑屏）
    poster: Option<Arc<RenderImage>>,
    /// 全屏时控制栏自动隐藏：上一帧是否全屏、最后一次动鼠标的时刻、是否已隐藏、鼠标是否停在控制栏上
    fullscreen: bool,
    last_move: Instant,
    controls_hidden: bool,
    hover_controls: bool,
    /// 单击画面等一会儿再暂停，好和双击（全屏）区分开
    _click: Option<Task<()>>,
    _ticker: Option<Task<()>>,
    _quit: gpui::Subscription,
}

/// 排队等着显示的一帧
struct Queued {
    pts: f64,
    buf: CVPixelBuffer,
    /// 插出来的帧（不是解码出来的）
    made: bool,
}

/// 按秒统计显示了多少帧
#[derive(Default)]
struct FrameRate {
    since: Option<Instant>,
    counting: (u32, u32),
    /// 上一整秒：原帧数、插出来的帧数
    last: (u32, u32),
    /// 插出来但已经过了显示时间、没用上的帧（累计）
    late: u32,
    /// 最近一次插帧的耗时（ms）
    ms: f64,
}

impl FrameRate {
    fn shown(&mut self, made: bool) {
        self.roll();
        if made {
            self.counting.1 += 1;
        } else {
            self.counting.0 += 1;
        }
    }

    /// 满一秒就把计数挪到 `last`；超过两秒没有帧（暂停了）就清零
    fn roll(&mut self) {
        let since = *self.since.get_or_insert_with(Instant::now);
        let e = since.elapsed();
        if e >= Duration::from_secs(1) {
            self.last = if e < Duration::from_secs(2) { self.counting } else { (0, 0) };
            self.counting = (0, 0);
            self.since = Some(Instant::now());
        }
    }
}

/// 全屏时鼠标不动多久后隐藏控制栏
const HIDE_CONTROLS_AFTER: Duration = Duration::from_secs(2);
/// 单击和双击的分界
const DOUBLE_CLICK_WAIT: Duration = Duration::from_millis(250);

/// 隐藏鼠标指针，直到鼠标再动（macOS 自带的行为）
fn hide_cursor_until_moved() {
    unsafe {
        let _: () = msg_send![class!(NSCursor), setHiddenUntilMouseMoves: YES];
    }
}

impl Drop for VideoView {
    fn drop(&mut self) {
        self.save_position();
    }
}

/// 改窗口大小后，新尺寸保持这么久才重建超分
const SR_RESIZE_SETTLE: Duration = Duration::from_millis(200);

/// 插帧时提前多久取帧（秒）：要留出插一帧的时间（1080p 约 12 ms）再多些余量
const LOOKAHEAD: f64 = 0.1;
/// 插帧时取帧、换帧的间隔：48 / 60 帧每帧只有 16~20 ms，要查得勤一些才不抖
const INTERP_POLL: Duration = Duration::from_millis(4);
/// 平时的间隔
const POLL: Duration = Duration::from_millis(15);

pub const SPEEDS: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];

pub fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

/// AVFoundation 解不了的常见格式，直接给出提示，不用等它报错
pub fn is_unsupported(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "mkv" | "webm" | "avi" | "flv" | "wmv" | "rmvb" | "rm" | "ogv")
}

impl VideoView {
    pub fn new(interp_on: bool, cx: &mut Context<Self>) -> Self {
        // 退出程序时记下播放位置
        let quit = cx.on_app_quit(|v, _| {
            v.save_position();
            async {}
        });
        Self {
            _quit: quit,
            native: None,
            path: None,
            frame: None,
            raw: None,
            sr: None,
            sr_on: true,
            sr_state: None,
            sr_target: None,
            sr_pending: None,
            interp_on,
            interp: None,
            queue: VecDeque::new(),
            shown_pts: None,
            fetched_pts: None,
            epoch: 0,
            rate: FrameRate::default(),
            screen: Rc::default(),
            playing: false,
            speed: 1.0,
            muted: false,
            pos: 0.0,
            dur: None,
            error: None,
            pending_seek: None,
            notice: None,
            seek_bounds: Rc::default(),
            dragging: false,
            last_ui: Instant::now(),
            last_save: Instant::now(),
            poster: None,
            fullscreen: false,
            last_move: Instant::now(),
            controls_hidden: false,
            hover_controls: false,
            _click: None,
            _ticker: None,
        }
    }

    pub fn debug_state(&self) -> String {
        match &self.native {
            None => format!("关闭 error={:?}", self.error),
            Some(n) => format!(
                "播放={} 位置={:.3} 速度={} 超分={} 插帧={} 有画面={} 封面={} 控制栏={} 提示={:?} error={:?}",
                self.playing,
                n.current(),
                self.speed,
                match (self.sr_on, self.sr_state, &self.sr) {
                    (_, _, Some(Err(e))) => format!("不可用({e})"),
                    (false, _, _) => "关".into(),
                    (true, Some((i, o, ms)), _) => format!("{}x{}->{}x{}({ms:.2}ms)", i.0, i.1, o.0, o.1),
                    (true, None, _) => "开(不需要)".into(),
                },
                match (self.interp_on, &self.interp, self.interp_blocked()) {
                    (_, Some(Err(e)), _) => format!("不可用({e})"),
                    (false, _, _) => "关".into(),
                    (true, _, Some(why)) => format!("开(不插:{why})"),
                    (true, _, None) => format!(
                        "开 {} 片源={:.0}帧 每秒原帧={} 插出={} 迟到={} 耗时={:.1}ms 队列={}",
                        self.interp_engine_at(self.speed).map(|e| e.label()).unwrap_or("?"),
                        n.fps,
                        self.rate.last.0,
                        self.rate.last.1,
                        self.rate.late,
                        self.rate.ms,
                        self.queue.len()
                    ),
                },
                self.frame.is_some(),
                self.poster.is_some(),
                if self.controls_hidden { "隐藏" } else { "显示" },
                self.notice.as_ref().map(|x| &x.0),
                self.error
            ),
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 打开本地视频并开始播放；有上次的位置就从那里继续
    pub fn open(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.close(cx);
        self.path = Some(path.to_path_buf());
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if is_unsupported(&name) {
            self.error = Some("macOS 自带的解码器不支持这种格式（mkv / webm / avi 等），以后的版本会处理".into());
            cx.notify();
            return;
        }
        let Some(native) = Native::open(path) else {
            self.error = Some("无法打开这个文件".into());
            cx.notify();
            return;
        };
        native.set_muted(self.muted);
        native.play(self.speed);
        self.native = Some(native);
        self.playing = true;
        self.pending_seek = resume::load(path);
        self.last_save = Instant::now();
        self._ticker = Some(cx.spawn(async move |this, cx| {
            let mut wait = POLL;
            loop {
                cx.background_executor().timer(wait).await;
                match this.update(cx, |v, cx| v.poll(cx)) {
                    Ok(Some(next)) => wait = next,
                    _ => break,
                }
            }
        }));
        cx.notify();
    }

    /// 第一帧出来之前显示的图（Viewer 在打开后设置）
    pub fn set_poster(&mut self, poster: Option<Arc<RenderImage>>, cx: &mut Context<Self>) {
        self.poster = poster;
        cx.notify();
    }

    /// 关闭并记下播放位置
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.save_position();
        self.poster = None;
        self._click = None;
        self.native = None;
        self.path = None;
        self._ticker = None;
        self.frame = None;
        self.raw = None;
        self.sr_state = None;
        self.sr_target = None;
        self.restart_queue();
        // 插帧线程占着显存，关掉视频就结束它（不支持的原因留着）
        if matches!(self.interp, Some(Ok(_))) {
            self.interp = None;
        }
        self.rate = FrameRate::default();
        self.playing = false;
        self.pos = 0.0;
        self.dur = None;
        self.error = None;
        self.pending_seek = None;
        self.notice = None;
        cx.notify();
    }

    fn save_position(&mut self) {
        // 还没跳到上次的位置就关掉了，不要用 0 覆盖记录
        if self.pending_seek.is_some() {
            return;
        }
        if let (Some(n), Some(p)) = (&self.native, &self.path) {
            resume::save(p, n.current(), n.duration().or(self.dur));
        }
        self.last_save = Instant::now();
    }

    /// 定时调用：取新帧、刷新进度。返回下次隔多久再调用，None 表示播放器已关闭
    fn poll(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        self.native.as_ref()?;
        let mut dirty = false;
        if self.pump() {
            dirty = true;
        } else if self.raw.is_some() && self.wanted_target() != self.sr_target {
            // 暂停时改了窗口大小：用原帧重新放大
            self.refresh_frame();
            dirty = true;
        }
        if let Some(at) = self.pending_seek {
            let n = self.native.as_ref()?;
            if n.status() == 1 {
                let dur = n.duration();
                // 记录比视频还长（文件被替换过）就不跳了
                if dur.is_none_or(|d| at < d - 1.0) {
                    n.seek(at);
                    self.restart_queue();
                    self.pos = at;
                    self.notice = Some((format!("从 {} 继续播放", fmt_time(at)), Instant::now()));
                }
                self.pending_seek = None;
                dirty = true;
            }
        }
        let n = self.native.as_ref()?;
        if self.last_ui.elapsed() > Duration::from_millis(250) {
            self.rate.roll();
            self.last_ui = Instant::now();
            self.pos = n.current();
            self.dur = n.duration();
            if n.status() == 2 {
                self.error = Some(n.error().unwrap_or_else(|| "无法播放".into()));
                self.playing = false;
            }
            // 播放到结尾 AVPlayer 会自动暂停
            if self.playing && self.dur.is_some_and(|d| self.pos >= d - 0.05) {
                self.playing = false;
            }
            if self.notice.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_secs(3)) {
                self.notice = None;
            }
            dirty = true;
        }
        if self.playing && self.last_save.elapsed() > Duration::from_secs(10) {
            self.save_position();
        }
        // 全屏播放时鼠标一会儿不动，控制栏和指针一起藏起来
        if self.fullscreen && self.playing && !self.controls_hidden && !self.hover_controls && !self.dragging && self.last_move.elapsed() > HIDE_CONTROLS_AFTER {
            self.controls_hidden = true;
            hide_cursor_until_moved();
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
        Some(if self.interp_active() { INTERP_POLL } else { POLL })
    }

    /// 当前视频在当前速度下用哪种做法插帧（1080p 及以下 VideoToolbox，4K MetalFX）；不插时给出原因
    fn interp_engine_at(&self, speed: f32) -> Result<Engine, String> {
        if let Some(Err(e)) = &self.interp {
            return Err(e.clone());
        }
        let fps = self.native.as_ref().map(|n| n.fps).unwrap_or(0.0);
        // 还没拿到第一帧时尺寸未知，只按帧率判断；取帧时会再按实际尺寸判断一次
        let (w, h) = self.raw.as_ref().map(|r| (r.get_width(), r.get_height())).unwrap_or((0, 0));
        interp::choose(w, h, fps, speed)
    }

    /// 插帧开着但这个视频不插的原因；None 表示可以插
    fn interp_blocked(&self) -> Option<String> {
        self.native.as_ref()?;
        self.interp_engine_at(self.speed).err()
    }

    /// 现在要不要插帧：开着、正在播放、这个视频能插
    fn interp_active(&self) -> bool {
        self.interp_on && self.playing && self.native.is_some() && self.interp_blocked().is_none()
    }

    /// 跳转、换视频：排着的帧都不要了，插帧线程也从头来
    fn restart_queue(&mut self) {
        self.queue.clear();
        self.shown_pts = None;
        self.fetched_pts = None;
        self.epoch += 1;
    }

    /// 取新帧、收插好的帧，到时间的就换上。返回画面有没有变。
    ///
    /// 插帧时提前 `LOOKAHEAD` 秒取帧交给插帧线程，插好的帧按时刻插进队列；
    /// 不插帧时取的就是当前该显示的帧，队列里最多一帧，和以前一样。
    fn pump(&mut self) -> bool {
        let active = self.interp_active();
        let speed = self.speed;
        let Some(n) = &self.native else { return false };
        let (now, fps) = (n.now(), n.fps);
        let fetched = n.fetch(now + if active { LOOKAHEAD } else { 0.0 });
        if let Some((pts, buf)) = fetched {
            // 拿到比之前还早的帧：跳转过（或者播完从头开始），之前排着的都不要了
            if self.fetched_pts.is_some_and(|p| pts <= p) {
                self.restart_queue();
            }
            self.fetched_pts = Some(pts);
            if active && interp::choose(buf.get_width(), buf.get_height(), fps, speed).is_ok() {
                if let Ok(ip) = self.interp.get_or_insert_with(Interp::new) {
                    ip.push(self.epoch, pts, &buf);
                }
            }
            self.queue.push_back(Queued { pts, buf, made: false });
        }
        let mut failed = None;
        if let Some(Ok(ip)) = &self.interp {
            for out in ip.results() {
                match out {
                    Out::Frame { epoch, .. } if epoch != self.epoch => {}
                    Out::Frame { pts, buf, ms, .. } => {
                        self.rate.ms = ms;
                        // 后面的帧已经显示了，这一帧就用不上了
                        if self.shown_pts.is_some_and(|s| pts <= s) {
                            self.rate.late += 1;
                            continue;
                        }
                        let i = self.queue.partition_point(|q| q.pts < pts);
                        self.queue.insert(i, Queued { pts, buf, made: true });
                    }
                    Out::Failed(e) => failed = Some(e),
                }
            }
        }
        if let Some(e) = failed {
            self.notice = Some((format!("插帧不可用：{e}"), Instant::now()));
            self.interp = Some(Err(e));
        }
        // 到时间的帧里取最新的一个显示（差 2 ms 以内算到了）
        let mut pick = None;
        while self.queue.front().is_some_and(|q| q.pts <= now + 0.002) {
            pick = self.queue.pop_front();
        }
        let Some(q) = pick else { return false };
        self.shown_pts = Some(q.pts);
        self.rate.shown(q.made);
        self.raw = Some(q.buf);
        self.refresh_frame();
        true
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        let Some(n) = &self.native else { return };
        if self.playing {
            n.pause();
            self.playing = false;
            self.save_position();
        } else {
            if self.dur.is_some_and(|d| self.pos >= d - 0.5) {
                n.seek(0.0);
            }
            n.play(self.speed);
            self.playing = true;
        }
        cx.notify();
    }

    fn seek_to(&mut self, secs: f64, cx: &mut Context<Self>) {
        let Some(n) = &self.native else { return };
        // 正好跳到结尾时 AVPlayer 会卡住，留 0.1 秒
        let secs = match self.dur {
            Some(d) => secs.clamp(0.0, (d - 0.1).max(0.0)),
            None => secs.max(0.0),
        };
        n.seek(secs);
        self.restart_queue();
        self.pos = secs;
        self.pending_seek = None;
        cx.notify();
    }

    pub fn skip(&mut self, delta: f64, cx: &mut Context<Self>) {
        let p = self.native.as_ref().map(|n| n.current()).unwrap_or(self.pos);
        self.seek_to(p + delta, cx);
    }

    /// 跳到片长的 `frac`（0 是开头，0.5 是正中间）
    pub fn seek_fraction(&mut self, frac: f64, cx: &mut Context<Self>) {
        let Some(d) = self.dur.or_else(|| self.native.as_ref().and_then(|n| n.duration())) else { return };
        self.seek_to(frac * d, cx);
    }

    /// 逐帧：`n` 为 1 下一帧、-1 上一帧。正在播放就先暂停
    pub fn step_frame(&mut self, n: isize, cx: &mut Context<Self>) {
        let Some(nat) = &self.native else { return };
        if self.playing {
            nat.pause();
            self.playing = false;
            self.save_position();
        }
        if let Some(nat) = &self.native {
            nat.step(n);
        }
        self.pending_seek = None;
        cx.notify();
    }

    fn seek_at(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let (Some(b), Some(d)) = (self.seek_bounds.get(), self.dur) else { return };
        let frac = ((x - b.left()) / b.size.width).clamp(0.0, 1.0) as f64;
        self.seek_to(frac * d, cx);
    }

    /// `dir` 为 1 加速、-1 减速、0 循环切换
    pub fn change_speed(&mut self, dir: i32, cx: &mut Context<Self>) {
        let i = SPEEDS.iter().position(|s| *s == self.speed).unwrap_or(2);
        let j = match dir {
            1 => (i + 1).min(SPEEDS.len() - 1),
            -1 => i.saturating_sub(1),
            _ => (i + 1) % SPEEDS.len(),
        };
        self.speed = SPEEDS[j];
        if let (Some(n), true) = (&self.native, self.playing) {
            n.play(self.speed);
        }
        // 正常速度能插、这个速度不能插
        let slow = self.interp_on && self.native.is_some() && self.interp_engine_at(1.0).is_ok() && self.interp_engine_at(self.speed).is_err();
        self.notice = Some((format!("{}× 速度{}", self.speed, if slow { "（这个速度不插帧）" } else { "" }), Instant::now()));
        cx.notify();
    }

    /// 原帧放进画面区域需要的超分输出尺寸；不需要（或关掉了、不支持）时为 None
    fn wanted_target(&self) -> Option<(u32, u32)> {
        if !self.sr_on || matches!(self.sr, Some(Err(_))) {
            return None;
        }
        let raw = self.raw.as_ref()?;
        let (b, scale) = self.screen.get()?;
        let avail = ((f32::from(b.size.width) * scale) as u32, (f32::from(b.size.height) * scale) as u32);
        superres::target_size((raw.get_width() as u32, raw.get_height() as u32), avail)
    }

    /// 根据当前设置决定显示原帧还是超分后的帧
    fn refresh_frame(&mut self) {
        let Some(raw) = self.raw.clone() else { return };
        let want = self.wanted_target();
        let target = match (self.sr_state.map(|s| s.1), want) {
            (Some(old), Some(new)) if old != new => match self.sr_pending {
                Some((p, t)) if p == new && t.elapsed() >= SR_RESIZE_SETTLE => Some(new),
                Some((p, _)) if p == new => Some(old),
                _ => {
                    self.sr_pending = Some((new, Instant::now()));
                    Some(old)
                }
            },
            _ => want,
        };
        if target == want {
            self.sr_pending = None;
        }
        // 还在等新尺寸稳定时记成 None，下一轮 poll 会再来检查
        self.sr_target = if target == want { target } else { None };
        self.sr_state = None;
        let Some(out) = target else {
            self.frame = Some(raw);
            return;
        };
        let sr = self.sr.get_or_insert_with(SuperRes::new);
        let result = match sr {
            Ok(sr) => sr.process(&raw, out).map(|b| (b, sr.last_gpu_ms)),
            Err(e) => Err(e.clone()),
        };
        match result {
            Ok((b, ms)) => {
                self.sr_state = Some(((raw.get_width() as u32, raw.get_height() as u32), out, ms));
                self.frame = Some(b);
            }
            Err(e) => {
                // 出错就退回原画面，不再尝试
                self.sr = Some(Err(e.clone()));
                self.notice = Some((format!("超分不可用：{e}"), Instant::now()));
                self.frame = Some(raw);
            }
        }
    }

    /// 开关 MetalFX 超分（S 键；开关状态由 Viewer 统一管理，图片和视频共用）
    pub fn set_superres(&mut self, on: bool, cx: &mut Context<Self>) {
        self.sr_on = on;
        if self.native.is_none() {
            return;
        }
        self.refresh_frame();
        let text = match (&self.sr, self.sr_on, self.sr_state) {
            (Some(Err(e)), _, _) => format!("超分不可用：{e}"),
            (_, false, _) => "超分：关（原画面线性放大）".to_string(),
            (_, true, Some((i, o, _))) => format!("超分：开　{}×{} → {}×{}（MetalFX）", i.0, i.1, o.0, o.1),
            (_, true, None) => "超分：开（画面已经够清楚，当前不需要放大）".to_string(),
        };
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }

    /// 开关插帧（C 键；开关状态由 Viewer 管理并记在设置里）
    pub fn set_interp(&mut self, on: bool, cx: &mut Context<Self>) {
        self.interp_on = on;
        if !on && matches!(self.interp, Some(Ok(_))) {
            self.interp = None;
        }
        if on && self.interp.is_none() {
            if let Err(e) = interp::supported() {
                self.interp = Some(Err(e));
            }
        }
        if self.native.is_none() {
            return;
        }
        let fps = self.native.as_ref().map(|n| n.fps).unwrap_or(0.0);
        let text = match (&self.interp, on, self.interp_engine_at(self.speed)) {
            (Some(Err(e)), _, _) => format!("插帧不可用：{e}"),
            (_, false, _) => "插帧：关".to_string(),
            (_, true, Err(why)) => format!("插帧：开（{why}，这个视频不插）"),
            (_, true, Ok(e)) if fps > 0.0 => format!("插帧：开　{fps:.0} 帧 → {:.0} 帧（{}）", fps * 2.0, e.label()),
            (_, true, Ok(e)) => format!("插帧：开（{}）", e.label()),
        };
        self.notice = Some((text, Instant::now()));
        cx.notify();
    }

    pub fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        self.muted = !self.muted;
        if let Some(n) = &self.native {
            n.set_muted(self.muted);
        }
        cx.notify();
    }
}

fn ctl(id: &'static str, text: impl Into<gpui::SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(z(28.)))
        .min_w(px(z(30.)))
        .px_2()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .text_xs()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
        .child(text.into())
}

impl VideoView {
    /// 单击画面：等一下，没有第二下才暂停 / 播放；双击：全屏
    fn on_screen_click(&mut self, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        if clicks >= 2 {
            self._click = None;
            window.toggle_fullscreen();
            return;
        }
        self._click = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DOUBLE_CLICK_WAIT).await;
            this.update(cx, |v, cx| v.toggle(cx)).ok();
        }));
    }

    /// 进度条和按钮
    fn controls(&self, fullscreen: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let progress = match self.dur {
            Some(d) if d > 0.0 => (self.pos / d).clamp(0.0, 1.0) as f32,
            _ => 0.0,
        };
        let bounds_cell = self.seek_bounds.clone();
        let dispatch = |a: Box<dyn gpui::Action>| move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut gpui::App| window.dispatch_action(a.boxed_clone(), cx);
        div()
            .id("video-controls")
            .flex()
            .flex_col()
            .on_hover(cx.listener(|v, h: &bool, _, _| v.hover_controls = *h))
            // 控制栏上的点击不要传到画面（单击画面是暂停）
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                // 进度条：点击或拖动跳转
                div()
                    .id("seek")
                    .px_3()
                    .pt_2()
                    .h(px(z(18.)))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, cx.listener(|v, ev: &MouseDownEvent, _, cx| {
                        v.dragging = true;
                        v.seek_at(ev.position.x, cx);
                    }))
                    .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                        if v.dragging {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                v.seek_at(ev.position.x, cx);
                            } else {
                                v.dragging = false;
                            }
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.dragging = false))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.dragging = false))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(theme::border())
                            .child(canvas(move |b, _, _| bounds_cell.set(Some(b)), |_, _, _, _| {}).absolute().inset_0())
                            .child(div().h_full().rounded_full().bg(theme::accent()).w(gpui::relative(progress))),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(ctl("v-prev", "⏮").on_click(dispatch(Box::new(crate::viewer::Prev))))
                    .child(ctl("v-back", "« 10").on_click(cx.listener(|v, _, _, cx| v.skip(-10.0, cx))))
                    .child(ctl("v-play", if self.playing { "❚❚" } else { "▶" }).text_sm().on_click(cx.listener(|v, _, _, cx| v.toggle(cx))))
                    .child(ctl("v-fwd", "10 »").on_click(cx.listener(|v, _, _, cx| v.skip(10.0, cx))))
                    .child(ctl("v-next", "⏭").on_click(dispatch(Box::new(crate::viewer::Next))))
                    .child(
                        div()
                            .pl_1()
                            .flex_shrink_0()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme::muted())
                            .whitespace_nowrap()
                            .child(format!("{} / {}", fmt_time(self.pos), self.dur.map(fmt_time).unwrap_or_else(|| "--:--".into()))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px_2()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(theme::faint())
                            .child("空格 播放/暂停 · ← → 快退/快进 · ↑ ↓ 上/下一个 · 双击 全屏"),
                    )
                    .child(
                        ctl("v-sr", match (self.sr_on, self.sr_state, &self.sr) {
                            (_, _, Some(Err(_))) => "超分 不可用".to_string(),
                            (false, _, _) => "超分 关".to_string(),
                            (true, Some((i, o, _)), _) => format!("超分 {:.1}×", o.0 as f64 / i.0 as f64),
                            (true, None, _) => "超分 开".to_string(),
                        })
                        .when(self.sr_state.is_some(), |d| d.text_color(theme::accent()))
                        .on_click(dispatch(Box::new(crate::viewer::ToggleSuperRes))),
                    )
                    .child({
                        let making = self.interp_on && self.rate.last.1 > 0;
                        ctl("v-interp", match (self.interp_on, &self.interp) {
                            (_, Some(Err(_))) => "插帧 不可用",
                            (false, _) => "插帧 关",
                            (true, _) if making => "插帧 2×",
                            (true, _) => "插帧 开",
                        })
                        .when(making, |d| d.text_color(theme::accent()))
                        .on_click(dispatch(Box::new(crate::viewer::ToggleInterp)))
                    })
                    .child(ctl("v-speed", format!("{}×", self.speed)).on_click(cx.listener(|v, _, _, cx| v.change_speed(0, cx))))
                    .child(
                        ctl("v-mute", if self.muted { "静音" } else { "声音" })
                            .when(self.muted, |d| d.text_color(theme::accent()))
                            .on_click(cx.listener(|v, _, _, cx| v.toggle_mute(cx))),
                    )
                    .child(ctl("v-list", "列表").on_click(dispatch(Box::new(crate::viewer::ToggleSidebar))))
                    .child(ctl("v-full", if fullscreen { "退出全屏" } else { "全屏" }).on_click(|_, window, _| window.toggle_fullscreen())),
            )
    }
}

impl Render for VideoView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fs = window.is_fullscreen();
        if fs != self.fullscreen {
            self.fullscreen = fs;
            self.controls_hidden = false;
            self.last_move = Instant::now();
        }
        let status = if let Some(e) = &self.error {
            Some(e.clone())
        } else if let Some((n, _)) = &self.notice {
            Some(n.clone())
        } else if self.frame.is_none() && self.native.is_some() && self.poster.is_none() {
            Some("正在打开…".to_string())
        } else {
            None
        };
        let has_player = self.native.is_some();
        let show_controls = has_player && !(fs && self.controls_hidden);
        // 全屏时控制栏浮在画面上（半透明），不全屏时在画面下面
        let controls = show_controls.then(|| {
            let c = self.controls(fs, cx);
            if fs { c.absolute().left_0().right_0().bottom_0().bg(gpui::black().opacity(0.6)) } else { c.bg(theme::bar()) }
        });
        let poster = self.poster.clone().filter(|_| self.frame.is_none() && self.error.is_none());
        div()
            .id("video")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(if fs { gpui::black() } else { theme::stage() })
            .on_mouse_move(cx.listener(|v, _: &MouseMoveEvent, _, cx| {
                v.last_move = Instant::now();
                if v.controls_hidden {
                    v.controls_hidden = false;
                    cx.notify();
                }
            }))
            .child(
                // 画面：单击暂停 / 播放，双击全屏
                div()
                    .id("video-screen")
                    .flex_1()
                    .min_h(px(0.))
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(has_player, |d| d.cursor_pointer())
                    .on_click(cx.listener(|v, ev: &gpui::ClickEvent, window, cx| v.on_screen_click(ev.click_count(), window, cx)))
                    .child({
                        // 量出画面区域，超分按它决定放大到多大
                        let cell = self.screen.clone();
                        canvas(move |b, window, _| cell.set(Some((b, window.scale_factor()))), |_, _, _, _| {}).absolute().inset_0()
                    })
                    .when_some(poster, |d, p| d.child(img(p).size_full().object_fit(ObjectFit::Contain)))
                    .when_some(self.frame.clone(), |d, f| d.child(surface(f).size_full()))
                    .when_some(status, |d, s| {
                        let center = self.error.is_some();
                        d.child(
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .when(center, |d| d.top_0().bottom_0().items_center())
                                .when(!center, |d| d.bottom(px(if fs && show_controls { 84. } else { 16. })))
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .max_w(px(520.))
                                        .px_3()
                                        .py_1()
                                        .rounded_md()
                                        .bg(gpui::black().opacity(0.6))
                                        .text_sm()
                                        .text_color(if self.error.is_some() { theme::bad() } else { theme::text() })
                                        .child(s),
                                ),
                        )
                    }),
            )
            .children(controls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(fmt_time(5.4), "00:05");
        assert_eq!(fmt_time(3725.0), "1:02:05");
        assert!(is_unsupported("a.MKV") && !is_unsupported("a.mp4"));
    }
}

/// 超分自测：播放 1 秒取一帧，分别用线性放大（gpui 本来的显示方式）和 MetalFX 放大到 `out`，
/// 打印耗时，并把原帧和两种结果导出成 PNG 放到 `dir`
pub fn selftest_superres(path: &Path, out: (u32, u32), dir: &Path) {
    use crate::superres::{SuperRes, yuv_to_bgra};
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    let Some(n) = Native::open(path) else {
        println!("无法打开 {}", path.display());
        return;
    };
    n.set_muted(true);
    n.play(1.0);
    let start = Instant::now();
    let mut frame = None;
    while start.elapsed() < Duration::from_millis(1200) || frame.is_none() {
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, Duration::from_millis(15), false);
        if let Some(f) = n.frame() {
            frame = Some(f);
        }
        if start.elapsed() > Duration::from_secs(5) {
            println!("5 秒内没取到画面");
            return;
        }
    }
    n.pause();
    let frame = frame.unwrap();
    let mut sr = match SuperRes::new() {
        Ok(s) => s,
        Err(e) => return println!("超分不可用：{e}"),
    };
    println!("输入 {}×{} → 输出 {}×{}", frame.get_width(), frame.get_height(), out.0, out.1);
    let t = Instant::now();
    let first = sr.process(&frame, out);
    println!("第一帧（含创建 MetalFX 放大器）：{:.1?}", t.elapsed());
    let result = match first {
        Ok(r) => r,
        Err(e) => return println!("失败：{e}"),
    };
    let (mut cpu, mut gpu) = (0.0, 0.0);
    let runs = 60;
    for _ in 0..runs {
        let t = Instant::now();
        sr.process(&frame, out).expect("处理失败");
        cpu += t.elapsed().as_secs_f64() * 1000.0;
        gpu += sr.last_gpu_ms;
    }
    println!("平均每帧：总耗时 {:.2} ms，GPU {:.2} ms（{runs} 次）", cpu / runs as f64, gpu / runs as f64);
    let save = |name: &str, w: u32, h: u32, px: Vec<u8>| {
        let img = image::RgbaImage::from_raw(w, h, px).expect("尺寸不对");
        let p = dir.join(name);
        std::fs::write(&p, imageio::encode_png(&img).expect("编码失败")).expect("写文件失败");
        println!("已导出 {}", p.display());
    };
    let (w, h, px) = yuv_to_bgra(&frame);
    save("source.png", w, h, px);
    save("bilinear.png", out.0, out.1, sr.bilinear_rgba(&frame, out).expect("线性放大失败"));
    let (w, h, px) = yuv_to_bgra(&result);
    save("metalfx.png", w, h, px);
}

/// `iris --selftest-video 路径`：不开窗口，播放几秒并打印解码结果，再取缩略图
pub fn selftest(path: &Path) {
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    let t = Instant::now();
    match thumbnail(path, 384) {
        Ok((f, d)) => println!("缩略图 {}×{} 时长 {:?}（{:.1?}）", f.buffer().width(), f.buffer().height(), d, t.elapsed()),
        Err(e) => println!("缩略图失败：{e}"),
    }
    let Some(n) = Native::open(path) else {
        println!("无法打开 {}", path.display());
        return;
    };
    n.set_muted(true);
    n.play(1.0);
    let start = Instant::now();
    let mut frames = 0;
    let mut last: Option<(usize, usize)> = None;
    while start.elapsed() < Duration::from_secs(3) {
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, Duration::from_millis(15), false);
        if let Some(f) = n.frame() {
            frames += 1;
            last = Some((f.get_width(), f.get_height()));
        }
        if n.status() == 2 {
            println!("失败：{:?}", n.error());
            return;
        }
    }
    println!("status={} 时长={:?} 位置={:.2} 3 秒取到 {frames} 帧 画面={:?}", n.status(), n.duration(), n.current(), last);
}

/// `iris --selftest-interp 视频 导出目录`：不开窗口播放 3 秒，提前取帧交给插帧线程，
/// 打印插了多少帧、每帧耗时、有多少赶在该显示之前送到，再把一组「前一帧、插出来的帧、后一帧」导出成 PNG
pub fn selftest_interp(path: &Path, dir: &Path) {
    use crate::superres::yuv_to_bgra;
    use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
    let Some(n) = Native::open(path) else {
        println!("无法打开 {}", path.display());
        return;
    };
    let ip = match Interp::new() {
        Ok(i) => i,
        Err(e) => return println!("插帧不可用：{e}"),
    };
    n.set_muted(true);
    n.play(1.0);
    let start = Instant::now();
    let mut recent: std::collections::VecDeque<(f64, CVPixelBuffer)> = Default::default();
    let (mut originals, mut made, mut on_time, mut ms) = (0, 0, 0, Vec::new());
    let mut sample = None;
    while start.elapsed() < Duration::from_secs(3) {
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, INTERP_POLL, false);
        let now = n.now();
        if let Some((pts, buf)) = n.fetch(now + LOOKAHEAD) {
            originals += 1;
            ip.push(0, pts, &buf);
            recent.push_back((pts, buf));
            if recent.len() > 8 {
                recent.pop_front();
            }
        }
        for out in ip.results() {
            match out {
                Out::Frame { pts, buf, ms: t, .. } => {
                    made += 1;
                    ms.push(t);
                    if pts > n.now() {
                        on_time += 1;
                    }
                    if made == 20 {
                        let before = recent.iter().rev().find(|x| x.0 < pts).cloned();
                        let after = recent.iter().find(|x| x.0 > pts).cloned();
                        sample = Some((before, (pts, buf), after));
                    }
                }
                Out::Failed(e) => return println!("插帧失败：{e}"),
            }
        }
    }
    n.pause();
    ms.sort_by(f64::total_cmp);
    let avg = ms.iter().sum::<f64>() / ms.len().max(1) as f64;
    println!(
        "片源 {:.2} 帧/秒，3 秒取到原帧 {originals} 帧，插出 {made} 帧（{on_time} 帧赶在显示之前），每帧平均 {avg:.1} ms，最慢 {:.1} ms",
        n.fps,
        ms.last().copied().unwrap_or(0.0)
    );
    let Some((a, (pts, mid), b)) = sample else { return println!("没取到样本") };
    let save = |name: &str, buf: &CVPixelBuffer, t: f64| {
        let (w, h, px) = yuv_to_bgra(buf);
        let img = image::RgbaImage::from_raw(w, h, px).expect("尺寸不对");
        let p = dir.join(name);
        std::fs::write(&p, imageio::encode_png(&img).expect("编码失败")).expect("写文件失败");
        println!("已导出 {}（{t:.3} 秒）", p.display());
    };
    if let Some((t, f)) = a {
        save("interp-a.png", &f, t);
    }
    save("interp-mid.png", &mid, pts);
    if let Some((t, f)) = b {
        save("interp-b.png", &f, t);
    }
}
