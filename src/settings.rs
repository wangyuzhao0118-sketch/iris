//! 设置窗口（⌘,）：左边分类，右边选项。改了马上生效并保存。
//!
//! - 外观：主题（深色 / 浅色 / 跟随系统）、看图背景
//! - 文字：界面字体、字号
use gpui::{
    App, Bounds, Context, Div, FocusHandle, Global, ScrollStrategy, SharedString, Stateful, TitlebarOptions,
    UniformListScrollHandle, Window, WindowBounds, WindowControlArea, WindowHandle, WindowOptions, actions, div,
    point, prelude::*, px, size, uniform_list,
};

use crate::prefs;
use crate::theme::{self, Look, Mode, Palette, Size, Stage, c};

actions!(iris, [OpenSettings, CloseSettings]);

pub fn bindings() -> Vec<gpui::KeyBinding> {
    vec![
        gpui::KeyBinding::new("cmd-,", OpenSettings, None),
        gpui::KeyBinding::new("cmd-w", CloseSettings, Some("Settings")),
        gpui::KeyBinding::new("escape", CloseSettings, Some("Settings")),
    ]
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Look,
    Text,
}

impl Page {
    const ALL: [Page; 2] = [Page::Look, Page::Text];
    fn label(self) -> &'static str {
        match self {
            Page::Look => "外观",
            Page::Text => "文字",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            Page::Look => "◐",
            Page::Text => "Aa",
        }
    }
}

/// 已经打开的设置窗口（只开一个）
struct Open(Option<WindowHandle<Settings>>);
impl Global for Open {}

const W: f32 = 660.;
const H: f32 = 640.;
const NAV_W: f32 = 168.;
/// 窗口顶部留给红绿灯的高度
const TOP: f32 = 44.;
const FONT_ROW_H: f32 = 28.;

/// 打开设置窗口；已经开着就切到前面
pub fn open(cx: &mut App) {
    open_at(cx, None);
}

/// 打开设置窗口，`page` 指定先显示哪一页
fn open_at(cx: &mut App, page: Option<Page>) {
    if let Some(h) = cx.try_global::<Open>().and_then(|o| o.0) {
        if h
            .update(cx, |s, w, cx| {
                if let Some(p) = page {
                    s.page = p;
                    cx.notify();
                }
                w.activate_window();
            })
            .is_ok()
        {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(W), px(H)), cx);
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("设置".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(13.))),
                }),
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            |window, cx| {
                let v = cx.new(|cx| {
                    let mut s = Settings::new(cx);
                    s.page = page.unwrap_or(Page::Look);
                    s
                });
                window.focus(&v.read(cx).focus);
                v
            },
        )
        .ok();
    cx.set_global(Open(handle));
}

/// 改外观：生效、保存、刷新所有窗口
fn apply(cx: &mut App, f: impl FnOnce(&mut Look)) {
    theme::update(f);
    let mut p = prefs::load();
    p.look = theme::look();
    prefs::save(&p);
    cx.refresh_windows();
}

/// 调试：`look:theme=light`、`look:stage=black`、`look:font=Songti SC`、`look:size=xl`、
/// `settings`（打开窗口）、`settings:text`（切到文字页）、`settings:close`
pub fn debug_command(cmd: &str, cx: &mut App) -> bool {
    if let Some(rest) = cmd.strip_prefix("look:") {
        let Some((k, v)) = rest.split_once('=') else { return false };
        let ok = match k {
            "theme" => Mode::from_id(v).map(|m| apply(cx, |l| l.mode = m)).is_some(),
            "stage" => Stage::from_id(v).map(|s| apply(cx, |l| l.stage = s)).is_some(),
            "size" => Size::from_id(v).map(|s| apply(cx, |l| l.size = s)).is_some(),
            "font" => {
                let v = if v == "system" { theme::SYSTEM_FONT.to_string() } else { v.to_string() };
                apply(cx, |l| l.font = v);
                true
            }
            _ => false,
        };
        if ok {
            eprintln!("look: {:?}", theme::look());
        }
        return ok;
    }
    match cmd {
        "settings" => open(cx),
        "settings:look" => open_at(cx, Some(Page::Look)),
        "settings:text" => open_at(cx, Some(Page::Text)),
        "settings:close" => {
            let Some(h) = cx.try_global::<Open>().and_then(|o| o.0) else { return false };
            let _ = h.update(cx, |_, w, _| w.remove_window());
        }
        _ => return false,
    }
    true
}

pub struct Settings {
    page: Page,
    focus: FocusHandle,
    /// 系统里的字体家族，第一个是系统默认
    fonts: Vec<SharedString>,
    font_scroll: UniformListScrollHandle,
}

impl Settings {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut fonts: Vec<SharedString> = vec![theme::SYSTEM_FONT.into()];
        fonts.extend(cx.text_system().all_font_names().into_iter().filter(|n| !n.starts_with('.')).map(SharedString::from));
        fonts.dedup();
        let font_scroll = UniformListScrollHandle::new();
        let cur = theme::look().font;
        if let Some(i) = fonts.iter().position(|f| f.as_ref() == cur) {
            font_scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
        Settings { page: Page::Look, focus: cx.focus_handle(), fonts, font_scroll }
    }

