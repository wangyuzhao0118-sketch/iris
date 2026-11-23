//! 外观：配色主题、看图背景、界面字体、字号。
//!
//! 配色和 prj22（Lithium）是同一套暖色深浅主题。所有颜色、字体、缩放都从这里读，
//! 设置窗口改了以后刷新所有窗口即可生效。
use std::cell::{Cell, RefCell};

use gpui::{Hsla, SharedString, WindowAppearance, rgb};

pub struct Palette {
    pub bg: u32,
    /// 看图背景选「跟随主题」时，图片背后的颜色
    pub stage: u32,
    pub bar: u32,
    pub card: u32,
    pub border: u32,
    pub hover: u32,
    pub selected: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    pub bad: u32,
}

/// 深色：和 Lithium 的深色一致，看图背景更暗一些
pub const DARK: Palette = Palette {
    bg: 0x262624,
    stage: 0x141413,
    bar: 0x1f1e1d,
    card: 0x2c2b28,
    border: 0x3a3935,
    hover: 0x32312e,
    selected: 0x3b3a36,
    text: 0xececea,
    muted: 0xa3a29c,
    faint: 0x74736e,
    accent: 0xd97757,
    bad: 0xe5675f,
};

/// 浅色：和 Lithium 的浅色一致，米白底色
pub const LIGHT: Palette = Palette {
    bg: 0xfaf9f5,
    stage: 0xeceae3,
    bar: 0xf0eee6,
    card: 0xffffff,
    border: 0xe2dfd5,
    hover: 0xebe8df,
    selected: 0xe3dfd3,
    text: 0x1f1e1d,
    muted: 0x5e5d59,
    faint: 0x8f8d86,
    accent: 0xc96442,
    bad: 0xcf4339,
};

/// 给几个选项枚举生成 ALL / label / id / from_id
macro_rules! choices {
    ($t:ident { $($v:ident => $id:literal, $label:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum $t { $($v),+ }
        impl $t {
            pub const ALL: &[$t] = &[$($t::$v),+];
            pub fn label(self) -> &'static str { match self { $($t::$v => $label),+ } }
            pub fn id(self) -> &'static str { match self { $($t::$v => $id),+ } }
            pub fn from_id(s: &str) -> Option<$t> { Self::ALL.iter().copied().find(|m| m.id() == s) }
        }
    };
}

choices!(Mode { Dark => "dark", "深色", Light => "light", "浅色", System => "system", "跟随系统" });
// 看图背景：单张看图、窗口里播放视频时画面背后的颜色（全屏看视频总是黑色）
choices!(Stage { Theme => "theme", "跟随主题", Black => "black", "纯黑", Dark => "dark", "深灰", Gray => "gray", "中性灰" });
// 字号：整个界面按比例缩放（文字和间距一起变）
choices!(Size { Small => "s", "小", Normal => "m", "标准", Large => "l", "大", Huge => "xl", "特大" });

impl Stage {
    pub fn color(self) -> Hsla {
        match self {
            Stage::Theme => c(current().stage),
            Stage::Black => c(0x000000),
            Stage::Dark => c(0x2b2b2a),
            // 接近摄影里的 18% 灰
            Stage::Gray => c(0x777776),
        }
    }
}

impl Size {
    pub fn scale(self) -> f32 {
        match self {
            Size::Small => 0.9,
            Size::Normal => 1.0,
            Size::Large => 1.15,
            Size::Huge => 1.3,
        }
    }
}

/// 系统界面字体
pub const SYSTEM_FONT: &str = ".SystemUIFont";

/// 设置窗口里能改的全部外观选项
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Look {
    pub mode: Mode,
    pub stage: Stage,
    /// 字体家族名；`SYSTEM_FONT` 表示系统默认
    pub font: String,
    pub size: Size,
}

impl Default for Look {
    fn default() -> Self {
        Look { mode: Mode::Dark, stage: Stage::Theme, font: SYSTEM_FONT.into(), size: Size::Normal }
    }
}

thread_local! {
    static LOOK: RefCell<Look> = RefCell::new(Look::default());
    static SYSTEM_DARK: Cell<bool> = const { Cell::new(true) };
}

pub fn look() -> Look {
    LOOK.with(|l| l.borrow().clone())
}

pub fn set_look(look: Look) {
    LOOK.with(|l| *l.borrow_mut() = look);
}

/// 改外观里的某几项
pub fn update(f: impl FnOnce(&mut Look)) {
    LOOK.with(|l| f(&mut l.borrow_mut()));
}

/// 记下系统当前是深色还是浅色（「跟随系统」时用）
pub fn set_system(appearance: WindowAppearance) {
    let dark = matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark);
    SYSTEM_DARK.with(|d| d.set(dark));
}

pub fn system_dark() -> bool {
    SYSTEM_DARK.with(|d| d.get())
}

pub fn is_dark() -> bool {
    match LOOK.with(|l| l.borrow().mode) {
        Mode::Dark => true,
        Mode::Light => false,
        Mode::System => system_dark(),
    }
}

pub fn current() -> &'static Palette {
    if is_dark() { &DARK } else { &LIGHT }
}

/// 界面缩放倍数（字号）
pub fn scale() -> f32 {
    LOOK.with(|l| l.borrow().size.scale())
}

/// 按字号缩放一个长度
pub fn z(v: f32) -> f32 {
    v * scale()
}

pub fn font() -> SharedString {
    LOOK.with(|l| SharedString::from(l.borrow().font.clone()))
}

/// 字体在设置里显示的名字
pub fn font_label(name: &str) -> &str {
    if name == SYSTEM_FONT { "系统默认" } else { name }
}

pub fn c(hex: u32) -> Hsla {
    rgb(hex).into()
}

pub fn bg() -> Hsla { c(current().bg) }
/// 看图背景
pub fn stage() -> Hsla { LOOK.with(|l| l.borrow().stage).color() }
pub fn bar() -> Hsla { c(current().bar) }
pub fn card() -> Hsla { c(current().card) }
pub fn border() -> Hsla { c(current().border) }
pub fn hover() -> Hsla { c(current().hover) }
pub fn selected() -> Hsla { c(current().selected) }
pub fn text() -> Hsla { c(current().text) }
pub fn muted() -> Hsla { c(current().muted) }
pub fn faint() -> Hsla { c(current().faint) }
pub fn accent() -> Hsla { c(current().accent) }
pub fn bad() -> Hsla { c(current().bad) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        set_look(Look::default());
        assert!(is_dark());
        update(|l| l.mode = Mode::Light);
        assert!(!is_dark());
        update(|l| l.mode = Mode::System);
        set_system(WindowAppearance::Light);
        assert!(!is_dark());
        set_system(WindowAppearance::VibrantDark);
        assert!(is_dark());
        update(|l| l.size = Size::Huge);
        assert_eq!(z(10.), 13.);
        assert!(Mode::ALL.iter().all(|m| Mode::from_id(m.id()) == Some(*m)));
        assert!(Stage::ALL.iter().all(|m| Stage::from_id(m.id()) == Some(*m)));
        assert!(Size::ALL.iter().all(|m| Size::from_id(m.id()) == Some(*m)));
    }
}
