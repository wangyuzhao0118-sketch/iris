#![allow(unexpected_cfgs)] // objc 0.2 的宏会触发这个警告
//! 超分（视频和图片）：用 MetalFX 空间放大（MTLFXSpatialScaler）把画面放大到屏幕上实际显示的像素尺寸。
//!
//! gpui 的 surface 只能显示 '420f'（YUV 双平面）格式，而 MetalFX 处理的是 RGB，所以每帧走三步：
//! 1. 计算着色器把 420f 转成 RGB（和 gpui 显示视频时用同一个 BT.601 全范围矩阵，开关超分颜色不变）
//! 2. MetalFX 空间放大
//! 3. 计算着色器把结果转回 420f，写进 IOSurface 支持的 CVPixelBuffer，交给 gpui 显示
//!
//! 三步在一个命令缓冲区里提交，在 M6 上 720p → 1440p 约 1 ms。
use std::ffi::c_void;

use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_video::metal_texture::{CVMetalTexture, CVMetalTextureGetTexture};
use core_video::metal_texture_cache::CVMetalTextureCache;
use core_video::pixel_buffer::{
    CVPixelBuffer, kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey, kCVPixelBufferMetalCompatibilityKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
};
use core_video::pixel_buffer_io_surface::CVPixelBufferGetIOSurface;
use core_video::pixel_buffer_pool::CVPixelBufferPool;
use foreign_types::{ForeignType, ForeignTypeRef};
use metal::{
    CommandQueue, CompileOptions, ComputePipelineState, Device, MTLPixelFormat, MTLSize, MTLStorageMode, MTLTextureUsage, Texture,
    TextureDescriptor, TextureRef,
};
use objc::runtime::{BOOL, NO, Object};
use objc::{class, msg_send, sel, sel_impl};

type Id = *mut Object;

#[link(name = "MetalFX", kind = "framework")]
unsafe extern "C" {}

/// gpui 的 surface 只接受这种像素格式（'420f'）
const PIXEL_FORMAT_420F: u32 = 0x3432_3066;
/// 放大倍数在这个范围内才做：太小没意义，太大 MetalFX 也补不出细节
pub const MIN_SCALE: f64 = 1.15;
pub const MAX_SCALE: f64 = 3.0;

const SHADERS: &str = r#"
#include <metal_stdlib>
using namespace metal;

// 和 gpui 的 surface_fragment 一样：BT.601 全范围
static float3 ycbcr_to_rgb(float y, float2 c) {
    c -= 0.5;
    return float3(y + 1.4020 * c.y, y - 0.3441 * c.x - 0.7141 * c.y, y + 1.7720 * c.x);
}

// 420f 的 Y / CbCr 两个平面 → RGB；输出尺寸可以和输入不同（线性采样，就是 gpui 本来的显示方式）
kernel void to_rgb(texture2d<float, access::sample> y_tex [[texture(0)]],
                   texture2d<float, access::sample> c_tex [[texture(1)]],
                   texture2d<float, access::write> out [[texture(2)]],
                   uint2 gid [[thread_position_in_grid]]) {
    uint w = out.get_width(), h = out.get_height();
    if (gid.x >= w || gid.y >= h) return;
    constexpr sampler s(coord::normalized, filter::linear, address::clamp_to_edge);
    float2 uv = (float2(gid) + 0.5) / float2(w, h);
    float3 rgb = ycbcr_to_rgb(y_tex.sample(s, uv).r, c_tex.sample(s, uv).rg);
    out.write(float4(saturate(rgb), 1.0), gid);
}

// RGB → 420f：每个线程处理 2×2 个像素，写 4 个 Y 和 1 个平均后的 CbCr
kernel void to_yuv(texture2d<float, access::read> rgb [[texture(0)]],
                   texture2d<float, access::write> y_tex [[texture(1)]],
                   texture2d<float, access::write> c_tex [[texture(2)]],
                   uint2 gid [[thread_position_in_grid]]) {
    if (gid.x >= c_tex.get_width() || gid.y >= c_tex.get_height()) return;
    uint2 size = uint2(rgb.get_width(), rgb.get_height());
    float2 c = 0.0;
    for (uint dy = 0; dy < 2; dy++) {
        for (uint dx = 0; dx < 2; dx++) {
            uint2 p = min(gid * 2 + uint2(dx, dy), size - 1);
            float3 v = rgb.read(p).rgb;
            float y = dot(v, float3(0.299, 0.587, 0.114));
            y_tex.write(float4(y, 0, 0, 0), p);
            c += float2((v.b - y) / 1.7720, (v.r - y) / 1.4020);
        }
    }
    c_tex.write(float4(c * 0.25 + 0.5, 0, 0), gid);
}
"#;

