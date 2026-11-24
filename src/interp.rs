#![allow(unexpected_cfgs)] // objc 0.2 的宏会触发这个警告
//! 插帧（流畅模式）：用 VideoToolbox 的 VTFrameRateConversion 在相邻两帧正中间补一帧，
//! 24 / 25 / 30 帧的视频播出来就是 48 / 50 / 60 帧。
//!
//! - 插帧在单独的线程上做：1080p 插一帧约 12 ms，放在主线程会卡界面。
//! - VTFrameRateConversion 只收 'RGhA'（半精度 RGBA），播放器拿到的是 '420f'，所以每帧先用
//!   VTPixelTransferSession 转成 RGhA，插完再转回 420f 交给 gpui 显示（两次转换各约 0.6 ms）。
//! - 只处理 1080p 及以下、30 帧左右的视频：4K 插一帧要 40 多毫秒，跟不上；60 帧的视频本来就流畅。
//!
//! 播放器那边要提前约 0.1 秒拿到下一帧（AVPlayerItemVideoOutput 可以取未来时刻的帧），
//! 插出来的帧才能赶在该显示的时候送到。
use std::ffi::c_void;
use std::sync::mpsc::{Receiver, Sender, TryIter, channel};
use std::time::Instant;

use core_foundation::base::{CFRelease, CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::CFString;
use core_video::buffer::CVBufferPropagateAttachments;
use core_video::pixel_buffer::{CVPixelBuffer, CVPixelBufferRef};
use core_video::pixel_buffer_pool::CVPixelBufferPool;
use objc::runtime::{BOOL, Class, NO, Object};
use objc::{msg_send, sel, sel_impl};

type Id = *mut Object;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMTimeMakeWithSeconds(seconds: f64, preferred_timescale: i32) -> CMTime;
}

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTPixelTransferSessionCreate(allocator: *const c_void, session_out: *mut *mut c_void) -> i32;
    fn VTPixelTransferSessionTransferImage(session: *mut c_void, source: CVPixelBufferRef, destination: CVPixelBufferRef) -> i32;
    fn VTPixelTransferSessionInvalidate(session: *mut c_void);
}

/// 超过这个像素数（比 1920×1088 多）就不插帧：插一帧的时间会超过两帧的间隔
pub const MAX_PIXELS: u64 = 1920 * 1088;
/// 片源帧率高于这个就不插帧（50 / 60 帧本来就流畅）
pub const MAX_FPS: f32 = 36.0;
/// 帧率 × 播放速度高于这个就不插帧（插帧线程跟不上）
pub const MAX_RATE: f32 = 40.0;
/// 相邻两帧间隔超过这个（秒）就当作不连续，不在中间插
const MAX_GAP: f64 = 0.11;

/// 系统支不支持插帧（macOS 15.4 起有 VTFrameRateConversion）
pub fn supported() -> Result<(), String> {
    let Some(cls) = Class::get("VTFrameRateConversionConfiguration") else {
        return Err("系统太旧，需要 macOS 15.4 以上".into());
    };
    let ok: BOOL = unsafe { msg_send![cls, isSupported] };
    if ok == NO { Err("这台 Mac 不支持 VideoToolbox 插帧".into()) } else { Ok(()) }
}

/// 让 CVPixelBuffer 能在线程之间传（CoreVideo 的缓冲本身是线程安全的）
struct SendBuf(CVPixelBuffer);
unsafe impl Send for SendBuf {}

struct Job {
    epoch: u64,
    pts: f64,
    buf: SendBuf,
}

enum Msg {
    Frame { epoch: u64, pts: f64, buf: SendBuf, ms: f64 },
    Failed(String),
}

/// 插帧线程送回来的结果
pub enum Out {
    /// `pts` 是插出来的帧该显示的时刻（前后两帧的正中间），`ms` 是这一帧的耗时
    Frame { epoch: u64, pts: f64, buf: CVPixelBuffer, ms: f64 },
    /// 出错了，以后不再插帧
    Failed(String),
}

/// 插帧线程的句柄；丢掉它线程就结束
pub struct Interp {
    tx: Sender<Job>,
    rx: Receiver<Msg>,
}

impl Interp {
    pub fn new() -> Result<Interp, String> {
        supported()?;
        let (tx, jobs) = channel::<Job>();
        let (done, rx) = channel::<Msg>();
        std::thread::Builder::new().name("插帧".into()).spawn(move || worker(jobs, done)).map_err(|e| format!("开插帧线程失败：{e}"))?;
        Ok(Interp { tx, rx })
    }

    /// 送一帧原帧。`epoch` 变了表示中间跳转过，新旧两代的帧之间不插
    pub fn push(&self, epoch: u64, pts: f64, buf: &CVPixelBuffer) {
        let _ = self.tx.send(Job { epoch, pts, buf: SendBuf(buf.clone()) });
    }

    /// 取出已经插好的帧（不等待）
    pub fn results(&self) -> impl Iterator<Item = Out> + '_ {
        let it: TryIter<'_, Msg> = self.rx.try_iter();
        it.map(|m| match m {
            Msg::Frame { epoch, pts, buf, ms } => Out::Frame { epoch, pts, buf: buf.0, ms },
            Msg::Failed(e) => Out::Failed(e),
        })
    }
}