    fn nav(&self, cx: &mut Context<Self>) -> Div {
        div()
            .w(px(NAV_W))
            .h_full()
            .flex_shrink_0()
            .pt(px(TOP + 4.))
            .px_2()
            .flex()
            .flex_col()
            .gap_1()
            .bg(theme::bar())
            .border_r_1()
            .border_color(theme::border())
            .children(Page::ALL.into_iter().map(|p| {
                let active = p == self.page;
                div()
                    .id(p.label())
                    .h(px(32.))
                    .px_3()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(active, |d| d.bg(theme::selected()).text_color(theme::text()))
                    .when(!active, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover())))
                    .child(div().w(px(18.)).text_xs().text_color(if active { theme::accent() } else { theme::faint() }).child(p.icon()))
                    .child(p.label())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.page = p;
                        cx.notify();
                    }))
            }))
    }

    fn look_page(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let look = theme::look();
        let themes = div().flex().gap_3().children(Mode::ALL.iter().map(|&m| {
            let active = look.mode == m;
            let preview = match m {
                Mode::Dark => mini(&theme::DARK).rounded(px(8.)).into_any_element(),
                Mode::Light => mini(&theme::LIGHT).rounded(px(8.)).into_any_element(),
                // 左半深色、右半浅色
                Mode::System => div()
                    .size_full()
                    .relative()
                    .child(div().absolute().left_0().top_0().bottom_0().w_1_2().overflow_hidden().child(div().w(px(CARD_W)).h_full().child(mini(&theme::DARK).rounded(px(8.)))))
                    .child(div().absolute().right_0().top_0().bottom_0().w_1_2().overflow_hidden().child(div().absolute().right_0().w(px(CARD_W)).h_full().child(mini(&theme::LIGHT).rounded(px(8.)))))
                    .into_any_element(),
            };
            choice(("mode", m as usize), m.label(), active, preview, px(CARD_W), px(CARD_H), px(8.))
                .on_click(cx.listener(move |_, _, _, cx| apply(cx, |l| l.mode = m)))
        }));
        let stages = div().flex().gap_4().children(Stage::ALL.iter().map(|&s| {
            let active = look.stage == s;
            let dot = div().size_full().rounded_full().bg(s.color());
            choice(("stage", s as usize), s.label(), active, dot, px(40.), px(40.), px(20.))
                .on_click(cx.listener(move |_, _, _, cx| apply(cx, |l| l.stage = s)))
        }));
        page("外观")
            .child(section("主题", Some(if look.mode == Mode::System {
                if theme::system_dark() { "系统现在是深色，切换系统外观时会跟着变。" } else { "系统现在是浅色，切换系统外观时会跟着变。" }
            } else {
                "配色和 Lithium 是同一套。"
            }), themes))
            .child(section("看图背景", Some("单张看图、在窗口里播放视频时画面后面的颜色。全屏播放视频总是黑色。"), stages))
            .child(reset("reset-look", cx, |l| {
                let d = Look::default();
                l.mode = d.mode;
                l.stage = d.stage;
            }))
    }

    fn text_page(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let look = theme::look();
        let current: SharedString = look.font.clone().into();
        let n = self.fonts.len();
        let list = uniform_list(
            "fonts",
            n,
            cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let name = s.fonts[i].clone();
                        let active = name == current;
                        let pick = name.clone();
                        div()
                            .id(("font", i))
                            .w_full()
                            .h(px(FONT_ROW_H))
                            .px_2()
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .when(active, |d| d.bg(theme::selected()))
                            .when(!active, |d| d.hover(|st| st.bg(theme::hover())))
                            .child(div().w(px(14.)).text_xs().text_color(theme::accent()).child(if active { "✓" } else { "" }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(name.clone())
                                    .text_sm()
                                    .child(SharedString::from(theme::font_label(&name).to_string())),
                            )
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let f = pick.to_string();
                                apply(cx, |l| l.font = f);
                            }))
                    })
                    .collect()
            }),
        )
        .track_scroll(self.font_scroll.clone())
        .h(px(FONT_ROW_H * 6. + 8.))
        .p_1();
        let sizes = segmented(Size::ALL.iter().map(|&s| {
            seg(("size", s as usize), s.label(), look.size == s).on_click(cx.listener(move |_, _, _, cx| apply(cx, |l| l.size = s)))
        }));
        // 预览：和主窗口顶栏、文件名一样的字号
        let k = look.size.scale();
        let preview = div()
            .p_3()
            .rounded_lg()
            .bg(theme::card())
            .border_1()
            .border_color(theme::border())
            .font_family(theme::font())
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_3()
                    .child(div().text_size(px(14. * k)).child("海边"))
                    .child(div().text_size(px(12. * k)).text_color(theme::faint()).child("128 张图片 · 6 个视频")),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .text_size(px(12. * k))
                    .text_color(theme::muted())
                    .child("日落-01.jpg")
                    .child("Beach Walk.mov")
                    .child(div().text_color(theme::accent()).child("已选 3 项")),
            );
        page("文字")
            .child(section(
                "界面字体",
                Some("缺字时（比如选了英文字体）中文会自动用系统字体补上。"),
                div().rounded_md().border_1().border_color(theme::border()).bg(theme::bar()).child(list),
            ))
            .child(section("字号", Some("文字和间距一起放大缩小。"), sizes))
            .child(section("预览", None, preview))
            .child(reset("reset-text", cx, |l| {
                let d = Look::default();
                l.font = d.font;
                l.size = d.size;
            }))
    }
}