/// 一组固定尺寸的资源：输入尺寸或输出尺寸变了就重建
struct Stage {
    key: (u32, u32, u32, u32),
    /// MTLFXSpatialScaler（自己持有一次引用）
    scaler: Id,
    color: Texture,
    output: Texture,
    pool: CVPixelBufferPool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.scaler, release];
        }
    }
}

pub struct SuperRes {
    device: Device,
    queue: CommandQueue,
    to_rgb: ComputePipelineState,
    to_yuv: ComputePipelineState,
    cache: CVMetalTextureCache,
    stage: Option<Stage>,
    /// 最近一帧的 GPU 耗时（毫秒）
    pub last_gpu_ms: f64,
}

fn tex_desc(format: MTLPixelFormat, w: u32, h: u32, usage: MTLTextureUsage, storage: MTLStorageMode) -> TextureDescriptor {
    let d = TextureDescriptor::new();
    d.set_pixel_format(format);
    d.set_width(w as u64);
    d.set_height(h as u64);
    d.set_usage(usage);
    d.set_storage_mode(storage);
    d
}

fn groups(p: &ComputePipelineState) -> MTLSize {
    let w = p.thread_execution_width();
    MTLSize::new(w, (p.max_total_threads_per_threadgroup() / w).max(1), 1)
}

/// 按「放进 avail 的最大尺寸」算超分输出尺寸；不值得放大时返回 None。结果取偶数（420 的色度是半尺寸）
pub fn target_size(src: (u32, u32), avail: (u32, u32)) -> Option<(u32, u32)> {
    let (w, h) = (src.0 as f64, src.1 as f64);
    if w < 2.0 || h < 2.0 {
        return None;
    }
    let scale = (avail.0 as f64 / w).min(avail.1 as f64 / h);
    if scale < MIN_SCALE {
        return None;
    }
    let scale = scale.min(MAX_SCALE);
    let even = |v: f64| ((v / 2.0).floor() as u32 * 2).max(2);
    Some((even(w * scale), even(h * scale)))
}

impl SuperRes {
    /// 设备不支持 MetalFX 空间放大时返回 None
    pub fn new() -> Result<SuperRes, String> {
        let device = Device::system_default().ok_or("没有 Metal 设备")?;
        let supported: BOOL = unsafe { msg_send![class!(MTLFXSpatialScalerDescriptor), supportsDevice: device.as_ptr() as Id] };
        if supported == NO {
            return Err("这台设备不支持 MetalFX 空间放大".into());
        }
        let lib = device.new_library_with_source(SHADERS, &CompileOptions::new())?;
        let f_rgb = lib.get_function("to_rgb", None)?;
        let f_yuv = lib.get_function("to_yuv", None)?;
        let to_rgb = device.new_compute_pipeline_state_with_function(&f_rgb)?;
        let to_yuv = device.new_compute_pipeline_state_with_function(&f_yuv)?;
        let cache = CVMetalTextureCache::new(None, device.clone(), None).map_err(|e| format!("CVMetalTextureCache 失败：{e}"))?;
        Ok(SuperRes { queue: device.new_command_queue(), device, to_rgb, to_yuv, cache, stage: None, last_gpu_ms: 0.0 })
    }

