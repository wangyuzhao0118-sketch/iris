//! 快捷键面板（? 键）：按当前所在的位置列出能用的键。
//!
//! 改了 main.rs 里的按键绑定，记得同步这里和 README 的快捷键表。
use gpui::{Div, ParentElement, Styled, div, px};

use crate::theme::{self, z};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Grid,
    Tree,
    Single,
    Video,
}

type Keys = &'static [(&'static str, &'static str)];

const GRID: Keys = &[
    ("方向键", "移动选中"),
    ("PageUp / PageDown", "翻一屏"),
    ("Home / End", "第一个 / 最后一个"),
    ("⇧ + 方向键", "扩展选择"),
    ("⇧PgUp / ⇧PgDn", "选择扩展一屏"),
    ("⇧Home / ⇧End", "一直选到开头 / 结尾"),
    ("⌘A / Esc", "全选 / 取消选择"),
    ("回车 / 空格", "打开"),
    ("⌘F 或 /", "搜索文件名"),
    ("⌘= / ⌘-", "缩略图放大 / 缩小"),
    ("Tab", "键盘切到文件夹树"),
    ("L", "显示 / 收起文件夹树"),
];

const TREE: Keys = &[
    ("↑ ↓", "移动光标"),
    ("→", "展开，再按进到子文件夹"),
    ("←", "收起，再按回到上一级"),
    ("PageUp / PageDown", "跳一屏"),
    ("Home / End", "第一个 / 最后一个"),
    ("回车", "打开文件夹，回到网格"),
    ("空格", "打开文件夹，留在树里"),
    ("Tab / Esc", "回到网格"),
    ("L", "收起文件夹树"),
];

const SINGLE: Keys = &[
    ("← → / 空格", "上一张 / 下一张"),
    ("Home / End", "第一张 / 最后一张"),
    ("= / -", "放大 / 缩小"),
    ("0 / 1", "适应窗口 / 实际像素"),
    ("⇧ + 方向键", "放大后平移画面"),
    ("S", "开关 MetalFX 超分"),
    ("回车 / Esc", "回到网格"),
];

const VIDEO: Keys = &[
    ("空格 / K", "播放 / 暂停"),
    ("← →", "快退 / 快进 5 秒"),
    ("⇧← / ⇧→", "快退 / 快进 30 秒"),
    (", / .", "上一帧 / 下一帧（会先暂停）"),
    ("1 ~ 9 / 0", "跳到 10%~90% / 回到开头"),
    ("↑ ↓", "上一个 / 下一个视频"),
    ("Home / End", "第一个 / 最后一个视频"),
    ("[ / ]", "减速 / 加速"),
    ("M", "静音"),
    ("L", "显示 / 收起视频列表"),
    ("S", "开关 MetalFX 超分"),
    ("C", "开关插帧（帧率翻倍，最高到 4K）"),
    ("回车 / Esc", "回到网格"),
];

const ANY: Keys = &[
    ("?", "显示 / 关闭这个面板"),
    ("I", "信息面板"),
    ("F / ⌃⌘F", "全屏"),
    ("⌘1 ~ ⌘4", "排序：名称 / 拍摄 / 修改 / 大小"),
    ("⌘↑", "打开上一级文件夹"),
    ("⌘[ / ⌘]", "后退 / 前进到去过的文件夹"),
    ("⌥1 / ⌥2 / ⌥3", "显示全部 / 只看图片 / 只看视频"),
    ("⌘O", "打开文件或文件夹"),
    ("⌘C", "拷贝文件"),
    ("⌘R", "在 Finder 中显示"),
    ("⌘⌫ / ⌘Z", "移到废纸篓 / 撤销"),
    ("⌘,", "设置"),
];

impl Place {
    pub fn label(self) -> &'static str {
        match self {
            Place::Grid => "网格",
            Place::Tree => "文件夹树",
            Place::Single => "看图",
            Place::Video => "视频",
        }
    }

    fn keys(self) -> Keys {
        match self {
            Place::Grid => GRID,
            Place::Tree => TREE,
            Place::Single => SINGLE,
            Place::Video => VIDEO,
        }
    }
}

/// 一列：标题和若干行「按键 — 作用」
fn column(title: &'static str, keys: Keys) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(div().pb_1().text_xs().text_color(theme::faint()).child(title))
        .children(keys.iter().map(|&(k, what)| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_xs()
                .child(
                    div().w(px(z(136.))).flex_shrink_0().flex().justify_end().child(
                        div().px_1p5().py(px(1.)).rounded(px(4.)).bg(theme::selected()).text_color(theme::text()).whitespace_nowrap().child(k),
                    ),
                )
                .child(div().flex_1().min_w_0().text_color(theme::muted()).child(what))
        }))
}

/// 面板本身（外面的半透明遮罩由调用方加）
pub fn card(place: Place) -> Div {
    div()
        .w(px(z(760.)))
        .flex_shrink_0()
        .max_w(gpui::relative(0.92))
        .p_5()
        .flex()
        .flex_col()
        .gap_4()
        .rounded_lg()
        .bg(theme::card())
        .border_1()
        .border_color(theme::border())
        .shadow_lg()
        .child(
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(div().text_base().font_weight(gpui::FontWeight::SEMIBOLD).text_color(theme::text()).child("快捷键"))
                .child(div().text_xs().text_color(theme::faint()).child(format!("现在在{}", place.label())))
                .child(div().flex_1())
                .child(div().text_xs().text_color(theme::faint()).child("? 或 Esc 关闭")),
        )
        .child(div().flex().gap_6().child(column(place.label(), place.keys())).child(column("任意位置", ANY)))
}
