#![allow(unexpected_cfgs)] // objc 0.2 的宏会触发这个警告
//! 插帧（流畅模式）：在相邻两帧正中间补一帧，24 / 25 / 30 帧的视频播出来就是 48 / 50 / 60 帧。
//!
//! 按画面尺寸用两种做法：
//! - 1080p 及以下：VideoToolbox 的 VTFrameRateConversion。画质最好，1080p 插一帧约 12～27 ms。
//! - 1080p 以上到 4K：VideoToolbox 插一帧要 45 ms 以上，连 24 帧的帧间隔（41.7 ms）都赶不上，
//!   改用 MetalFX 插帧（MTLFXFrameInterpolator，macOS 26 起）。它是给游戏设计的，要每个像素的运动向量，
//!   视频没有，就用 VideoToolbox 光流（VTOpticalFlow）在缩小一半的画面上算出来，放大后当运动向量喂进去；
//!   深度给常数。4K 一帧约 25～30 ms，只赶得上 25 帧及以下的视频。画质比 VideoToolbox 差一些：
//!   运动物体露出背景的边缘会有残影（没有真实深度，分不清谁挡住谁）。
//!
//! 共同的部分：
//! - 插帧在单独的线程上做，不卡界面。
//! - 两种做法都只收 'RGhA'（半精度 RGBA），播放器拿到的是 '420f'，所以每帧先用 VTPixelTransferSession
//!   转成 RGhA，插完再转回 420f 交给 gpui 显示。转换前把原帧的色彩信息抄过去，SD 视频（BT.601）也不偏色。
//! - 播放器那边要提前约 0.1 秒拿到下一帧（AVPlayerItemVideoOutput 可以取未来时刻的帧），
//!   插出来的帧才能赶在该显示的时候送到。
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, TryIter, channel};
use std::time::Instant;

use core_foundation::base::{CFRelease, CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::string::CFString;
use core_video::buffer::CVBufferPropagateAttachments;
use core_video::metal_texture_cache::CVMetalTextureCache;
use core_video::pixel_buffer::{CVPixelBuffer, CVPixelBufferRef};
use core_video::pixel_buffer_pool::CVPixelBufferPool;
use foreign_types::{ForeignType, ForeignTypeRef};
use metal::{CommandQueue, CompileOptions, ComputePipelineState, Device, MTLPixelFormat, MTLSize, MTLStorageMode, MTLTextureUsage, Texture, TextureDescriptor};
use objc::runtime::{BOOL, Class, NO, Object, YES};
use objc::{msg_send, sel, sel_impl};

use crate::superres::{owned_texture, pixel_pool};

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

#[link(name = "MetalFX", kind = "framework")]
unsafe extern "C" {}

/// 'RGhA'：半精度 RGBA，两种插帧都只收这个格式
const PIXEL_FORMAT_RGHA: u32 = 0x5247_6841;

/// VideoToolbox 插帧最多处理这么多像素（比 1920×1088 多就交给 MetalFX）
pub const MAX_PIXELS: u64 = 1920 * 1088;
/// MetalFX 插帧最多处理这么多像素（4096×2304，比 4K 稍大）
pub const MAX_PIXELS_4K: u64 = 4096 * 2304;
/// 片源帧率高于这个就不插帧（50 / 60 帧本来就流畅）
pub const MAX_FPS: f32 = 36.0;
/// 1080p 及以下：帧率 × 播放速度高于这个就不插帧（插帧线程跟不上）
pub const MAX_RATE: f32 = 40.0;
/// 4K：帧率 × 播放速度的上限。MetalFX 插一帧约 25～30 ms，只赶得上 25 帧（帧间隔 40 ms）
pub const MAX_RATE_4K: f32 = 26.0;
/// 相邻两帧间隔超过这个（秒）就当作不连续，不在中间插
const MAX_GAP: f64 = 0.11;
/// 光流 → 运动向量的换算系数（乘在「全尺寸 ÷ 光流输入尺寸」上）。光流的单位文档没写，
/// 这个值是用已知运动的测试视频和标准答案比出来的：试了 0～8，4 最接近
const FLOW_TO_MOTION: f32 = 4.0;

/// 用哪种做法插帧
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    VideoToolbox,
    MetalFx,
}