    fn stage(&mut self, iw: u32, ih: u32, ow: u32, oh: u32) -> Result<&Stage, String> {
        let key = (iw, ih, ow, oh);
        if self.stage.as_ref().is_none_or(|s| s.key != key) {
            self.stage = None;
            unsafe {
                let desc: Id = msg_send![class!(MTLFXSpatialScalerDescriptor), new];
                let _: () = msg_send![desc, setInputWidth: iw as usize];
                let _: () = msg_send![desc, setInputHeight: ih as usize];
                let _: () = msg_send![desc, setOutputWidth: ow as usize];
                let _: () = msg_send![desc, setOutputHeight: oh as usize];
                let _: () = msg_send![desc, setColorTextureFormat: MTLPixelFormat::BGRA8Unorm];
                let _: () = msg_send![desc, setOutputTextureFormat: MTLPixelFormat::BGRA8Unorm];
                // 0 = Perceptual：输入是带 gamma 的普通视频画面
                let _: () = msg_send![desc, setColorProcessingMode: 0isize];
                let scaler: Id = msg_send![desc, newSpatialScalerWithDevice: self.device.as_ptr() as Id];
                let _: () = msg_send![desc, release];
                if scaler.is_null() {
                    return Err(format!("创建 MetalFX 放大器失败（{iw}×{ih} → {ow}×{oh}）"));
                }
                let cu: u64 = msg_send![scaler, colorTextureUsage];
                let ou: u64 = msg_send![scaler, outputTextureUsage];
                let color = self.device.new_texture(&tex_desc(
                    MTLPixelFormat::BGRA8Unorm,
                    iw,
                    ih,
                    MTLTextureUsage::from_bits_truncate(cu) | MTLTextureUsage::ShaderWrite,
                    MTLStorageMode::Private,
                ));
                let output = self.device.new_texture(&tex_desc(
                    MTLPixelFormat::BGRA8Unorm,
                    ow,
                    oh,
                    MTLTextureUsage::from_bits_truncate(ou) | MTLTextureUsage::ShaderRead,
                    MTLStorageMode::Private,
                ));
                let _: () = msg_send![scaler, setColorTexture: color.as_ptr() as Id];
                let _: () = msg_send![scaler, setOutputTexture: output.as_ptr() as Id];
                let _: () = msg_send![scaler, setInputContentWidth: iw as usize];
                let _: () = msg_send![scaler, setInputContentHeight: ih as usize];
                let pool = output_pool(ow, oh)?;
                self.stage = Some(Stage { key, scaler, color, output, pool });
            }
        }
        Ok(self.stage.as_ref().unwrap())
    }

    /// 输入帧的两个平面（Y 和 CbCr）作为 Metal 纹理；返回值要活到 GPU 用完
    fn input_planes(&self, input: &CVPixelBuffer) -> Result<(Texture, Texture), String> {
        let (y, c) = self.input_cv_planes(input)?;
        Ok((owned_texture(&y)?, owned_texture(&c)?))
    }

    fn input_cv_planes(&self, input: &CVPixelBuffer) -> Result<(CVMetalTexture, CVMetalTexture), String> {
        let plane = |i: usize, fmt| {
            self.cache
                .create_texture_from_image(
                    input.as_concrete_TypeRef(),
                    None,
                    fmt,
                    input.get_width_of_plane(i),
                    input.get_height_of_plane(i),
                    i,
                )
                .map_err(|e| format!("取输入纹理失败：{e}"))
        };
        Ok((plane(0, MTLPixelFormat::R8Unorm)?, plane(1, MTLPixelFormat::RG8Unorm)?))
    }