const CARD_W: f32 = 132.;
const CARD_H: f32 = 84.;

/// 主题预览小图：顶栏、三个格子（第一个选中）、两行文字
fn mini(p: &Palette) -> Div {
    let line = |w: f32, col: u32| div().w(px(w)).h(px(3.)).rounded_full().bg(c(col));
    div()
        .size_full()
        .bg(c(p.bg))
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(16.))
                .rounded_t(px(7.))
                .px(px(7.))
                .flex()
                .items_center()
                .gap(px(3.))
                .bg(c(p.bar))
                .children([0xe5675f_u32, 0xe3b55b, 0x7cc48a].map(|col| div().size(px(5.)).rounded_full().bg(c(col))))
                .child(div().ml(px(6.)).child(line(30., p.muted))),
        )
        .child(
            div().flex_1().p(px(7.)).flex().flex_col().gap(px(5.)).child(
                div().flex().gap(px(5.)).children((0..3).map(|i| {
                    div()
                        .flex_1()
                        .h(px(28.))
                        .rounded(px(3.))
                        .bg(c(p.card))
                        .border_1()
                        .border_color(if i == 0 { c(p.accent) } else { c(p.border) })
                })),
            )
            .child(div().flex().gap(px(5.)).child(line(36., p.text)).child(line(22., p.faint))),
        )
}

/// 一个可点的选项：上面是图（选中时有强调色描边），下面是名字
fn choice(id: (&'static str, usize), label: &'static str, active: bool, body: impl IntoElement, w: gpui::Pixels, h: gpui::Pixels, radius: gpui::Pixels) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .items_center()
        .gap_1p5()
        .cursor_pointer()
        .child(
            div()
                .p(px(2.))
                .rounded(radius + px(3.))
                .border_2()
                .border_color(if active { theme::accent() } else { gpui::transparent_black() })
                .child(div().w(w).h(h).rounded(radius).overflow_hidden().border_1().border_color(theme::border()).child(body)),
        )
        .child(div().text_xs().text_color(if active { theme::text() } else { theme::muted() }).child(label))
}

fn page(title: &'static str) -> Stateful<Div> {
    // 窗口放不下时（比如以后选项变多）可以滚动
    div()
        .id(title)
        .overflow_y_scroll()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .pt(px(TOP))
        .px_6()
        .pb_5()
        .flex()
        .flex_col()
        .gap_5()
        .child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
}

fn section(title: &'static str, desc: Option<&'static str>, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_sm().font_weight(gpui::FontWeight::MEDIUM).child(title))
        .child(body)
        .when_some(desc, |d, t| d.child(div().text_xs().text_color(theme::faint()).child(t)))
}

fn segmented(items: impl IntoIterator<Item = Stateful<Div>>) -> Div {
    // 外面再包一层，宽度按内容，不撑满
    div().flex().child(div().flex().p(px(2.)).gap(px(2.)).rounded_md().bg(theme::bar()).border_1().border_color(theme::border()).children(items))
}

fn seg(id: (&'static str, usize), text: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px_4()
        .py(px(4.))
        .rounded_sm()
        .text_xs()
        .cursor_pointer()
        .when(active, |d| d.bg(theme::selected()).text_color(theme::text()))
        .when(!active, |d| d.text_color(theme::muted()).hover(|s| s.text_color(theme::text())))
        .child(text)
}

fn reset(id: &'static str, cx: &mut Context<Settings>, f: impl Fn(&mut Look) + Copy + 'static) -> Div {
    div().mt_auto().flex().justify_end().child(
        div()
            .id(id)
            .px_3()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .text_xs()
            .text_color(theme::muted())
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
            .child("恢复默认")
            .on_click(cx.listener(move |_, _, _, cx| apply(cx, f))),
    )
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 设置窗口自己不跟着字号缩放，不然选项会跳来跳去
        window.set_rem_size(px(16.));
        let body = match self.page {
            Page::Look => self.look_page(cx),
            Page::Text => self.text_page(cx),
        };
        div()
            .id("settings")
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseSettings, window, _| window.remove_window()))
            .size_full()
            .relative()
            .flex()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::font())
            .text_sm()
            .child(self.nav(cx))
            .child(body)
            // 顶部一条可以拖动窗口
            .child(div().absolute().top_0().left_0().right_0().h(px(TOP - 8.)).window_control_area(WindowControlArea::Drag))
    }
}