fn worker(jobs: Receiver<Job>, done: Sender<Msg>) {
    let mut session: Option<Session> = None;
    // 上一帧（已经转成 RGhA）：代号、时刻、缓冲
    let mut prev: Option<(u64, f64, CVPixelBuffer)> = None;
    while let Ok(first) = jobs.recv() {
        // 落后了就只插最新的一对，前面的只转格式当作「上一帧」
        let mut batch = vec![first];
        batch.extend(jobs.try_iter());
        let last = batch.len() - 1;
        for (i, job) in batch.into_iter().enumerate() {
            let result = autoreleased(|| step(&mut session, &mut prev, job, i == last));
            match result {
                Ok(Some(m)) => {
                    if done.send(m).is_err() {
                        return;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    let _ = done.send(Msg::Failed(e));
                    return;
                }
            }
        }
    }
}

fn autoreleased<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        let pool: Id = msg_send![objc::class!(NSAutoreleasePool), new];
        let r = f();
        let _: () = msg_send![pool, drain];
        r
    }
}

/// 处理一帧原帧：转成 RGhA，和上一帧连续的话在两帧中间插一帧
fn step(session: &mut Option<Session>, prev: &mut Option<(u64, f64, CVPixelBuffer)>, job: Job, interpolate: bool) -> Result<Option<Msg>, String> {
    let src = job.buf.0;
    let (w, h) = (src.get_width(), src.get_height());
    if session.as_ref().is_none_or(|s| (s.w, s.h) != (w, h)) {
        *session = None;
        *prev = None;
        *session = Some(Session::new(w, h)?);
    }
    let s = session.as_mut().unwrap();
    let rgba = s.rgba_in.create_pixel_buffer().map_err(|e| format!("取缓冲失败：{e}"))?;
    copy_color_info(&src, &rgba);
    s.transfer(&src, &rgba)?;
    let pair = match prev.take() {
        Some((g, p, b)) if g == job.epoch && job.pts > p && job.pts - p <= MAX_GAP => Some((p, b)),
        _ => None,
    };
    let msg = match pair {
        Some((p, a)) if interpolate => {
            let t = Instant::now();
            let mid = (p + job.pts) / 2.0;
            let out = s.interpolate((&a, p), (&rgba, job.pts), mid, &src)?;
            Some(Msg::Frame { epoch: job.epoch, pts: mid, buf: SendBuf(out), ms: t.elapsed().as_secs_f64() * 1000.0 })
        }
        _ => None,
    };
    *prev = Some((job.epoch, job.pts, rgba));
    Ok(msg)
}

/// 把色彩信息（YCbCr 矩阵、原色、传递函数）抄到另一个缓冲上，格式转换按它来，
/// 不然 SD 视频（BT.601）转一圈会偏色
fn copy_color_info(from: &CVPixelBuffer, to: &CVPixelBuffer) {
    unsafe { CVBufferPropagateAttachments(from.as_concrete_TypeRef() as _, to.as_concrete_TypeRef() as _) };
}

/// 一个尺寸对应的插帧会话
struct Session {
    w: usize,
    h: usize,
    processor: Id,
    transfer: *mut c_void,
    /// 转成 RGhA 的原帧、插出来的 RGhA 帧、转回 420f 的输出帧
    rgba_in: CVPixelBufferPool,
    rgba_out: CVPixelBufferPool,
    yuv_out: CVPixelBufferPool,
    /// 上一次提交时的「后一帧」时刻：这次的「前一帧」正好是它，就告诉 VideoToolbox 是连续提交，它能复用上次的计算
    last_next: Option<f64>,
}