    /// 把一帧 420f 放大到 `out` 尺寸，返回新的 420f 帧
    pub fn process(&mut self, input: &CVPixelBuffer, out: (u32, u32)) -> Result<CVPixelBuffer, String> {
        if input.get_pixel_format() != PIXEL_FORMAT_420F {
            return Err("输入不是 420f".into());
        }
        let (iw, ih) = (input.get_width() as u32, input.get_height() as u32);
        let (ow, oh) = out;
        let (y_in, c_in) = self.input_planes(input)?;
        let (to_rgb, to_yuv, queue, device) = (self.to_rgb.clone(), self.to_yuv.clone(), self.queue.clone(), self.device.clone());
        let stage = self.stage(iw, ih, ow, oh)?;
        let result = stage.pool.create_pixel_buffer().map_err(|e| format!("取输出缓冲失败：{e}"))?;
        let (y_out, c_out) = iosurface_planes(&device, &result, ow, oh)?;

        let cb = queue.new_command_buffer();
        let enc = cb.new_compute_command_encoder();
        enc.set_compute_pipeline_state(&to_rgb);
        enc.set_texture(0, Some(&y_in));
        enc.set_texture(1, Some(&c_in));
        enc.set_texture(2, Some(&stage.color));
        enc.dispatch_threads(MTLSize::new(iw as u64, ih as u64, 1), groups(&to_rgb));
        enc.end_encoding();
        unsafe {
            let _: () = msg_send![stage.scaler, encodeToCommandBuffer: cb.as_ptr() as Id];
        }
        let enc = cb.new_compute_command_encoder();
        enc.set_compute_pipeline_state(&to_yuv);
        enc.set_texture(0, Some(&stage.output));
        enc.set_texture(1, Some(&y_out));
        enc.set_texture(2, Some(&c_out));
        enc.dispatch_threads(MTLSize::new(ow.div_ceil(2) as u64, oh.div_ceil(2) as u64, 1), groups(&to_yuv));
        enc.end_encoding();
        cb.commit();
        // 等 GPU 写完再交给 gpui 显示（gpui 用的是另一个命令队列）
        cb.wait_until_completed();
        self.last_gpu_ms = gpu_ms(cb.as_ptr() as Id);
        let status: u64 = unsafe { msg_send![cb.as_ptr() as Id, status] };
        // MTLCommandBufferStatusCompleted = 4
        if status != 4 {
            return Err(format!("GPU 处理失败（状态 {status}）"));
        }
        Ok(result)
    }

    /// 对比用：不用 MetalFX，直接线性采样放大（就是 gpui 本来显示视频的方式），输出 BGRA 像素
    pub fn bilinear_rgba(&mut self, input: &CVPixelBuffer, out: (u32, u32)) -> Result<Vec<u8>, String> {
        let (y_in, c_in) = self.input_planes(input)?;
        let tex = self.device.new_texture(&tex_desc(
            MTLPixelFormat::BGRA8Unorm,
            out.0,
            out.1,
            MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead,
            MTLStorageMode::Shared,
        ));
        let cb = self.queue.new_command_buffer();
        let enc = cb.new_compute_command_encoder();
        enc.set_compute_pipeline_state(&self.to_rgb);
        enc.set_texture(0, Some(&y_in));
        enc.set_texture(1, Some(&c_in));
        enc.set_texture(2, Some(&tex));
        enc.dispatch_threads(MTLSize::new(out.0 as u64, out.1 as u64, 1), groups(&self.to_rgb));
        enc.end_encoding();
        cb.commit();
        cb.wait_until_completed();
        Ok(read_texture(&tex, out))
    }
}

/// CVMetalTexture 里的 Metal 纹理。core-video 的 `get_texture()` 没有 retain 就当成自己持有，
/// 释放时会多减一次引用导致崩溃，所以这里先 retain 一次
pub(crate) fn owned_texture(cv: &CVMetalTexture) -> Result<Texture, String> {
    unsafe {
        let t = CVMetalTextureGetTexture(cv.as_concrete_TypeRef());
        if t.is_null() {
            return Err("输入纹理为空".into());
        }
        let _: Id = msg_send![t as Id, retain];
        Ok(Texture::from_ptr(t))
    }
}

// ------------------------------------------------------------------ 图片

/// 图片超分：把图片里看得见的一块（BGRA）用 MetalFX 放大。在后台线程用，全局一份（见 `image_upscaler`）
pub struct ImageUpscaler {
    device: Device,
    queue: CommandQueue,
    stage: Option<ImageStage>,
    pub last_gpu_ms: f64,
}

struct ImageStage {
    key: (u32, u32, u32, u32),
    scaler: Id,
    color: Texture,
    output: Texture,
}

impl Drop for ImageStage {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![self.scaler, release];
        }
    }
}

// MetalFX 放大器只在持有锁时使用，不会被两个线程同时用
unsafe impl Send for ImageUpscaler {}

/// 全局的图片放大器；第一次用到时创建，设备不支持时里面是错误原因
pub fn image_upscaler() -> &'static std::sync::Mutex<Option<Result<ImageUpscaler, String>>> {
    static U: std::sync::OnceLock<std::sync::Mutex<Option<Result<ImageUpscaler, String>>>> = std::sync::OnceLock::new();
    U.get_or_init(|| std::sync::Mutex::new(None))
}

