//! 顶栏的搜索框：按文件名筛选。
//!
//! gpui 没有现成的输入框，这里按 gpui 自带的 input 示例写了一个单行版：
//! 接入系统输入法（中文拼音的候选和下划线都正常），支持光标移动、选中、复制粘贴。
use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, PaintQuad, Pixels, Point, ShapedLine, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};

use crate::theme::{self, z};

actions!(
    search,
    [Backspace, Delete, DeleteToStart, Left, Right, SelectLeft, SelectRight, SelectAll, Home, End, Paste, Cut, Copy, Cancel, Done, Ignore]
);

/// 搜索框的按键（只在搜索框有焦点时生效，优先于全局快捷键）
pub fn bindings() -> Vec<KeyBinding> {
    let c = Some("SearchBox");
    vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("cmd-backspace", DeleteToStart, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("cmd-left", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("enter", Done, c),
        KeyBinding::new("down", Done, c),
        KeyBinding::new("tab", Done, c),
        // 打字时不要触发「撤销移到废纸篓」
        KeyBinding::new("cmd-z", Ignore, c),
    ]
}

pub enum SearchEvent {
    /// 内容变了
    Changed(String),
    /// Esc：清空并回到网格
    Cancel,
    /// 回车 / ↓：回到网格继续用方向键挑
    Done,
}

pub struct SearchBox {
    focus: FocusHandle,
    content: String,
    selected: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    selecting: bool,
}

impl EventEmitter<SearchEvent> for SearchBox {}

impl Focusable for SearchBox {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SearchBox {
    pub fn new(cx: &mut Context<Self>) -> Self {
        SearchBox { focus: cx.focus_handle(), content: String::new(), selected: 0..0, reversed: false, marked: None, last_layout: None, last_bounds: None, selecting: false }
    }

    /// 从外面改内容（清空、调试）；不发 Changed
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = text.to_string();
        self.selected = self.content.len()..self.content.len();
        self.marked = None;
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Changed(self.content.clone()));
        cx.notify();
    }

    fn cursor(&self) -> usize {
        if self.reversed { self.selected.start } else { self.selected.end }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        cx.notify();
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        prev_boundary(&self.content, offset)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        next_boundary(&self.content, offset)
    }

    fn index_for_mouse(&self, p: Point<Pixels>) -> usize {
        let (Some(b), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref()) else { return 0 };
        if self.content.is_empty() || p.y < b.top() {
            return 0;
        }
        if p.y > b.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(p.x - b.left())
    }

    fn to_utf16(&self, offset: usize) -> usize {
        to_utf16(&self.content, offset)
    }

    fn from_utf16(&self, offset: usize) -> usize {
        from_utf16(&self.content, offset)
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.to_utf16(r.start)..self.to_utf16(r.end)
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.from_utf16(r.start)..self.from_utf16(r.end)
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.prev_boundary(self.cursor()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.next_boundary(self.cursor()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete_to_start(&mut self, _: &DeleteToStart, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0..self.cursor();
        self.replace_text_in_range(None, "", window, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.prev_boundary(self.cursor()) } else { self.selected.start };
        self.move_to(to, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.next_boundary(self.cursor()) } else { self.selected.end };
        self.move_to(to, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.prev_boundary(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selected = 0..self.content.len();
        self.reversed = false;
        cx.notify();
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace(['\n', '\r'], " "), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.selecting = true;
        let i = self.index_for_mouse(ev.position);
        if ev.modifiers.shift { self.select_to(i, cx) } else { self.move_to(i, cx) }
        cx.stop_propagation();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.select_to(self.index_for_mouse(ev.position), cx);
        }
    }
}

/// 输入法用 UTF-16 下标，Rust 字符串用 UTF-8 字节下标，来回换算
fn to_utf16(s: &str, offset: usize) -> usize {
    s[..offset.min(s.len())].chars().map(char::len_utf16).sum()
}

fn from_utf16(s: &str, offset: usize) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= offset {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}

fn prev_boundary(s: &str, offset: usize) -> usize {
    s[..offset].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
}

fn next_boundary(s: &str, offset: usize) -> usize {
    s[offset..].chars().next().map(|c| offset + c.len_utf8()).unwrap_or(s.len())
}

impl EntityInputHandler for SearchBox {
    fn text_for_range(&mut self, r: Range<usize>, actual: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        let r = self.range_from_utf16(&r);
        actual.replace(self.range_to_utf16(&r));
        Some(self.content[r].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected), reversed: self.reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        let r = r.as_ref().map(|r| self.range_from_utf16(r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        self.content = format!("{}{}{}", &self.content[..r.start], text, &self.content[r.end..]);
        self.selected = r.start + text.len()..r.start + text.len();
        self.reversed = false;
        self.marked = None;
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(&mut self, r: Option<Range<usize>>, text: &str, sel: Option<Range<usize>>, _: &mut Window, cx: &mut Context<Self>) {
        let r = r.as_ref().map(|r| self.range_from_utf16(r)).or(self.marked.clone()).unwrap_or(self.selected.clone());
        self.content = format!("{}{}{}", &self.content[..r.start], text, &self.content[r.end..]);
        self.marked = (!text.is_empty()).then(|| r.start..r.start + text.len());
        // 输入法给的选中范围是相对于正在输入的那段文字的
        self.selected = match sel {
            Some(s) => {
                let s = (r.start + s.start).min(self.content.len())..(r.start + s.end).min(self.content.len());
                self.from_utf16(self.to_utf16(s.start))..self.from_utf16(self.to_utf16(s.end))
            }
            None => r.start + text.len()..r.start + text.len(),
        };
        // 拼音还没选字时不筛选，等确定了再说
        cx.notify();
    }

    fn bounds_for_range(&mut self, r: Range<usize>, bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let r = self.range_from_utf16(&r);
        Some(Bounds::from_corners(point(bounds.left() + line.x_for_index(r.start), bounds.top()), point(bounds.left() + line.x_for_index(r.end), bounds.bottom())))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let local = self.last_bounds?.localize(&p)?;
        let line = self.last_layout.as_ref()?;
        let i = line.index_for_x(p.x - local.x)?;
        Some(self.to_utf16(i))
    }
}

/// 画文字、光标、选中和输入法下划线，并把输入法接到这个区域
struct TextLine {
    input: Entity<SearchBox>,
}

struct Prepaint {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl IntoElement for TextLine {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), window: &mut Window, cx: &mut App) -> Prepaint {
        let input = self.input.read(cx);
        let style = window.text_style();
        let (text, color): (SharedString, _) =
            if input.content.is_empty() { ("搜索文件名".into(), theme::faint()) } else { (input.content.clone().into(), style.color) };
        let run = TextRun { len: text.len(), font: style.font(), color: color.into(), background_color: None, underline: None, strikethrough: None };
        let runs = match input.marked.as_ref().filter(|_| !input.content.is_empty()) {
            Some(m) => vec![
                TextRun { len: m.start, ..run.clone() },
                TextRun { len: m.end - m.start, underline: Some(UnderlineStyle { color: Some(run.color), thickness: px(1.), wavy: false }), ..run.clone() },
                TextRun { len: text.len() - m.end, ..run },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![run],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window.text_system().shape_line(text, font_size, &runs, None);
        let sel = input.selected.clone();
        let (selection, cursor) = if sel.is_empty() || input.content.is_empty() {
            let x = if input.content.is_empty() { px(0.) } else { line.x_for_index(input.cursor()) };
            (None, Some(fill(Bounds::new(point(bounds.left() + x, bounds.top()), size(px(1.5), bounds.size.height)), theme::accent())))
        } else {
            let a = point(bounds.left() + line.x_for_index(sel.start), bounds.top());
            let b = point(bounds.left() + line.x_for_index(sel.end), bounds.bottom());
            (Some(fill(Bounds::from_corners(a, b), theme::accent().opacity(0.35))), None)
        };
        Prepaint { line: Some(line), cursor, selection }
    }

    fn paint(&mut self, _: Option<&GlobalElementId>, _: Option<&gpui::InspectorElementId>, bounds: Bounds<Pixels>, _: &mut (), pre: &mut Prepaint, window: &mut Window, cx: &mut App) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.input.clone()), cx);
        if let Some(s) = pre.selection.take() {
            window.paint_quad(s);
        }
        let Some(line) = pre.line.take() else { return };
        line.paint(bounds.origin, window.line_height(), window, cx).ok();
        if focus.is_focused(window) {
            if let Some(c) = pre.cursor.take() {
                window.paint_quad(c);
            }
        }
        self.input.update(cx, |input, _| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl Render for SearchBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let has_text = !self.content.is_empty();
        div()
            .id("search")
            .key_context("SearchBox")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_to_start))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(|_, _: &Ignore, _, _| {}))
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(SearchEvent::Cancel)))
            .on_action(cx.listener(|_, _: &Done, _, cx| cx.emit(SearchEvent::Done)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.selecting = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.selecting = false))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w(px(z(170.)))
            .h(px(z(24.)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .rounded_md()
            .bg(theme::card())
            .border_1()
            .border_color(if focused { theme::accent() } else { theme::border() })
            .cursor(CursorStyle::IBeam)
            .text_xs()
            .line_height(px(z(16.)))
            .child(div().text_color(theme::faint()).child("⌕"))
            .child(div().flex_1().min_w_0().overflow_hidden().child(TextLine { input: cx.entity() }))
            .when(has_text, |d| {
                d.child(
                    div()
                        .id("search-clear")
                        .cursor_pointer()
                        .text_color(theme::faint())
                        .hover(|s| s.text_color(theme::text()))
                        .child("×")
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SearchEvent::Cancel))),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets() {
        // a=1, 海=3, 😀=4 字节；UTF-16 里 a=1, 海=1, 😀=2
        let b = "a海😀b";
        assert_eq!(to_utf16(b, 0), 0);
        assert_eq!(to_utf16(b, 4), 2);
        assert_eq!(to_utf16(b, 8), 4);
        assert_eq!(from_utf16(b, 2), 4);
        assert_eq!(from_utf16(b, 4), 8);
        assert_eq!(from_utf16(b, 99), 9);
        assert_eq!(prev_boundary(b, 8), 4);
        assert_eq!(next_boundary(b, 4), 8);
        assert_eq!(prev_boundary(b, 0), 0);
        assert_eq!(next_boundary(b, 9), 9);
    }
}
