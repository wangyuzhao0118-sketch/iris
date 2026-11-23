//! 配色：和 prj22（Lithium）同一套暖色深色主题，看图背景更暗一些。
use gpui::{Hsla, rgb};

fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn bg() -> Hsla { c(0x262624) }
/// 单张查看时图片背后的颜色
pub fn stage() -> Hsla { c(0x141413) }
pub fn bar() -> Hsla { c(0x1f1e1d) }
pub fn card() -> Hsla { c(0x2c2b28) }
pub fn border() -> Hsla { c(0x3a3935) }
pub fn hover() -> Hsla { c(0x32312e) }
pub fn selected() -> Hsla { c(0x3b3a36) }
pub fn text() -> Hsla { c(0xececea) }
pub fn muted() -> Hsla { c(0xa3a29c) }
pub fn faint() -> Hsla { c(0x74736e) }
pub fn accent() -> Hsla { c(0xd97757) }
pub fn bad() -> Hsla { c(0xe5675f) }