unsafe fn ns_error(err: Id) -> String {
    if err.is_null() {
        return "未知错误".into();
    }
    unsafe {
        let desc: Id = msg_send![err, localizedDescription];
        let p: *const std::ffi::c_char = msg_send![desc, UTF8String];
        if p.is_null() { "未知错误".into() } else { std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}

/// 用 NSDictionary 形式的像素缓冲属性建缓冲池
unsafe fn pool_from(attrs: Id) -> Result<CVPixelBufferPool, String> {
    if attrs.is_null() {
        return Err("没有缓冲属性".into());
    }
    let dict: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(attrs as CFDictionaryRef) };
    CVPixelBufferPool::new(None, Some(&dict)).map_err(|e| format!("创建缓冲池失败：{e}"))
}

impl Session {
    fn new(w: usize, h: usize) -> Result<Session, String> {
        unsafe {
            let cls = Class::get("VTFrameRateConversionConfiguration").ok_or("系统不支持插帧")?;
            let revision: isize = msg_send![cls, defaultRevision];
            let cfg: Id = msg_send![cls, alloc];
            // 质量优先级 1 = Normal（实测 1080p 约 12 ms，Quality 要 15 ms 以上）
            let cfg: Id = msg_send![cfg, initWithFrameWidth: w as isize frameHeight: h as isize usePrecomputedFlow: NO qualityPrioritization: 1isize revision: revision];
            if cfg.is_null() {
                return Err(format!("不支持 {w}×{h} 的插帧"));
            }
            let src_attrs: Id = msg_send![cfg, sourcePixelBufferAttributes];
            let dst_attrs: Id = msg_send![cfg, destinationPixelBufferAttributes];
            let pools = (|| Ok::<_, String>((pool_from(src_attrs)?, pool_from(dst_attrs)?, crate::superres::output_pool(w as u32, h as u32)?)))();
            let (rgba_in, rgba_out, yuv_out) = match pools {
                Ok(p) => p,
                Err(e) => {
                    let _: () = msg_send![cfg, release];
                    return Err(e);
                }
            };
            let processor: Id = msg_send![Class::get("VTFrameProcessor").ok_or("系统不支持插帧")?, new];
            let mut err: Id = std::ptr::null_mut();
            let ok: BOOL = msg_send![processor, startSessionWithConfiguration: cfg error: &mut err as *mut Id];
            let _: () = msg_send![cfg, release];
            if ok == NO {
                let e = ns_error(err);
                let _: () = msg_send![processor, release];
                return Err(format!("插帧启动失败：{e}"));
            }
            let mut transfer: *mut c_void = std::ptr::null_mut();
            let st = VTPixelTransferSessionCreate(std::ptr::null(), &mut transfer);
            if st != 0 || transfer.is_null() {
                let _: () = msg_send![processor, endSession];
                let _: () = msg_send![processor, release];
                return Err(format!("创建格式转换失败（{st}）"));
            }
            Ok(Session { w, h, processor, transfer, rgba_in, rgba_out, yuv_out, last_next: None })
        }
    }

    /// 格式转换（420f ↔ RGhA），按两边缓冲上的色彩信息转
    fn transfer(&self, from: &CVPixelBuffer, to: &CVPixelBuffer) -> Result<(), String> {
        let st = unsafe { VTPixelTransferSessionTransferImage(self.transfer, from.as_concrete_TypeRef(), to.as_concrete_TypeRef()) };
        if st == 0 { Ok(()) } else { Err(format!("格式转换失败（{st}）")) }
    }

    /// 在 a、b 两帧（RGhA）之间插出 `mid` 时刻的一帧，转回 420f。`like` 是 b 的原帧，色彩信息照它的
    fn interpolate(&mut self, a: (&CVPixelBuffer, f64), b: (&CVPixelBuffer, f64), mid: f64, like: &CVPixelBuffer) -> Result<CVPixelBuffer, String> {
        let dst = self.rgba_out.create_pixel_buffer().map_err(|e| format!("取缓冲失败：{e}"))?;
        unsafe {
            copy_color_info(like, &dst);
            let frame = |buf: &CVPixelBuffer, t: f64| -> Id {
                let f: Id = msg_send![Class::get("VTFrameProcessorFrame").unwrap(), alloc];
                let f: Id = msg_send![f, initWithBuffer: buf.as_concrete_TypeRef() presentationTimeStamp: CMTimeMakeWithSeconds(t, 90000)];
                if f.is_null() { f } else { msg_send![f, autorelease] }
            };
            let (fa, fb, fd) = (frame(a.0, a.1), frame(b.0, b.1), frame(&dst, mid));
            if fa.is_null() || fb.is_null() || fd.is_null() {
                return Err("包装帧失败".into());
            }
            let half: Id = msg_send![objc::class!(NSNumber), numberWithFloat: 0.5f32];
            let phase: Id = msg_send![objc::class!(NSArray), arrayWithObject: half];
            let dsts: Id = msg_send![objc::class!(NSArray), arrayWithObject: fd];
            // 提交方式：2 = 连续（前一帧就是上次的后一帧），1 = 随机（中间断开过）
            let mode: isize = if self.last_next == Some(a.1) { 2 } else { 1 };
            let params: Id = msg_send![Class::get("VTFrameRateConversionParameters").ok_or("系统不支持插帧")?, alloc];
            let params: Id = msg_send![params, initWithSourceFrame: fa nextFrame: fb opticalFlow: std::ptr::null_mut::<Object>() interpolationPhase: phase submissionMode: mode destinationFrames: dsts];
            if params.is_null() {
                return Err("插帧参数无效".into());
            }
            let params: Id = msg_send![params, autorelease];
            let mut err: Id = std::ptr::null_mut();
            let ok: BOOL = msg_send![self.processor, processWithParameters: params error: &mut err as *mut Id];
            if ok == NO {
                self.last_next = None;
                return Err(format!("插帧失败：{}", ns_error(err)));
            }
        }
        self.last_next = Some(b.1);
        let out = self.yuv_out.create_pixel_buffer().map_err(|e| format!("取输出缓冲失败：{e}"))?;
        copy_color_info(like, &out);
        self.transfer(&dst, &out)?;
        Ok(out)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.processor, endSession];
            let _: () = msg_send![self.processor, release];
            VTPixelTransferSessionInvalidate(self.transfer);
            CFRelease(self.transfer as _);
        }
    }
}