impl Engine {
    pub fn label(self) -> &'static str {
        match self {
            Engine::VideoToolbox => "VideoToolbox",
            Engine::MetalFx => "MetalFX",
        }
    }
}

/// 系统支不支持插帧（macOS 15.4 起有 VTFrameRateConversion）
pub fn supported() -> Result<(), String> {
    let Some(cls) = Class::get("VTFrameRateConversionConfiguration") else {
        return Err("系统太旧，需要 macOS 15.4 以上".into());
    };
    let ok: BOOL = unsafe { msg_send![cls, isSupported] };
    if ok == NO { Err("这台 Mac 不支持 VideoToolbox 插帧".into()) } else { Ok(()) }
}

/// 支不支持 4K 用的 MetalFX 插帧（macOS 26 起，还要光流）。结果只查一次
pub fn metalfx_supported() -> Result<(), String> {
    static CHECKED: OnceLock<Result<(), String>> = OnceLock::new();
    CHECKED
        .get_or_init(|| {
            let fi = Class::get("MTLFXFrameInterpolatorDescriptor").ok_or("系统太旧，4K 插帧需要 macOS 26 以上")?;
            let flow = Class::get("VTOpticalFlowConfiguration").ok_or("系统不支持光流")?;
            let ok: BOOL = unsafe { msg_send![flow, isSupported] };
            if ok == NO {
                return Err("这台 Mac 不支持光流".into());
            }
            let device = Device::system_default().ok_or("没有 Metal 设备")?;
            let ok: BOOL = unsafe { msg_send![fi, supportsDevice: device.as_ptr() as Id] };
            if ok == NO { Err("这台 Mac 不支持 MetalFX 插帧".into()) } else { Ok(()) }
        })
        .clone()
}