/// 新建一个 MetalFX 空间放大器（BGRA8 进、BGRA8 出）
unsafe fn new_scaler(device: &Device, iw: u32, ih: u32, ow: u32, oh: u32) -> Result<Id, String> {
    unsafe {
        let desc: Id = msg_send![class!(MTLFXSpatialScalerDescriptor), new];
        let _: () = msg_send![desc, setInputWidth: iw as usize];
        let _: () = msg_send![desc, setInputHeight: ih as usize];
        let _: () = msg_send![desc, setOutputWidth: ow as usize];
        let _: () = msg_send![desc, setOutputHeight: oh as usize];
        let _: () = msg_send![desc, setColorTextureFormat: MTLPixelFormat::BGRA8Unorm];
        let _: () = msg_send![desc, setOutputTextureFormat: MTLPixelFormat::BGRA8Unorm];
        let _: () = msg_send![desc, setColorProcessingMode: 0isize];
        let scaler: Id = msg_send![desc, newSpatialScalerWithDevice: device.as_ptr() as Id];
        let _: () = msg_send![desc, release];
        if scaler.is_null() { Err(format!("创建 MetalFX 放大器失败（{iw}×{ih} → {ow}×{oh}）")) } else { Ok(scaler) }
    }
}

impl ImageUpscaler {
    pub fn new() -> Result<ImageUpscaler, String> {
        let device = Device::system_default().ok_or("没有 Metal 设备")?;
        let supported: BOOL = unsafe { msg_send![class!(MTLFXSpatialScalerDescriptor), supportsDevice: device.as_ptr() as Id] };
        if supported == NO {
            return Err("这台设备不支持 MetalFX 空间放大".into());
        }
        Ok(ImageUpscaler { queue: device.new_command_queue(), device, stage: None, last_gpu_ms: 0.0 })
    }

    /// `src` 是整张图的 BGRA（每行 `src_w * 4` 字节），把其中 `crop`（x, y, 宽, 高）放大到 `out`，返回 BGRA
    pub fn upscale(&mut self, src: &[u8], src_w: u32, crop: (u32, u32, u32, u32), out: (u32, u32)) -> Result<Vec<u8>, String> {
        let (cx0, cy0, cw, ch) = crop;
        let (ow, oh) = out;
        if cw == 0 || ch == 0 || ow == 0 || oh == 0 {
            return Err("尺寸为 0".into());
        }
        let need = ((cy0 + ch - 1) as usize * src_w as usize + (cx0 + cw) as usize) * 4;
        if cx0 + cw > src_w || src.len() < need {
            return Err("裁剪区域超出图片".into());
        }
        let key = (cw, ch, ow, oh);
        if self.stage.as_ref().is_none_or(|s| s.key != key) {
            self.stage = None;
            let scaler = unsafe { new_scaler(&self.device, cw, ch, ow, oh)? };
            let (cu, ou): (u64, u64) = unsafe { (msg_send![scaler, colorTextureUsage], msg_send![scaler, outputTextureUsage]) };
            let color = self.device.new_texture(&tex_desc(
                MTLPixelFormat::BGRA8Unorm,
                cw,
                ch,
                MTLTextureUsage::from_bits_truncate(cu),
                MTLStorageMode::Shared,
            ));
            let output = self.device.new_texture(&tex_desc(
                MTLPixelFormat::BGRA8Unorm,
                ow,
                oh,
                MTLTextureUsage::from_bits_truncate(ou) | MTLTextureUsage::ShaderRead,
                MTLStorageMode::Shared,
            ));
            unsafe {
                let _: () = msg_send![scaler, setColorTexture: color.as_ptr() as Id];
                let _: () = msg_send![scaler, setOutputTexture: output.as_ptr() as Id];
                let _: () = msg_send![scaler, setInputContentWidth: cw as usize];
                let _: () = msg_send![scaler, setInputContentHeight: ch as usize];
            }
            self.stage = Some(ImageStage { key, scaler, color, output });
        }
        let stage = self.stage.as_ref().unwrap();
        let offset = (cy0 as usize * src_w as usize + cx0 as usize) * 4;
        stage.color.replace_region(
            metal::MTLRegion::new_2d(0, 0, cw as u64, ch as u64),
            0,
            src[offset..].as_ptr() as *const c_void,
            (src_w * 4) as u64,
        );
        let cb = self.queue.new_command_buffer();
        unsafe {
            let _: () = msg_send![stage.scaler, encodeToCommandBuffer: cb.as_ptr() as Id];
        }
        cb.commit();
        cb.wait_until_completed();
        self.last_gpu_ms = gpu_ms(cb.as_ptr() as Id);
        let status: u64 = unsafe { msg_send![cb.as_ptr() as Id, status] };
        if status != 4 {
            return Err(format!("GPU 处理失败（状态 {status}）"));
        }
        let mut px = read_texture(&stage.output, out);
        // 只处理不透明的图，alpha 直接设成不透明
        for a in px.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        Ok(px)
    }
}

/// 图片超分的输出尺寸：按放大倍数（屏幕像素 / 图片像素）算，最多 MAX_SCALE 倍；不值得时返回 None
pub fn image_target(crop: (u32, u32), magnify: f32) -> Option<(u32, u32)> {
    if (magnify as f64) < MIN_SCALE || crop.0 == 0 || crop.1 == 0 {
        return None;
    }
    let s = (magnify as f64).min(MAX_SCALE);
    Some((((crop.0 as f64) * s).round() as u32, ((crop.1 as f64) * s).round() as u32))
}

fn gpu_ms(cb: Id) -> f64 {
    unsafe {
        let start: f64 = msg_send![cb, GPUStartTime];
        let end: f64 = msg_send![cb, GPUEndTime];
        ((end - start) * 1000.0).max(0.0)
    }
}

fn read_texture(tex: &TextureRef, (w, h): (u32, u32)) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    tex.get_bytes(buf.as_mut_ptr() as *mut c_void, (w * 4) as u64, metal::MTLRegion::new_2d(0, 0, w as u64, h as u64), 0);
    buf
}

/// 输出缓冲池：420f、IOSurface 支持（gpui 能直接显示）、Metal 可用
pub(crate) fn output_pool(w: u32, h: u32) -> Result<CVPixelBufferPool, String> {
    pixel_pool(PIXEL_FORMAT_420F, w, h)
}

/// 指定像素格式的缓冲池：IOSurface 支持、Metal 可用
pub(crate) fn pixel_pool(format: u32, w: u32, h: u32) -> Result<CVPixelBufferPool, String> {
    let key = |k| unsafe { CFString::wrap_under_get_rule(k) };
    let attrs: CFDictionary<CFString, CFType> = unsafe {
        CFDictionary::from_CFType_pairs(&[
            (key(kCVPixelBufferPixelFormatTypeKey), CFNumber::from(format as i64).as_CFType()),
            (key(kCVPixelBufferWidthKey), CFNumber::from(w as i64).as_CFType()),
            (key(kCVPixelBufferHeightKey), CFNumber::from(h as i64).as_CFType()),
            (key(kCVPixelBufferIOSurfacePropertiesKey), CFDictionary::<CFString, CFType>::from_CFType_pairs(&[]).as_CFType()),
            (key(kCVPixelBufferMetalCompatibilityKey), CFBoolean::true_value().as_CFType()),
        ])
    };
    CVPixelBufferPool::new(None, Some(&attrs)).map_err(|e| format!("创建输出缓冲池失败：{e}"))
}

/// 输出帧的两个平面，直接从 IOSurface 建可写的纹理
fn iosurface_planes(device: &Device, pb: &CVPixelBuffer, w: u32, h: u32) -> Result<(Texture, Texture), String> {
    let surface = unsafe { CVPixelBufferGetIOSurface(pb.as_concrete_TypeRef()) };
    if surface.is_null() {
        return Err("输出缓冲没有 IOSurface".into());
    }
    let make = |fmt, w: u32, h: u32, plane: usize| -> Result<Texture, String> {
        let d = tex_desc(fmt, w, h, MTLTextureUsage::ShaderWrite | MTLTextureUsage::ShaderRead, MTLStorageMode::Shared);
        let t: *mut metal::MTLTexture =
            unsafe { msg_send![device.as_ptr() as Id, newTextureWithDescriptor: d.as_ptr() as Id iosurface: surface as *mut c_void plane: plane] };
        if t.is_null() { Err("从 IOSurface 建纹理失败".into()) } else { Ok(unsafe { Texture::from_ptr(t) }) }
    };
    Ok((make(MTLPixelFormat::R8Unorm, w, h, 0)?, make(MTLPixelFormat::RG8Unorm, w / 2, h / 2, 1)?))
}