/// 这个尺寸、帧率的视频在 `speed` 倍速下用哪种做法插帧；不插时给出原因。
/// `fps` 读不到（0）时只按尺寸判断
pub fn choose(w: usize, h: usize, fps: f32, speed: f32) -> Result<Engine, String> {
    if fps > MAX_FPS {
        return Err(format!("片源已经是 {fps:.0} 帧"));
    }
    let px = (w * h) as u64;
    if px <= MAX_PIXELS {
        if fps * speed > MAX_RATE {
            return Err(format!("{speed}× 速度时不插帧"));
        }
        return Ok(Engine::VideoToolbox);
    }
    if px > MAX_PIXELS_4K {
        return Err("片源超过 4K".into());
    }
    metalfx_supported().map_err(|e| format!("片源超过 1080p，{e}"))?;
    if fps * speed > MAX_RATE_4K {
        return Err(if speed > 1.0 {
            format!("4K 视频 {speed}× 速度时不插帧")
        } else {
            format!("4K 只给 25 帧及以下的视频插帧，这个是 {fps:.0} 帧")
        });
    }
    Ok(Engine::MetalFx)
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

    /// 送一帧原帧（尺寸要先用 `choose` 判断过）。`epoch` 变了表示中间跳转过，新旧两代的帧之间不插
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

/// 一帧原帧转好格式后的样子：全尺寸 RGhA，MetalFX 还要一份缩小一半的（算光流用）
struct Prepared {
    rgba: CVPixelBuffer,
    small: Option<CVPixelBuffer>,
}

fn worker(jobs: Receiver<Job>, done: Sender<Msg>) {
    let mut session: Option<Session> = None;
    // 上一帧：代号、时刻、转好格式的缓冲
    let mut prev: Option<(u64, f64, Prepared)> = None;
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

/// 处理一帧原帧：转好格式，和上一帧连续的话在两帧中间插一帧
fn step(session: &mut Option<Session>, prev: &mut Option<(u64, f64, Prepared)>, job: Job, interpolate: bool) -> Result<Option<Msg>, String> {
    let src = job.buf.0;
    let (w, h) = (src.get_width(), src.get_height());
    if session.as_ref().is_none_or(|s| s.size() != (w, h)) {
        *session = None;
        *prev = None;
        *session = Some(Session::new(w, h)?);
    }
    let s = session.as_mut().unwrap();
    let cur = s.prepare(&src)?;
    let pair = match prev.take() {
        Some((g, p, b)) if g == job.epoch && job.pts > p && job.pts - p <= MAX_GAP => Some((p, b)),
        _ => None,
    };
    let msg = match pair {
        Some((p, a)) if interpolate => {
            let t = Instant::now();
            let mid = (p + job.pts) / 2.0;
            let out = s.interpolate((&a, p), (&cur, job.pts), mid, &src)?;
            Some(Msg::Frame { epoch: job.epoch, pts: mid, buf: SendBuf(out), ms: t.elapsed().as_secs_f64() * 1000.0 })
        }
        _ => None,
    };
    *prev = Some((job.epoch, job.pts, cur));
    Ok(msg)
}

/// 把色彩信息（YCbCr 矩阵、原色、传递函数）抄到另一个缓冲上，格式转换按它来，
/// 不然 SD 视频（BT.601）转一圈会偏色
fn copy_color_info(from: &CVPixelBuffer, to: &CVPixelBuffer) {
    unsafe { CVBufferPropagateAttachments(from.as_concrete_TypeRef() as _, to.as_concrete_TypeRef() as _) };
}

fn take(pool: &CVPixelBufferPool) -> Result<CVPixelBuffer, String> {
    pool.create_pixel_buffer().map_err(|e| format!("取缓冲失败：{e}"))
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

/// 包一帧给 VTFrameProcessor 用（autorelease）
unsafe fn vt_frame(buf: &CVPixelBuffer, t: f64) -> Result<Id, String> {
    unsafe {
        let f: Id = msg_send![Class::get("VTFrameProcessorFrame").ok_or("系统不支持插帧")?, alloc];
        let f: Id = msg_send![f, initWithBuffer: buf.as_concrete_TypeRef() presentationTimeStamp: CMTimeMakeWithSeconds(t, 90000)];
        if f.is_null() { Err("包装帧失败".into()) } else { Ok(msg_send![f, autorelease]) }
    }
}

/// 用配置启动一个 VTFrameProcessor（配置用完就释放）
unsafe fn start_processor(cfg: Id) -> Result<Id, String> {
    unsafe {
        let processor: Id = msg_send![Class::get("VTFrameProcessor").ok_or("系统不支持插帧")?, new];
        let mut err: Id = std::ptr::null_mut();
        let ok: BOOL = msg_send![processor, startSessionWithConfiguration: cfg error: &mut err as *mut Id];
        if ok == NO {
            let e = ns_error(err);
            let _: () = msg_send![processor, release];
            return Err(format!("启动失败：{e}"));
        }
        Ok(processor)
    }
}

unsafe fn end_processor(processor: Id) {
    unsafe {
        let _: () = msg_send![processor, endSession];
        let _: () = msg_send![processor, release];
    }
}

unsafe fn process(processor: Id, params: Id) -> Result<(), String> {
    unsafe {
        let mut err: Id = std::ptr::null_mut();
        let ok: BOOL = msg_send![processor, processWithParameters: params error: &mut err as *mut Id];
        if ok == NO { Err(ns_error(err)) } else { Ok(()) }
    }
}

/// 像素格式转换（420f ↔ RGhA，也能顺便缩放），按两边缓冲上的色彩信息转
struct Transfer(*mut c_void);

impl Transfer {
    fn new() -> Result<Transfer, String> {
        let mut t: *mut c_void = std::ptr::null_mut();
        let st = unsafe { VTPixelTransferSessionCreate(std::ptr::null(), &mut t) };
        if st != 0 || t.is_null() { Err(format!("创建格式转换失败（{st}）")) } else { Ok(Transfer(t)) }
    }

    fn run(&self, from: &CVPixelBuffer, to: &CVPixelBuffer) -> Result<(), String> {
        let st = unsafe { VTPixelTransferSessionTransferImage(self.0, from.as_concrete_TypeRef(), to.as_concrete_TypeRef()) };
        if st == 0 { Ok(()) } else { Err(format!("格式转换失败（{st}）")) }
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        unsafe {
            VTPixelTransferSessionInvalidate(self.0);
            CFRelease(self.0 as _);
        }
    }
}

/// 一个尺寸对应的插帧会话
enum Session {
    Vt(VtSession),
    Mfx(MfxSession),
}

impl Session {
    fn new(w: usize, h: usize) -> Result<Session, String> {
        if (w * h) as u64 <= MAX_PIXELS {
            VtSession::new(w, h).map(Session::Vt).map_err(|e| format!("VideoToolbox 插帧{e}"))
        } else {
            MfxSession::new(w, h).map(Session::Mfx).map_err(|e| format!("MetalFX 插帧{e}"))
        }
    }

    fn size(&self) -> (usize, usize) {
        match self {
            Session::Vt(s) => (s.w, s.h),
            Session::Mfx(s) => (s.w, s.h),
        }
    }

    fn prepare(&mut self, src: &CVPixelBuffer) -> Result<Prepared, String> {
        match self {
            Session::Vt(s) => s.prepare(src),
            Session::Mfx(s) => s.prepare(src),
        }
    }

    /// 在 a、b 两帧之间插出 `mid` 时刻的一帧，转回 420f。`like` 是 b 的原帧，色彩信息照它的
    fn interpolate(&mut self, a: (&Prepared, f64), b: (&Prepared, f64), mid: f64, like: &CVPixelBuffer) -> Result<CVPixelBuffer, String> {
        match self {
            Session::Vt(s) => s.interpolate(a, b, mid, like),
            Session::Mfx(s) => s.interpolate(a, b, mid, like),
        }
    }
}

// ------------------------------------------------------------------ VideoToolbox（1080p 及以下）

struct VtSession {
    w: usize,
    h: usize,
    processor: Id,
    transfer: Transfer,
    /// 转成 RGhA 的原帧、插出来的 RGhA 帧、转回 420f 的输出帧
    rgba_in: CVPixelBufferPool,
    rgba_out: CVPixelBufferPool,
    yuv_out: CVPixelBufferPool,
    /// 上一次提交时的「后一帧」时刻：这次的「前一帧」正好是它，就告诉 VideoToolbox 是连续提交，它能复用上次的计算
    last_next: Option<f64>,
}

impl VtSession {
    fn new(w: usize, h: usize) -> Result<VtSession, String> {
        unsafe {
            let cls = Class::get("VTFrameRateConversionConfiguration").ok_or("：系统不支持")?;
            let revision: isize = msg_send![cls, defaultRevision];
            let cfg: Id = msg_send![cls, alloc];
            // 质量优先级 1 = Normal（实测 1080p 约 12 ms，Quality 要 15 ms 以上）
            let cfg: Id = msg_send![cfg, initWithFrameWidth: w as isize frameHeight: h as isize usePrecomputedFlow: NO qualityPrioritization: 1isize revision: revision];
            if cfg.is_null() {
                return Err(format!("不支持 {w}×{h}"));
            }
            let src_attrs: Id = msg_send![cfg, sourcePixelBufferAttributes];
            let dst_attrs: Id = msg_send![cfg, destinationPixelBufferAttributes];
            let pools = (|| Ok::<_, String>((pool_from(src_attrs)?, pool_from(dst_attrs)?, crate::superres::output_pool(w as u32, h as u32)?)))();
            let started = pools.and_then(|p| start_processor(cfg).map(|proc_| (p, proc_)));
            let _: () = msg_send![cfg, release];
            let ((rgba_in, rgba_out, yuv_out), processor) = started.map_err(|e| format!("：{e}"))?;
            let transfer = match Transfer::new() {
                Ok(t) => t,
                Err(e) => {
                    end_processor(processor);
                    return Err(format!("：{e}"));
                }
            };
            Ok(VtSession { w, h, processor, transfer, rgba_in, rgba_out, yuv_out, last_next: None })
        }
    }

    fn prepare(&mut self, src: &CVPixelBuffer) -> Result<Prepared, String> {
        let rgba = take(&self.rgba_in)?;
        copy_color_info(src, &rgba);
        self.transfer.run(src, &rgba)?;
        Ok(Prepared { rgba, small: None })
    }

    fn interpolate(&mut self, a: (&Prepared, f64), b: (&Prepared, f64), mid: f64, like: &CVPixelBuffer) -> Result<CVPixelBuffer, String> {
        let dst = take(&self.rgba_out)?;
        copy_color_info(like, &dst);
        unsafe {
            let (fa, fb, fd) = (vt_frame(&a.0.rgba, a.1)?, vt_frame(&b.0.rgba, b.1)?, vt_frame(&dst, mid)?);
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
            if let Err(e) = process(self.processor, params) {
                self.last_next = None;
                return Err(format!("插帧失败：{e}"));
            }
        }
        self.last_next = Some(b.1);
        let out = take(&self.yuv_out)?;
        copy_color_info(like, &out);
        self.transfer.run(&dst, &out)?;
        Ok(out)
    }
}

impl Drop for VtSession {
    fn drop(&mut self) {
        unsafe { end_processor(self.processor) };
    }
}

// ------------------------------------------------------------------ MetalFX（1080p 以上到 4K）

const MFX_SHADERS: &str = r#"
#include <metal_stdlib>
using namespace metal;

// 光流（低分辨率，双通道半精度）→ 全尺寸运动向量（像素）
kernel void flow_to_motion(texture2d<float, access::sample> flow [[texture(0)]],
                           texture2d<float, access::write> motion [[texture(1)]],
                           constant float2 &scale [[buffer(0)]],
                           uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= motion.get_width() || gid.y >= motion.get_height()) return;
    constexpr sampler s(coord::normalized, filter::linear, address::clamp_to_edge);
    float2 uv = (float2(gid) + 0.5) / float2(motion.get_width(), motion.get_height());
    motion.write(float4(flow.sample(s, uv).xy * scale, 0, 0), gid);
}

// 填常数（深度图）
kernel void fill(texture2d<float, access::write> out [[texture(0)]],
                 constant float &value [[buffer(0)]],
                 uint2 gid [[thread_position_in_grid]]) {
    if (gid.x < out.get_width() && gid.y < out.get_height()) out.write(float4(value), gid);
}
"#;

struct MfxSession {
    w: usize,
    h: usize,
    /// 光流（VTFrameProcessor + VTOpticalFlowConfiguration），在缩小一半的画面上算
    flow: Id,
    /// MTLFXFrameInterpolator
    fi: Id,
    device: Device,
    queue: CommandQueue,
    cache: CVMetalTextureCache,
    to_motion: ComputePipelineState,
    motion: Texture,
    depth: Texture,
    /// 光流 → 运动向量的系数
    motion_scale: [f32; 2],
    transfer: Transfer,
    /// 全尺寸 RGhA（原帧和插出来的帧都用）、缩小一半的 RGhA、光流输出、转回 420f 的输出帧
    rgba: CVPixelBufferPool,
    small: CVPixelBufferPool,
    flows: CVPixelBufferPool,
    yuv_out: CVPixelBufferPool,
    last_next: Option<f64>,
}

impl MfxSession {
    fn new(w: usize, h: usize) -> Result<MfxSession, String> {
        metalfx_supported().map_err(|e| format!("：{e}"))?;
        let device = Device::system_default().ok_or("：没有 Metal 设备")?;
        // 光流在缩小一半的画面上算：光流本来就只输出 1/8 分辨率，缩小后画质几乎不变，4K 时快将近一倍
        let (sw, sh) = ((w / 2) & !1, (h / 2) & !1);
        let (flow, small, flows) = unsafe {
            let cls = Class::get("VTOpticalFlowConfiguration").ok_or("：系统不支持光流")?;
            let revision: isize = msg_send![cls, defaultRevision];
            let cfg: Id = msg_send![cls, alloc];
            let cfg: Id = msg_send![cfg, initWithFrameWidth: sw as isize frameHeight: sh as isize qualityPrioritization: 1isize revision: revision];
            if cfg.is_null() {
                return Err(format!("：光流不支持 {sw}×{sh}"));
            }
            let src_attrs: Id = msg_send![cfg, sourcePixelBufferAttributes];
            let dst_attrs: Id = msg_send![cfg, destinationPixelBufferAttributes];
            let pools = (|| Ok::<_, String>((pool_from(src_attrs)?, pool_from(dst_attrs)?)))();
            let started = pools.and_then(|p| start_processor(cfg).map(|f| (f, p)));
            let _: () = msg_send![cfg, release];
            let (flow, (small, flows)) = started.map_err(|e| format!("：光流{e}"))?;
            (flow, small, flows)
        };
        // 下面任何一步失败都要先关掉光流
        let rest = (|| -> Result<_, String> {
            let lib = device.new_library_with_source(MFX_SHADERS, &CompileOptions::new())?;
            let f_motion = lib.get_function("flow_to_motion", None)?;
            let f_fill = lib.get_function("fill", None)?;
            let to_motion = device.new_compute_pipeline_state_with_function(&f_motion)?;
            let fill = device.new_compute_pipeline_state_with_function(&f_fill)?;
            let private_tex = |fmt| {
                let d = TextureDescriptor::new();
                d.set_pixel_format(fmt);
                d.set_width(w as u64);
                d.set_height(h as u64);
                d.set_usage(MTLTextureUsage::ShaderRead | MTLTextureUsage::ShaderWrite);
                d.set_storage_mode(MTLStorageMode::Private);
                device.new_texture(&d)
            };
            let motion = private_tex(MTLPixelFormat::RG16Float);
            let depth = private_tex(MTLPixelFormat::R32Float);
            let queue = device.new_command_queue();
            // 深度给常数：视频没有深度（实测 0、0.5、1 结果几乎一样）
            let cb = queue.new_command_buffer();
            let enc = cb.new_compute_command_encoder();
            enc.set_compute_pipeline_state(&fill);
            enc.set_texture(0, Some(&depth));
            let half = 0.5f32;
            enc.set_bytes(0, 4, &half as *const f32 as *const c_void);
            enc.dispatch_threads(MTLSize::new(w as u64, h as u64, 1), MTLSize::new(16, 16, 1));
            enc.end_encoding();
            cb.commit();
            cb.wait_until_completed();
            let fi = unsafe {
                let d: Id = msg_send![Class::get("MTLFXFrameInterpolatorDescriptor").ok_or("系统不支持 MetalFX 插帧")?, new];
                let _: () = msg_send![d, setColorTextureFormat: MTLPixelFormat::RGBA16Float];
                let _: () = msg_send![d, setOutputTextureFormat: MTLPixelFormat::RGBA16Float];
                let _: () = msg_send![d, setDepthTextureFormat: MTLPixelFormat::R32Float];
                let _: () = msg_send![d, setMotionTextureFormat: MTLPixelFormat::RG16Float];
                let _: () = msg_send![d, setInputWidth: w];
                let _: () = msg_send![d, setInputHeight: h];
                let _: () = msg_send![d, setOutputWidth: w];
                let _: () = msg_send![d, setOutputHeight: h];
                let fi: Id = msg_send![d, newFrameInterpolatorWithDevice: device.as_ptr() as Id];
                let _: () = msg_send![d, release];
                if fi.is_null() {
                    return Err(format!("不支持 {w}×{h}"));
                }
                fi
            };
            let guard = ReleaseOnDrop(fi);
            let cache = CVMetalTextureCache::new(None, device.clone(), None).map_err(|e| format!("CVMetalTextureCache 失败：{e}"))?;
            let rgba = pixel_pool(PIXEL_FORMAT_RGHA, w as u32, h as u32)?;
            let yuv_out = crate::superres::output_pool(w as u32, h as u32)?;
            let transfer = Transfer::new()?;
            std::mem::forget(guard);
            Ok((fi, queue, cache, to_motion, motion, depth, transfer, rgba, yuv_out))
        })();
        let (fi, queue, cache, to_motion, motion, depth, transfer, rgba, yuv_out) = match rest {
            Ok(r) => r,
            Err(e) => {
                unsafe { end_processor(flow) };
                return Err(format!("：{e}"));
            }
        };
        let k = FLOW_TO_MOTION;
        let motion_scale = [k * w as f32 / sw as f32, k * h as f32 / sh as f32];
        Ok(MfxSession { w, h, flow, fi, device, queue, cache, to_motion, motion, depth, motion_scale, transfer, rgba, small, flows, yuv_out, last_next: None })
    }

    fn prepare(&mut self, src: &CVPixelBuffer) -> Result<Prepared, String> {
        let rgba = take(&self.rgba)?;
        copy_color_info(src, &rgba);
        self.transfer.run(src, &rgba)?;
        let small = take(&self.small)?;
        copy_color_info(src, &small);
        self.transfer.run(src, &small)?;
        Ok(Prepared { rgba, small: Some(small) })
    }

    /// RGhA / 光流缓冲 → Metal 纹理
    fn texture(&self, buf: &CVPixelBuffer, fmt: MTLPixelFormat) -> Result<Texture, String> {
        let cv = self
            .cache
            .create_texture_from_image(buf.as_concrete_TypeRef(), None, fmt, buf.get_width(), buf.get_height(), 0)
            .map_err(|e| format!("取纹理失败：{e}"))?;
        owned_texture(&cv)
    }

    /// MetalFX 总是插在正中间，`_mid` 用不上
    fn interpolate(&mut self, a: (&Prepared, f64), b: (&Prepared, f64), _mid: f64, like: &CVPixelBuffer) -> Result<CVPixelBuffer, String> {
        let (Some(sa), Some(sb)) = (&a.0.small, &b.0.small) else { return Err("缺少缩小的帧".into()) };
        let sequential = self.last_next == Some(a.1);
        self.last_next = None;
        // 1. 光流：后一帧每个像素指回前一帧的位置（反向光流），正是 MetalFX 要的运动向量方向
        let (fwd, bwd) = (take(&self.flows)?, take(&self.flows)?);
        unsafe {
            let of: Id = msg_send![Class::get("VTFrameProcessorOpticalFlow").ok_or("系统不支持光流")?, alloc];
            let of: Id = msg_send![of, initWithForwardFlow: fwd.as_concrete_TypeRef() backwardFlow: bwd.as_concrete_TypeRef()];
            if of.is_null() {
                return Err("光流缓冲无效".into());
            }
            let of: Id = msg_send![of, autorelease];
            let mode: isize = if sequential { 2 } else { 1 };
            let params: Id = msg_send![Class::get("VTOpticalFlowParameters").ok_or("系统不支持光流")?, alloc];
            let params: Id = msg_send![params, initWithSourceFrame: vt_frame(sa, a.1)? nextFrame: vt_frame(sb, b.1)? submissionMode: mode destinationOpticalFlow: of];
            if params.is_null() {
                return Err("光流参数无效".into());
            }
            let params: Id = msg_send![params, autorelease];
            process(self.flow, params).map_err(|e| format!("光流失败：{e}"))?;
        }
        // 2. 放大成运动向量，3. MetalFX 插帧，一个命令缓冲区里做完
        let out = take(&self.rgba)?;
        copy_color_info(like, &out);
        let flow_tex = self.texture(&bwd, MTLPixelFormat::RG16Float)?;
        let (prev_tex, cur_tex, out_tex) = (
            self.texture(&a.0.rgba, MTLPixelFormat::RGBA16Float)?,
            self.texture(&b.0.rgba, MTLPixelFormat::RGBA16Float)?,
            self.texture(&out, MTLPixelFormat::RGBA16Float)?,
        );
        let cb = self.queue.new_command_buffer();
        let enc = cb.new_compute_command_encoder();
        enc.set_compute_pipeline_state(&self.to_motion);
        enc.set_texture(0, Some(&flow_tex));
        enc.set_texture(1, Some(&self.motion));
        enc.set_bytes(0, 8, self.motion_scale.as_ptr() as *const c_void);
        enc.dispatch_threads(MTLSize::new(self.w as u64, self.h as u64, 1), MTLSize::new(16, 16, 1));
        enc.end_encoding();
        let tex = |t: &Texture| t.as_ptr() as Id;
        unsafe {
            let fi = self.fi;
            let _: () = msg_send![fi, setColorTexture: tex(&cur_tex)];
            let _: () = msg_send![fi, setPrevColorTexture: tex(&prev_tex)];
            let _: () = msg_send![fi, setDepthTexture: tex(&self.depth)];
            let _: () = msg_send![fi, setMotionTexture: tex(&self.motion)];
            let _: () = msg_send![fi, setOutputTexture: tex(&out_tex)];
            // 运动向量已经是像素单位
            let _: () = msg_send![fi, setMotionVectorScaleX: 1.0f32];
            let _: () = msg_send![fi, setMotionVectorScaleY: 1.0f32];
            let _: () = msg_send![fi, setDeltaTime: (b.1 - a.1) as f32];
            // 相机参数是游戏用的，视频没有，给一组普通的值
            let _: () = msg_send![fi, setNearPlane: 0.1f32];
            let _: () = msg_send![fi, setFarPlane: 100.0f32];
            let _: () = msg_send![fi, setFieldOfView: 60.0f32];
            let _: () = msg_send![fi, setAspectRatio: self.w as f32 / self.h as f32];
            let _: () = msg_send![fi, setJitterOffsetX: 0.0f32];
            let _: () = msg_send![fi, setJitterOffsetY: 0.0f32];
            let _: () = msg_send![fi, setDepthReversed: NO];
            let _: () = msg_send![fi, setShouldResetHistory: if sequential { NO } else { YES }];
            let _: () = msg_send![fi, encodeToCommandBuffer: cb.as_ptr() as Id];
        }
        cb.commit();
        cb.wait_until_completed();
        unsafe {
            // 不再占着这几帧的纹理，缓冲池才能回收
            let nil = std::ptr::null_mut::<Object>();
            let _: () = msg_send![self.fi, setColorTexture: nil];
            let _: () = msg_send![self.fi, setPrevColorTexture: nil];
            let _: () = msg_send![self.fi, setOutputTexture: nil];
            let status: u64 = msg_send![cb.as_ptr() as Id, status];
            // MTLCommandBufferStatusError = 5
            if status == 5 {
                return Err("MetalFX 插帧在 GPU 上出错".into());
            }
        }
        self.last_next = Some(b.1);
        let yuv = take(&self.yuv_out)?;
        copy_color_info(like, &yuv);
        self.transfer.run(&out, &yuv)?;
        Ok(yuv)
    }
}

impl Drop for MfxSession {
    fn drop(&mut self) {
        unsafe {
            end_processor(self.flow);
            let _: () = msg_send![self.fi, release];
        }
        let _ = &self.device;
    }
}

/// 创建过程中途失败时释放已经建好的 Objective-C 对象
struct ReleaseOnDrop(Id);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.0, release];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_engine() {
        assert_eq!(choose(1920, 1080, 30.0, 1.0), Ok(Engine::VideoToolbox));
        assert_eq!(choose(1280, 720, 24.0, 1.5), Ok(Engine::VideoToolbox));
        // 尺寸未知（还没拿到第一帧）时只看帧率
        assert_eq!(choose(0, 0, 24.0, 1.0), Ok(Engine::VideoToolbox));
        assert!(choose(1920, 1080, 60.0, 1.0).unwrap_err().contains("60 帧"));
        assert!(choose(1920, 1080, 24.0, 2.0).unwrap_err().contains("2× 速度"));
        assert!(choose(7680, 4320, 24.0, 1.0).unwrap_err().contains("超过 4K"));
        if metalfx_supported().is_ok() {
            assert_eq!(choose(3840, 2160, 24.0, 1.0), Ok(Engine::MetalFx));
            assert_eq!(choose(3840, 2160, 25.0, 1.0), Ok(Engine::MetalFx));
            assert_eq!(choose(2560, 1440, 23.976, 1.0), Ok(Engine::MetalFx));
            assert!(choose(3840, 2160, 30.0, 1.0).unwrap_err().contains("25 帧及以下"));
            assert!(choose(3840, 2160, 24.0, 1.25).unwrap_err().contains("1.25× 速度"));
        } else {
            assert!(choose(3840, 2160, 24.0, 1.0).unwrap_err().contains("超过 1080p"));
        }
    }
}