/// 把 420f 帧在 CPU 上转成 BGRA（和 gpui 同一个矩阵，最近邻取色度），自测时导出图片用
pub fn yuv_to_bgra(pb: &CVPixelBuffer) -> (u32, u32, Vec<u8>) {
    let (w, h) = (pb.get_width(), pb.get_height());
    let mut out = vec![0u8; w * h * 4];
    unsafe {
        pb.lock_base_address(1); // 只读
        let yp = pb.get_base_address_of_plane(0) as *const u8;
        let cp = pb.get_base_address_of_plane(1) as *const u8;
        let (ys, cs) = (pb.get_bytes_per_row_of_plane(0), pb.get_bytes_per_row_of_plane(1));
        for j in 0..h {
            for i in 0..w {
                let y = *yp.add(j * ys + i) as f32 / 255.0;
                let cb = *cp.add((j / 2) * cs + (i / 2) * 2) as f32 / 255.0 - 0.5;
                let cr = *cp.add((j / 2) * cs + (i / 2) * 2 + 1) as f32 / 255.0 - 0.5;
                let r = y + 1.402 * cr;
                let g = y - 0.3441 * cb - 0.7141 * cr;
                let b = y + 1.772 * cb;
                let o = (j * w + i) * 4;
                let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
                out[o] = q(b);
                out[o + 1] = q(g);
                out[o + 2] = q(r);
                out[o + 3] = 255;
            }
        }
        pb.unlock_base_address(1);
    }
    (w as u32, h as u32, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_sizes() {
        assert_eq!(image_target((100, 50), 1.1), None);
        assert_eq!(image_target((100, 50), 2.0), Some((200, 100)));
        assert_eq!(image_target((100, 50), 8.0), Some((300, 150)));
    }

    /// 放大一张左黑右白的图：尺寸对、颜色没跑偏、边界两侧仍然是黑和白
    #[test]
    fn upscale_image() {
        let Ok(mut up) = ImageUpscaler::new() else { return };
        let (w, h) = (64u32, 32u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let v = if x < 32 { 0 } else { 255 };
                let o = ((y * w + x) * 4) as usize;
                src[o..o + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        // 只取中间 32×16 的一块，放大 2 倍
        let out = up.upscale(&src, w, (16, 8, 32, 16), (64, 32)).unwrap();
        assert_eq!(out.len(), 64 * 32 * 4);
        let px = |x: usize, y: usize| &out[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        assert!(px(2, 16)[0] < 20 && px(61, 16)[0] > 235, "{:?} {:?}", px(2, 16), px(61, 16));
        assert_eq!(px(61, 16)[3], 255);
        // 再用同样的尺寸处理一次（复用放大器）
        up.upscale(&src, w, (0, 0, 32, 16), (64, 32)).unwrap();
        assert!(up.upscale(&src, w, (40, 0, 32, 16), (64, 32)).is_err(), "越界要报错");
    }

    #[test]
    fn sizes() {
        // 720p 放进 2560×1440：正好 2 倍
        assert_eq!(target_size((1280, 720), (2560, 1440)), Some((2560, 1440)));
        // 窗口比视频还小或差不多：不做
        assert_eq!(target_size((1920, 1080), (2000, 1200)), None);
        assert_eq!(target_size((1920, 1080), (1280, 720)), None);
        // 最多 3 倍
        assert_eq!(target_size((640, 360), (3840, 2160)), Some((1920, 1080)));
        // 竖拍视频放进横向窗口：按高度算，结果取偶数
        assert_eq!(target_size((720, 1280), (3000, 1667)), Some((936, 1666)));
    }
}
