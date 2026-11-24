//! 主界面：缩略图网格 + 单张查看。
//!
//! - 网格用虚拟列表（每行一个列表项），只为看得见的格子生成缩略图；
//!   缩略图在后台线程解码，同时最多 `THUMB_JOBS` 个，后请求的先做（正在看的那屏优先）。
//! - 单张查看先按屏幕大小解码（快），放大到超过这个分辨率时再解码原图；
//!   前后各 `PRELOAD` 张提前解码，切换时直接显示。
//! - 视频在单张视图里用 `VideoView` 播放；网格里的视频格子显示一帧画面和时长。
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    AnimationExt, App, Bounds, ClickEvent, Context, CursorStyle, Entity, ExternalPaths, FocusHandle, Focusable, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, PathPromptOptions, Pixels, Point, RenderImage, ScrollDelta, ScrollStrategy, ScrollWheelEvent, SharedString, Size, Subscription, Task,
    UniformListScrollHandle, Window, WindowControlArea, actions, div, img, point, prelude::*, px, size, uniform_list,
};

use crate::anim;
use crate::help;
use crate::imageio;
use crate::library::{self, Entry, Kind, Show, SortKey, fmt_bytes};
use crate::macos;
use crate::meta;
use crate::player::{self, VideoView, fmt_time};
use crate::prefs::{self, Prefs};
use crate::search::{SearchBox, SearchEvent};
use crate::theme::{self, z};
use crate::superres;
use crate::thumbcache;
use crate::watch;

actions!(
    iris,
    [
        Open, ToggleFullscreen, Prev, Next, Up, Down, First, Last, Enter, Back, ZoomIn, ZoomOut, ZoomFit, ZoomActual, SortName,
        SortTaken, SortModified, SortSize, ReverseSort, ShowAll, ShowImages, ShowVideos, Find, SelectAll, ClearSelection, ExtendPrev,
        ExtendNext, ExtendUp, ExtendDown, CopyFiles, ToggleSidebar, OpenParent, PlayPause, SeekBack, SeekForward, ToggleMute, SpeedUp, SpeedDown, Trash, UndoTrash,
        Reveal, ToggleInfo, ToggleSuperRes, ToggleInterp, SwitchFocus, TreeOpenStay, ToggleHelp, PageUp, PageDown, ExtendFirst, ExtendLast,
        ExtendPageUp, ExtendPageDown, PanLeft, PanRight, PanUp, PanDown, SeekBackLong, SeekForwardLong, StepBack, StepForward,
        Jump0, Jump1, Jump2, Jump3, Jump4, Jump5, Jump6, Jump7, Jump8, Jump9, ThumbBigger, ThumbSmaller, GoBack, GoForward
    ]
);

/// 视频快退 / 快进的秒数（按住 ⇧ 是长跳）
const SEEK_STEP: f64 = 5.0;
const SEEK_LONG: f64 = 30.0;
/// 前进 / 后退记录最多记多少个文件夹
const HISTORY_MAX: usize = 100;

/// 顶栏高度
pub const BAR_H: f32 = 40.;
/// 网格：格子最小边长（⌘= / ⌘- 在这几档之间切换，默认 168）、间距、边距、文件名高度
pub const CELL_SIZES: &[u32] = &[112, 136, 168, 208, 256];
pub const DEFAULT_CELL: u32 = 168;
const GAP: f32 = 10.;
const PAD: f32 = 16.;
const LABEL_H: f32 = 24.;
/// 缩略图最长边（像素），够 2 倍屏上 180pt 的格子用
const THUMB_PX: u32 = 384;
/// 同时解码的缩略图数量
const THUMB_JOBS: usize = 6;
/// 内存里最多保留的缩略图（约 400 × 0.4MB）
const THUMB_KEEP: usize = 400;
/// 等待队列太长时丢掉最早的请求（多半已经滚出屏幕）
const THUMB_QUEUE_MAX: usize = 300;
/// 原图最多解码到的边长
const FULL_CAP: u32 = 8192;
/// 单张查看时前后各预加载几张
const PRELOAD: usize = 2;
/// 最大放大倍数（屏幕像素 / 原图像素）
const MAX_SCALE: f32 = 32.;
/// 计时调试：环境变量 `IRIS_TIMING=1` 时在终端打印启动、扫描、翻图的耗时
pub static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn timing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("IRIS_TIMING").is_some())
}

fn since_start() -> f64 {
    START.get().map(|t| t.elapsed().as_secs_f64() * 1000.0).unwrap_or(0.0)
}

/// 信息面板宽度
const INFO_W: f32 = 300.;
/// 视频侧栏：宽度、每行高度；窗口比这个窄时自动收起
const SIDE_W: f32 = 260.;
const SIDE_ROW_H: f32 = 62.;
const SIDE_MIN_WINDOW: f32 = 760.;
/// 文件夹树：宽度、每行高度、每层缩进
const TREE_W: f32 = 240.;
const TREE_ROW_H: f32 = 26.;
const TREE_INDENT: f32 = 14.;

/// 文件夹树里显示的一行
#[derive(Clone)]
struct TreeRow {
    path: PathBuf,
    name: String,
    depth: usize,
    has_sub: bool,
}

/// 文件夹树的一个节点；子文件夹在第一次展开时才读
#[derive(Default)]
struct TreeNode {
    /// None 表示还没读过
    children: Option<Vec<library::SubDir>>,
    expanded: bool,
}
/// 图片超分：缩放 / 平移停下这么久之后再算
const SHARP_DELAY_MS: u64 = 150;

/// 图片超分请求：文件、解码图（用指针区分）、裁剪区域（解码图像素）、输出尺寸
#[derive(Clone, PartialEq, Debug)]
struct SharpKey {
    path: PathBuf,
    img: usize,
    crop: (u32, u32, u32, u32),
    out: (u32, u32),
}

/// 图片超分结果：文件、裁剪区域占整张图的比例（x, y, 宽, 高）、放大后的图、GPU 耗时
struct Sharp {
    path: PathBuf,
    frac: [f32; 4],
    img: Arc<RenderImage>,
    gpu_ms: f64,
}

/// 文件夹树里的键盘操作
#[derive(Clone, Copy)]
enum TreeKey {
    Up,
    Down,
    First,
    Last,
    PageUp,
    PageDown,
    /// 展开，已经展开就进到第一个子文件夹
    Right,
    /// 收起，已经收起就回到上一级
    Left,
}

/// 单张看图时 ⇧ + 方向键一次平移舞台的几分之一
const PAN_FRACTION: f32 = 0.2;

/// 底部提示显示多久
const NOTICE_MS: u64 = 3000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Grid,
    Single,
}

enum Thumb {
    Queued,
    Loading,
    /// `dur`：视频的时长；`at`：加载完成的时刻（淡入用）
    Ready { img: Arc<RenderImage>, used: u64, dur: Option<f64>, at: Instant },
    Failed,
}

enum Big {
    Loading,
    Ready { img: Arc<RenderImage>, px: u32, orig: (u32, u32) },
    Failed(String),
}

pub struct Viewer {
    focus: FocusHandle,
    dir: Option<PathBuf>,
    /// 文件夹里的全部文件（已排序）；`entries` 是筛选后显示出来的那些，下标都指 `entries`
    all: Vec<Entry>,
    entries: Vec<Entry>,
    sort: SortKey,
    /// 把默认排序方向反过来
    reverse: bool,
    /// 只看图片 / 只看视频
    show: Show,
    /// 搜索框里的文字
    query: String,
    search: Entity<SearchBox>,
    _search_sub: Subscription,
    /// 网格里多选的文件（空表示只选了当前这一个）；Shift 选一段时的起点
    marked: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    /// 读过的拍摄时间（按修改时间判断是否过期），以及是否正在读
    taken: HashMap<PathBuf, (std::time::SystemTime, Option<i64>)>,
    taken_busy: bool,
    _taken_task: Option<Task<()>>,
    /// 正在移到废纸篓（后台做，期间再按 ⌘⌫ 不理）
    trashing: bool,
    /// 下一帧把焦点还给网格（搜索框按回车 / Esc 之后）
    want_focus: bool,
    /// 看视频时左边的视频列表：是否打开、滚动位置；全屏时鼠标移到左边缘临时滑出
    show_sidebar: bool,
    side_scroll: UniformListScrollHandle,
    peek: bool,
    /// 用 L 打开的不会因为鼠标离开而收回
    peek_pinned: bool,
    /// 上一帧的状态：是否全屏、侧栏怎么显示（调试用）
    fullscreen: bool,
    narrow: bool,
    /// 网格左边的文件夹树：是否显示、根、每个读过的文件夹、滚动位置、下一帧要不要滚到当前文件夹
    show_tree: bool,
    tree_root: Option<PathBuf>,
    tree: HashMap<PathBuf, TreeNode>,
    tree_scroll: UniformListScrollHandle,
    tree_reveal: bool,
    /// 键盘焦点在文件夹树上（Tab 切换）；树里的光标行（None 表示当前文件夹那一行）
    tree_focus: bool,
    tree_cursor: Option<PathBuf>,
    /// 快捷键面板（? 键）
    show_help: bool,
    /// 上一帧网格格子的边长，PageUp / PageDown 算一屏有几行用
    cell: f32,
    side_state: &'static str,
    error: Option<String>,
    mode: Mode,
    selected: usize,
    /// 换文件夹时加一，丢弃过期的后台结果
    generation: u64,
    grid_scroll: UniformListScrollHandle,
    cols: usize,
    thumbs: HashMap<PathBuf, Thumb>,
    thumb_queue: Vec<PathBuf>,
    thumb_jobs: usize,
    tick: u64,
    big: HashMap<PathBuf, Big>,
    /// 正在解码原图的文件
    upgrading: HashSet<PathBuf>,
    /// None 表示适应窗口；否则是「屏幕像素 / 原图像素」
    zoom: Option<f32>,
    /// 图片中心相对舞台中心的偏移
    pan: Point<Pixels>,
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    /// 上一帧的舞台大小和缩放系数，缩放计算要用
    stage: Size<Pixels>,
    /// 当前顶栏高度（全屏看单张时为 0），换算鼠标位置用
    bar_h: Pixels,
    /// 画了多少帧（调试用，确认改外观后有没有重画）
    renders: u64,
    scale_factor: f32,
    title: String,
    video: Entity<VideoView>,
    /// 过渡动画：进入单张 / 回到网格的时刻
    mode_at: Instant,
    /// 切换图片：开始时刻、方向（+1 下一张，-1 上一张）、上一张图和它的位置（交叉淡化用）
    switch_at: Instant,
    switch_dir: f32,
    prev_img: Option<(Arc<RenderImage>, Bounds<Pixels>)>,
    /// 移到废纸篓的记录：每次操作一批（原路径，废纸篓里的路径），⌘Z 按批放回
    trashed: Vec<Vec<(PathBuf, PathBuf)>>,
    /// 底部的提示（文字，序号：每条新提示重新播放出现动画）
    notice: Option<(String, u64)>,
    notice_seq: u64,
    /// 信息面板：是否显示，以及每个文件读到的信息（None 表示正在读）
    show_info: bool,
    infos: HashMap<PathBuf, Option<Vec<meta::Group>>>,
    _notice_timer: Option<Task<()>>,
    _scan: Option<Task<()>>,
    _rescan: Option<Task<()>>,
    /// 监听当前文件夹的变化；换文件夹时丢掉旧的
    _watch: Option<(watch::Watcher, Task<()>)>,
    /// MetalFX 超分开关（S 键），图片和视频共用
    sr_on: bool,
    /// 视频插帧开关（C 键），记在设置里
    interp_on: bool,
    /// 网格格子的最小边长（`CELL_SIZES` 里的一档）
    min_cell: u32,
    /// ⌘[ / ⌘]：去过的文件夹，连同当时选中的文件
    back: Vec<(PathBuf, Option<PathBuf>)>,
    forward: Vec<(PathBuf, Option<PathBuf>)>,
    /// 下一次 `open_path` 是后退 / 前进引起的，不记进历史
    nav_quiet: bool,
    /// 后退 / 前进打开文件夹后要选中的文件（留在网格，不进看图）
    nav_select: Option<PathBuf>,
    /// 图片超分：当前显示的结果、想要的请求、正在等待 / 计算的任务
    sharp: Option<Sharp>,
    sharp_want: Option<SharpKey>,
    _sharp_task: Option<Task<()>>,
    /// 计时调试：是否画过第一帧；翻图的开始时刻
    first_frame_done: bool,
    flip_at: Option<Instant>,
}

impl Focusable for Viewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Viewer {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let p = prefs::load();
        let search = cx.new(SearchBox::new);
        let sub = cx.subscribe(&search, |v, _, ev: &SearchEvent, cx| match ev {
            SearchEvent::Changed(q) => v.set_query(q.clone(), cx),
            SearchEvent::Cancel => {
                v.search.update(cx, |s, cx| s.set_text("", cx));
                v.set_query(String::new(), cx);
                v.want_focus = true;
                cx.notify();
            }
            SearchEvent::Done => {
                v.want_focus = true;
                cx.notify();
            }
        });
        Viewer {
            focus: cx.focus_handle(),
            dir: None,
            all: Vec::new(),
            entries: Vec::new(),
            sort: p.sort,
            reverse: p.reverse,
            show: p.show,
            query: String::new(),
            search,
            _search_sub: sub,
            marked: HashSet::new(),
            anchor: None,
            taken: HashMap::new(),
            taken_busy: false,
            _taken_task: None,
            trashing: false,
            want_focus: false,
            show_sidebar: p.sidebar,
            side_scroll: UniformListScrollHandle::new(),
            peek: false,
            peek_pinned: false,
            fullscreen: false,
            narrow: false,
            show_tree: p.tree,
            tree_root: None,
            tree: HashMap::new(),
            tree_scroll: UniformListScrollHandle::new(),
            tree_reveal: false,
            tree_focus: false,
            tree_cursor: None,
            show_help: false,
            cell: p.cell as f32,
            min_cell: p.cell,
            back: Vec::new(),
            forward: Vec::new(),
            nav_quiet: false,
            nav_select: None,
            side_state: "无",
            error: None,
            mode: Mode::Grid,
            selected: 0,
            generation: 0,
            grid_scroll: UniformListScrollHandle::new(),
            cols: 1,
            thumbs: HashMap::new(),
            thumb_queue: Vec::new(),
            thumb_jobs: 0,
            tick: 0,
            big: HashMap::new(),
            upgrading: HashSet::new(),
            zoom: None,
            pan: Point::default(),
            drag: None,
            stage: size(px(1200.), px(800.)),
            bar_h: px(BAR_H),
            renders: 0,
            scale_factor: 2.0,
            title: String::new(),
            video: cx.new(|cx| VideoView::new(p.interp, cx)),
            mode_at: anim::done(),
            switch_at: anim::done(),
            switch_dir: 1.0,
            prev_img: None,
            trashed: Vec::new(),
            notice: None,
            notice_seq: 0,
            show_info: false,
            infos: HashMap::new(),
            _notice_timer: None,
            _scan: None,
            _rescan: None,
            _watch: None,
            sr_on: true,
            interp_on: p.interp,
            sharp: None,
            sharp_want: None,
            _sharp_task: None,
            first_frame_done: false,
            flip_at: None,
        }
    }

    /// 调试用：当前状态的一行描述
    pub fn debug_state(&self, cx: &App) -> String {
        let name = self.entries.get(self.selected).map(|e| e.name.as_str()).unwrap_or("-");
        let v = self.video.read(cx);
        let ready = self.thumbs.values().filter(|t| matches!(t, Thumb::Ready { .. })).count();
        let sharp = self.sharp.as_ref().map(|s| format!("{:.2?}", s.frac)).unwrap_or_else(|| "无".into());
        let mut marked: Vec<&str> = self.entries.iter().filter(|e| self.marked.contains(&e.path)).map(|e| e.name.as_str()).collect();
        if marked.len() > 6 {
            marked.truncate(6);
            marked.push("…");
        }
        let order: Vec<&str> = self.entries.iter().take(8).map(|e| e.name.as_str()).collect();
        let tree: Vec<String> = self
            .tree_rows()
            .iter()
            .take(12)
            .map(|r| {
                let mark = if Some(&r.path) == self.dir.as_ref() { "*" } else { "" };
                let open = if self.tree.get(&r.path).is_some_and(|n| n.expanded) { "▾" } else if r.has_sub { "▸" } else { "" };
                format!("{}{open}{mark}{}", "  ".repeat(r.depth), r.name)
            })
            .collect();
        let cursor = self.tree_focus.then(|| {
            let rows = self.tree_rows();
            rows.get(self.tree_cursor_index(&rows)).map(|r| r.name.clone()).unwrap_or_default()
        });
        format!(
            "renders={} mode={:?} dir={:?} 后退={} 前进={} 格子={}/{} 全屏={} 侧栏={} 树焦点={cursor:?} 面板={} pan={:?} tree={tree:?} n={}/{} sort={}{} show={} q={:?} order={order:?} marked={}{:?} selected={} {name} zoom={:?} sharp={sharp} thumbs={ready} video={}",
            self.renders,
            self.mode,
            self.dir.as_ref().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            self.back.len(),
            self.forward.len(),
            self.min_cell,
            self.cols,
            self.fullscreen,
            self.side_state,
            self.show_help,
            (f32::from(self.pan.x).round(), f32::from(self.pan.y).round()),
            self.entries.len(),
            self.all.len(),
            self.sort.id(),
            if self.reverse { "↺" } else { "" },
            self.show.id(),
            self.query,
            self.marked.len(),
            marked,
            self.selected,
            self.zoom,
            v.debug_state()
        )
    }

    /// 视频数字键：0 回到开头，1~9 跳到 10%~90%
    fn jump(&mut self, n: u8, cx: &mut Context<Self>) {
        self.video.update(cx, |p, cx| p.seek_fraction(n as f64 / 10., cx));
    }

    fn current_is_video(&self) -> bool {
        self.entries.get(self.selected).is_some_and(|e| e.kind == Kind::Video)
    }

    /// 让播放器跟上当前状态：单张视图选中视频时播放它，否则关掉（顺便记下播放位置）
    fn sync_video(&mut self, cx: &mut Context<Self>) {
        let want = match self.mode {
            Mode::Single => self.entries.get(self.selected).filter(|e| e.kind == Kind::Video).map(|e| e.path.clone()),
            Mode::Grid => None,
        };
        // 切换时先放大显示缩略图，等第一帧出来再换成视频画面
        let poster = want.as_deref().and_then(|p| self.thumb(p));
        self.video.update(cx, |v, cx| {
            if v.path() == want.as_deref() {
                return;
            }
            match &want {
                Some(p) => {
                    v.open(p, cx);
                    v.set_poster(poster, cx);
                }
                None => v.close(cx),
            }
        });
    }

    // ------------------------------------------------------------------ 文件夹树

    /// 后台读一个文件夹的子文件夹（展开、刷新时）；读完更新树
    fn load_tree(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.tree.entry(dir.clone()).or_default();
        cx.spawn(async move |this, cx| {
            let d = dir.clone();
            let res = cx.background_executor().spawn(async move { library::subdirs(&d) }).await;
            this.update(cx, |v, cx| {
                let node = v.tree.entry(dir).or_default();
                node.children = Some(res.unwrap_or_default());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 展开从根到当前文件夹的每一层，并滚到当前文件夹
    fn reveal_in_tree(&mut self, cx: &mut Context<Self>) {
        let (Some(root), Some(dir)) = (self.tree_root.clone(), self.dir.clone()) else { return };
        let Ok(rel) = dir.strip_prefix(&root) else { return };
        let mut chain = vec![root.clone()];
        let mut p = root;
        for c in rel.components() {
            p = p.join(c);
            chain.push(p.clone());
        }
        // 展开上面每一层；当前文件夹本身只读一下（知道有没有子文件夹），不自动展开，免得点来点去树越来越乱
        let last = chain.len() - 1;
        for (i, p) in chain.into_iter().enumerate() {
            let node = self.tree.entry(p.clone()).or_default();
            if i < last || last == 0 {
                node.expanded = true;
            }
            if node.children.is_none() {
                self.load_tree(p, cx);
            }
        }
        self.tree_reveal = true;
    }

    /// 树里看得见的行
    fn tree_rows(&self) -> Vec<TreeRow> {
        fn walk(v: &Viewer, row: TreeRow, out: &mut Vec<TreeRow>) {
            let (path, depth) = (row.path.clone(), row.depth);
            out.push(row);
            if let Some(TreeNode { expanded: true, children: Some(kids) }) = v.tree.get(&path) {
                for k in kids {
                    walk(v, TreeRow { path: k.path.clone(), name: k.name.clone(), depth: depth + 1, has_sub: k.has_sub }, out);
                }
            }
        }
        let mut out = Vec::new();
        if let Some(r) = &self.tree_root {
            let name = r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| r.display().to_string());
            // 根读过了才知道有没有子文件夹；没读过先当作有
            let has_sub = self.tree.get(r).and_then(|n| n.children.as_ref()).is_none_or(|k| !k.is_empty());
            walk(self, TreeRow { path: r.clone(), name, depth: 0, has_sub }, &mut out);
        }
        out
    }

    /// 点三角：展开 / 收起（展开时重新读一遍，顺便刷新）
    fn toggle_tree_node(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        let node = self.tree.entry(p.clone()).or_default();
        node.expanded = !node.expanded;
        if node.expanded {
            self.load_tree(p, cx);
        }
        cx.notify();
    }

    /// 点文件夹名：在网格里打开它
    fn open_tree_dir(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        if self.dir.as_ref() == Some(&p) {
            return;
        }
        self.open_path(&p, cx);
    }

    /// 树的根往上一层（当前打开的文件夹不变）
    fn tree_up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.tree_root.as_ref().and_then(|r| r.parent()).map(Path::to_path_buf) else { return };
        self.tree_root = Some(parent);
        self.reveal_in_tree(cx);
        cx.notify();
    }

    /// ⌘↑：打开上一级文件夹
    fn open_parent(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.dir.as_ref().and_then(|d| d.parent()).map(Path::to_path_buf) else { return };
        if self.mode != Mode::Grid {
            self.set_mode(Mode::Grid, cx);
        }
        self.open_path(&parent, cx);
    }

    /// ⌘[ / ⌘]：回到上一个 / 下一个去过的文件夹（已经不存在的跳过），选中当时选的文件
    fn go_history(&mut self, back: bool, cx: &mut Context<Self>) {
        let here = self.dir.clone().map(|d| (d, self.entries.get(self.selected).map(|e| e.path.clone())));
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        let target = loop {
            match from.pop() {
                Some((d, sel)) if d.is_dir() => break Some((d, sel)),
                Some(_) => continue,
                None => break None,
            }
        };
        let Some((dir, sel)) = target else {
            self.show_notice(if back { "没有可以后退的文件夹" } else { "没有可以前进的文件夹" }, cx);
            return;
        };
        if let Some(h) = here {
            to.push(h);
        }
        if self.mode != Mode::Grid {
            self.set_mode(Mode::Grid, cx);
        }
        self.nav_quiet = true;
        self.nav_select = sel;
        self.open_path(&dir, cx);
    }

    /// 网格按宽度能放几列
    fn grid_cols(&self) -> usize {
        let width = f32::from(self.stage.width);
        (((width - 2. * PAD + GAP) / (self.min_cell as f32 + GAP)).floor() as usize).max(1)
    }

    /// ⌘= / ⌘-：缩略图换大一档 / 小一档，选中的那个留在视野里
    fn resize_thumbs(&mut self, dir: i32, cx: &mut Context<Self>) {
        let i = CELL_SIZES.iter().position(|c| *c >= self.min_cell).unwrap_or(2);
        let j = (i as i32 + dir).clamp(0, CELL_SIZES.len() as i32 - 1) as usize;
        if j == i && CELL_SIZES[i] == self.min_cell {
            self.show_notice(if dir > 0 { "缩略图已经最大" } else { "缩略图已经最小" }, cx);
            return;
        }
        self.min_cell = CELL_SIZES[j];
        self.cols = self.grid_cols();
        self.grid_scroll.scroll_to_item(self.selected / self.cols.max(1), ScrollStrategy::Center);
        self.save_prefs();
        self.show_notice(format!("缩略图大小 {} / {}", j + 1, CELL_SIZES.len()), cx);
    }

    // ------------------------------------------------------------------ 文件夹树：键盘

    /// 光标在第几行：没设过或那一行已经看不见时落在当前文件夹，再不行落在根
    fn tree_cursor_index(&self, rows: &[TreeRow]) -> usize {
        let find = |p: Option<&PathBuf>| p.and_then(|p| rows.iter().position(|r| &r.path == p));
        find(self.tree_cursor.as_ref()).or_else(|| find(self.dir.as_ref())).unwrap_or(0)
    }

    /// 有没有子文件夹：读过了以读到的为准，没读过看父文件夹读的时候的判断
    fn row_has_sub(&self, row: &TreeRow) -> bool {
        match self.tree.get(&row.path).and_then(|n| n.children.as_ref()) {
            Some(k) => !k.is_empty(),
            None => row.has_sub,
        }
    }

    /// 把光标移到第 `i` 行，并让它露出来（往上移贴顶，往下移贴底，看得见就不滚）
    fn tree_move_to(&mut self, i: usize, rows: &[TreeRow], cx: &mut Context<Self>) {
        let Some(r) = rows.get(i) else { return };
        let old = self.tree_cursor_index(rows);
        self.tree_cursor = Some(r.path.clone());
        self.tree_scroll.scroll_to_item(i, if i < old { ScrollStrategy::Top } else { ScrollStrategy::Bottom });
        cx.notify();
    }

    /// Tab：键盘焦点在网格和文件夹树之间切换；树收起着就先打开
    fn switch_focus(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Grid || self.dir.is_none() {
            return;
        }
        if self.tree_focus {
            self.tree_focus = false;
            cx.notify();
            return;
        }
        if self.narrow {
            self.show_notice("窗口太窄放不下文件夹树，把窗口拉宽一些再按 Tab", cx);
            return;
        }
        if !self.show_tree {
            self.show_tree = true;
            self.save_prefs();
        }
        self.tree_focus = true;
        // 光标从当前文件夹开始
        self.tree_cursor = self.dir.clone();
        self.tree_reveal = true;
        cx.notify();
    }

    fn tree_key(&mut self, key: TreeKey, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        if rows.is_empty() {
            return;
        }
        let i = self.tree_cursor_index(&rows);
        let last = rows.len() - 1;
        // 一屏能放几行（减去树顶上的标题栏）
        let page = ((f32::from(self.stage.height) - 32.) / z(TREE_ROW_H)).floor().max(1.) as usize;
        let row = rows[i].clone();
        let expanded = self.tree.get(&row.path).is_some_and(|n| n.expanded);
        match key {
            TreeKey::Up => self.tree_move_to(i.saturating_sub(1), &rows, cx),
            TreeKey::Down => self.tree_move_to((i + 1).min(last), &rows, cx),
            TreeKey::First => self.tree_move_to(0, &rows, cx),
            TreeKey::Last => self.tree_move_to(last, &rows, cx),
            TreeKey::PageUp => self.tree_move_to(i.saturating_sub(page), &rows, cx),
            TreeKey::PageDown => self.tree_move_to((i + page).min(last), &rows, cx),
            TreeKey::Right if !expanded => {
                if self.row_has_sub(&row) {
                    self.toggle_tree_node(row.path, cx);
                }
            }
            TreeKey::Right => {
                if rows.get(i + 1).is_some_and(|r| r.depth > row.depth) {
                    self.tree_move_to(i + 1, &rows, cx);
                }
            }
            TreeKey::Left if expanded && self.row_has_sub(&row) => self.toggle_tree_node(row.path, cx),
            TreeKey::Left if row.depth > 0 => {
                if let Some(p) = rows[..i].iter().rposition(|r| r.depth < row.depth) {
                    self.tree_move_to(p, &rows, cx);
                }
            }
            // 已经在根上：树的根往上一层，光标停在新的根
            TreeKey::Left => {
                if self.tree_root.as_ref().and_then(|r| r.parent()).is_some() {
                    self.tree_up(cx);
                    self.tree_reveal = false;
                    self.tree_cursor = self.tree_root.clone();
                    self.tree_scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
            }
        }
    }

    /// 树里按回车 / 空格：打开光标所在的文件夹；回车顺便把焦点交回网格
    fn tree_open(&mut self, stay: bool, cx: &mut Context<Self>) {
        let rows = self.tree_rows();
        let Some(row) = rows.get(self.tree_cursor_index(&rows)) else { return };
        let p = row.path.clone();
        self.tree_cursor = Some(p.clone());
        self.open_tree_dir(p, cx);
        if !stay {
            self.tree_focus = false;
        }
        cx.notify();
    }

    /// 当前列表里第 `i` 个文件是第几个视频
    fn video_pos(&self, i: usize) -> Option<usize> {
        (self.entries.get(i)?.kind == Kind::Video).then(|| self.entries[..i].iter().filter(|e| e.kind == Kind::Video).count())
    }

    /// 侧栏滚到正在播放的视频
    fn scroll_side(&self) {
        if let Some(pos) = self.video_pos(self.selected) {
            self.side_scroll.scroll_to_item(pos, ScrollStrategy::Center);
        }
    }

    /// L：开关视频侧栏；全屏时是临时滑出 / 收回
    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Grid {
            self.show_tree = !self.show_tree;
            self.tree_focus &= self.show_tree;
            self.save_prefs();
            if self.show_tree {
                self.tree_reveal = true;
                if self.narrow {
                    self.show_notice("窗口太窄，文件夹树已自动收起，把窗口拉宽一些就会出现", cx);
                }
            }
            cx.notify();
            return;
        }
        if self.fullscreen {
            self.peek = !self.peek;
            self.peek_pinned = self.peek;
        } else {
            self.show_sidebar = !self.show_sidebar;
            self.save_prefs();
            if self.show_sidebar && self.narrow {
                self.show_notice("窗口太窄，视频列表已自动收起，把窗口拉宽一些就会出现", cx);
            }
        }
        self.scroll_side();
        cx.notify();
    }

    // ------------------------------------------------------------------ 打开

    /// 打开文件夹，或者打开一个文件（载入它所在的文件夹并直接查看它）
    pub fn open_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some((dir, file)) = library::resolve(path) else {
            self.error = Some(format!("打不开：{}", path.display()));
            cx.notify();
            return;
        };
        let quiet = std::mem::take(&mut self.nav_quiet);
        let keep = self.nav_select.take();
        if let Some(old) = self.dir.clone().filter(|o| *o != dir) {
            if !quiet {
                let sel = self.entries.get(self.selected).map(|e| e.path.clone());
                self.back.push((old, sel));
                if self.back.len() > HISTORY_MAX {
                    self.back.remove(0);
                }
                self.forward.clear();
            }
        }
        self.clear_images(cx);
        self.generation += 1;
        let generation = self.generation;
        self.dir = Some(dir.clone());
        // 打开的文件夹不在当前树里就以它为根；在树里就展开到它
        if self.tree_root.as_ref().is_none_or(|r| !dir.starts_with(r)) {
            self.tree_root = Some(dir.clone());
        }
        self.reveal_in_tree(cx);
        self.all.clear();
        self.entries.clear();
        self.marked.clear();
        self.anchor = None;
        self.trashed.clear();
        self.query.clear();
        self.search.update(cx, |s, cx| s.set_text("", cx));
        self.error = None;
        self.mode = Mode::Grid;
        self.selected = 0;
        self.sync_video(cx);
        self._rescan = None;
        self.start_watch(&dir, cx);
        cx.notify();
        self._scan = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { library::scan(&dir) })
                .await;
            this.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                match res {
                    Ok(entries) => {
                        if timing() {
                            eprintln!("timing scan: {} 个文件，启动后 {:.1} ms", entries.len(), since_start());
                        }
                        // 打开的文件被「只看图片 / 视频」筛掉了：先显示全部
                        if let Some(e) = file.as_ref().and_then(|f| entries.iter().find(|e| &e.path == f)) {
                            if !library::matches(e, v.show, "") {
                                v.show = Show::All;
                            }
                        }
                        v.selected = 0;
                        v.apply_entries(entries, file.clone().or(keep), cx);
                        if file.is_some() && v.entries.get(v.selected).map(|e| &e.path) == file.as_ref() {
                            v.set_mode(Mode::Single, cx);
                        }
                        v.grid_scroll.scroll_to_item(v.selected / v.cols.max(1), ScrollStrategy::Top);
                    }
                    Err(e) => v.error = Some(format!("读取文件夹失败：{e}")),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn prompt_open(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: true, multiple: false, prompt: Some("打开".into()) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.first() {
                    this.update(cx, |v, cx| v.open_path(p, cx)).ok();
                }
            }
        })
        .detach();
    }

    /// 换文件夹时释放所有图片（包括 GPU 图集里的纹理）
    fn clear_images(&mut self, cx: &mut Context<Self>) {
        for (_, t) in self.thumbs.drain() {
            if let Thumb::Ready { img, .. } = t {
                cx.drop_image(img, None);
            }
        }
        for (_, b) in self.big.drain() {
            if let Big::Ready { img, .. } = b {
                cx.drop_image(img, None);
            }
        }
        self.thumb_queue.clear();
        // 旧文件夹还在跑的任务回来时会因为 generation 不同被丢弃，名额直接归还
        self.thumb_jobs = 0;
        self.upgrading.clear();
    }

    /// 换排序方式；再点一次当前的方式就反过来
    fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort == key {
            self.reverse = !self.reverse;
        } else {
            self.sort = key;
            self.reverse = false;
        }
        self.save_prefs();
        self.relist(cx);
        self.grid_scroll.scroll_to_item(self.selected / self.cols.max(1), ScrollStrategy::Top);
    }

    fn reverse_sort(&mut self, cx: &mut Context<Self>) {
        self.set_sort(self.sort, cx);
    }

    fn set_show(&mut self, show: Show, cx: &mut Context<Self>) {
        if self.show == show {
            return;
        }
        self.show = show;
        self.save_prefs();
        self.relist(cx);
        self.grid_scroll.scroll_to_item(self.selected / self.cols.max(1), ScrollStrategy::Top);
    }

    fn set_query(&mut self, q: String, cx: &mut Context<Self>) {
        if self.query == q {
            return;
        }
        self.query = q;
        // 搜索只在网格里用
        if self.mode == Mode::Single {
            self.set_mode(Mode::Grid, cx);
        }
        self.relist(cx);
        self.grid_scroll.scroll_to_item(self.selected / self.cols.max(1), ScrollStrategy::Top);
    }

    fn save_prefs(&self) {
        prefs::save(&Prefs {
            sort: self.sort,
            reverse: self.reverse,
            show: self.show,
            sidebar: self.show_sidebar,
            tree: self.show_tree,
            look: theme::look(),
            interp: self.interp_on,
            cell: self.min_cell,
        });
    }

    /// 排序方式或筛选条件变了：用现有的文件重新排一遍
    fn relist(&mut self, cx: &mut Context<Self>) {
        let all = std::mem::take(&mut self.all);
        self.apply_entries(all, None, cx);
    }

    /// 按拍摄时间排序时，后台读还没读过的图片的 EXIF 时间，读完重新排
    fn ensure_taken(&mut self, cx: &mut Context<Self>) {
        if self.taken_busy || self.sort != SortKey::Taken {
            return;
        }
        let todo: Vec<(PathBuf, std::time::SystemTime)> = self
            .all
            .iter()
            .filter(|e| e.kind == Kind::Image && self.taken.get(&e.path).is_none_or(|(m, _)| *m != e.mtime))
            .map(|e| (e.path.clone(), e.mtime))
            .collect();
        if todo.is_empty() {
            return;
        }
        self.taken_busy = true;
        self._taken_task = Some(cx.spawn(async move |this, cx| {
            let t = Instant::now();
            let n = todo.len();
            let got = cx.background_executor().spawn(async move { read_taken(todo) }).await;
            this.update(cx, |v, cx| {
                if timing() {
                    eprintln!("timing taken: {n} 张图片的拍摄时间 {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                }
                v.taken_busy = false;
                for (p, m, t) in got {
                    v.taken.insert(p, (m, t));
                }
                v.relist(cx);
            })
            .ok();
        }));
    }

    /// 文件夹里有变化就重新扫描（FSEvents 已经把 0.3 秒内的变化合成一批）
    fn start_watch(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self._watch = None;
        let Some((watcher, mut rx)) = watch::Watcher::new(dir) else { return };
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                // 批量拷贝时信号会连着来：等一小会儿，把攒下的一起处理
                cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                while rx.try_recv().is_ok() {}
                if this.update(cx, |v, cx| v.rescan(None, cx)).is_err() {
                    break;
                }
            }
        });
        self._watch = Some((watcher, task));
    }

    /// 后台重新扫描当前文件夹（文件夹内容变了、撤销删除之后）；`prefer` 是扫描完要选中的文件
    fn rescan(&mut self, prefer: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(dir) = self.dir.clone() else { return };
        let generation = self.generation;
        self._rescan = Some(cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { library::scan(&dir) }).await;
            this.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                // 子文件夹可能也变了（新建、改名、删除）
                if let Some(d) = v.dir.clone() {
                    if v.tree.get(&d).is_some_and(|n| n.children.is_some()) {
                        v.load_tree(d, cx);
                    }
                }
                match res {
                    Ok(entries) => v.apply_entries(entries, prefer, cx),
                    // 文件夹本身没了
                    Err(e) => {
                        v.error = Some(format!("读取文件夹失败：{e}"));
                        v.apply_entries(Vec::new(), None, cx);
                    }
                }
            })
            .ok();
        }));
    }

    /// 换上新的文件列表，尽量保持选中的文件不变；没了的、改过的文件释放掉它的图
    /// 换上新的文件列表（全部文件），排序、筛选，尽量保持选中的文件不变；没了的、改过的文件释放掉它的图
    fn apply_entries(&mut self, mut all: Vec<Entry>, prefer: Option<PathBuf>, cx: &mut Context<Self>) {
        for e in &mut all {
            e.taken = self.taken.get(&e.path).filter(|(m, _)| *m == e.mtime).and_then(|(_, t)| *t);
        }
        library::sort(&mut all, self.sort, self.reverse);
        let fresh: HashMap<&Path, (u64, std::time::SystemTime)> = all.iter().map(|e| (e.path.as_path(), (e.size, e.mtime))).collect();
        let stale: Vec<PathBuf> = self
            .all
            .iter()
            .filter(|e| fresh.get(e.path.as_path()) != Some(&(e.size, e.mtime)))
            .map(|e| e.path.clone())
            .collect();
        for p in &stale {
            if let Some(Thumb::Ready { img, .. }) = self.thumbs.remove(p) {
                cx.drop_image(img, None);
            }
            if let Some(Big::Ready { img, .. }) = self.big.remove(p) {
                cx.drop_image(img, None);
            }
            self.thumb_queue.retain(|q| q != p);
            self.infos.remove(p);
        }
        let old = self.entries.get(self.selected).map(|e| e.path.clone());
        let want = prefer.or_else(|| old.clone());
        self.all = all;
        let (show, query) = (self.show, self.query.as_str());
        self.entries = self.all.iter().filter(|e| library::matches(e, show, query)).cloned().collect();
        // 多选里被筛掉或者已经没了的文件去掉，免得对看不见的文件操作
        let visible: HashSet<&Path> = self.entries.iter().map(|e| e.path.as_path()).collect();
        self.marked.retain(|p| visible.contains(p.as_path()));
        self.selected = match want.and_then(|w| self.entries.iter().position(|e| e.path == w)) {
            Some(i) => i,
            // 选中的文件没了：停在原来的位置（也就是它后面那个）
            None => self.selected.min(self.entries.len().saturating_sub(1)),
        };
        let now = self.entries.get(self.selected).map(|e| e.path.clone());
        if self.entries.is_empty() && self.mode == Mode::Single {
            self.mode = Mode::Grid;
        }
        if self.mode == Mode::Single {
            // 当前这张换了或者文件被改了才重置缩放
            if now != old || now.as_ref().is_some_and(|p| stale.contains(p)) {
                self.reset_view();
                self.prev_img = None;
            }
            self.ensure_big(cx);
        }
        self.sync_video(cx);
        self.ensure_taken(cx);
        cx.notify();
    }

    fn show_notice(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notice_seq += 1;
        self.notice = Some((text.into(), self.notice_seq));
        self._notice_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(NOTICE_MS)).await;
            this.update(cx, |v, cx| {
                v.notice = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// 要操作的文件：网格里多选了就是选中的那些，否则是当前这一个
    fn chosen(&self) -> Vec<Entry> {
        if self.mode == Mode::Grid && !self.marked.is_empty() {
            self.entries.iter().filter(|e| self.marked.contains(&e.path)).cloned().collect()
        } else {
            self.entries.get(self.selected).cloned().into_iter().collect()
        }
    }

    /// ⌘⌫：把选中的文件移到废纸篓（后台做），列表里去掉
    fn trash_selected(&mut self, cx: &mut Context<Self>) {
        let list = self.chosen();
        if list.is_empty() || self.trashing {
            return;
        }
        // 正在播放的视频先关掉（顺便记下位置）
        if self.video.read(cx).path().is_some_and(|p| list.iter().any(|e| e.path == p)) {
            self.video.update(cx, |v, cx| v.close(cx));
        }
        self.trashing = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let res: Vec<(Entry, Result<PathBuf, String>)> =
                cx.background_executor().spawn(async move { list.into_iter().map(|e| { let r = macos::trash(&e.path); (e, r) }).collect() }).await;
            this.update(cx, |v, cx| v.trash_done(res, generation, cx)).ok();
        })
        .detach();
    }

    fn trash_done(&mut self, res: Vec<(Entry, Result<PathBuf, String>)>, generation: u64, cx: &mut Context<Self>) {
        self.trashing = false;
        let mut batch = Vec::new();
        let mut errors = Vec::new();
        for (e, r) in &res {
            match r {
                Ok(to) => batch.push((e.path.clone(), to.clone())),
                Err(err) => errors.push(format!("「{}」{err}", e.name)),
            }
        }
        let done = batch.len();
        if done > 0 {
            let gone: HashSet<PathBuf> = batch.iter().map(|(p, _)| p.clone()).collect();
            self.trashed.push(batch);
            if self.generation == generation {
                self.marked.clear();
                let rest: Vec<Entry> = self.all.iter().filter(|x| !gone.contains(&x.path)).cloned().collect();
                self.apply_entries(rest, None, cx);
            }
        }
        let text = match (done, errors.len()) {
            (1, 0) => format!("已把「{}」移到废纸篓　⌘Z 撤销", res[0].0.name),
            (n, 0) => format!("已把 {n} 个文件移到废纸篓　⌘Z 撤销"),
            (0, _) => format!("移到废纸篓失败：{}", errors[0]),
            (n, m) => format!("{n} 个已移到废纸篓，{m} 个失败：{}", errors[0]),
        };
        self.show_notice(text, cx);
    }

    /// ⌘Z：把最近一次移到废纸篓的文件放回去
    fn undo_trash(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = self.trashed.pop() else {
            self.show_notice("没有可以撤销的操作", cx);
            return;
        };
        let mut back = Vec::new();
        let mut errors = Vec::new();
        for (orig, from) in &batch {
            let name = orig.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match macos::put_back(from, orig) {
                Ok(()) => back.push(orig.clone()),
                Err(err) => errors.push(format!("「{name}」{err}")),
            }
        }
        // 放回的文件在当前文件夹里就重新扫描，选中第一个，多个的话一起选上
        let here: Vec<PathBuf> = back.iter().filter(|p| p.parent() == self.dir.as_deref()).cloned().collect();
        if !here.is_empty() {
            if here.len() > 1 && self.mode == Mode::Grid {
                self.marked = here.iter().cloned().collect();
            }
            self.rescan(here.first().cloned(), cx);
        }
        let text = match (back.len(), errors.len()) {
            (1, 0) => format!("已放回「{}」", back[0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            (n, 0) => format!("已放回 {n} 个文件"),
            (0, _) => format!("放回失败：{}", errors[0]),
            (n, m) => format!("放回 {n} 个，{m} 个失败：{}", errors[0]),
        };
        self.show_notice(text, cx);
    }

    fn reveal_selected(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.chosen().into_iter().map(|e| e.path).collect();
        if !paths.is_empty() {
            macos::reveal(&paths);
        } else if let Some(d) = &self.dir {
            macos::reveal(std::slice::from_ref(d));
        }
        cx.notify();
    }

    /// ⌘C：把选中的文件放到剪贴板
    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.chosen().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            return;
        }
        if macos::copy_files(&paths) {
            let what = if paths.len() == 1 { "已复制文件".to_string() } else { format!("已复制 {} 个文件", paths.len()) };
            self.show_notice(format!("{what}，可以粘贴到 Finder 或聊天窗口"), cx);
        } else {
            self.show_notice("复制失败", cx);
        }
    }

    fn toggle_info(&mut self, cx: &mut Context<Self>) {
        self.show_info = !self.show_info;
        cx.notify();
    }

    /// 后台读取选中文件的信息
    fn request_info(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(self.selected).cloned() else { return };
        if self.infos.contains_key(&e.path) {
            return;
        }
        self.infos.insert(e.path.clone(), None);
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let path = e.path.clone();
            let groups = cx.background_executor().spawn(async move { meta::read(&e) }).await;
            this.update(cx, |v, cx| {
                if v.generation == generation && v.infos.contains_key(&path) {
                    v.infos.insert(path, Some(groups));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn info_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = self.entries.get(self.selected).and_then(|e| self.infos.get(&e.path));
        let body = match groups {
            Some(Some(groups)) => div().flex().flex_col().gap_4().children(groups.iter().map(|(title, rows)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_xs().text_color(theme::accent()).pb_1().child(*title))
                    .children(rows.iter().map(|(k, v)| {
                        div()
                            .flex()
                            .gap_3()
                            .text_xs()
                            .child(div().w(px(56.)).flex_shrink_0().text_color(theme::faint()).child(*k))
                            .child(div().flex_1().min_w_0().text_color(theme::text()).child(v.clone()))
                    }))
            })),
            Some(None) => div().text_xs().text_color(theme::faint()).child("正在读取…"),
            None => div().text_xs().text_color(theme::faint()).child(if self.entries.is_empty() { "没有选中文件" } else { "" }),
        };
        div()
            .id("info")
            .w(px(z(INFO_W)))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(theme::bar())
            .border_l_1()
            .border_color(theme::border())
            .p_4()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .pb_3()
                    .child(div().text_sm().text_color(theme::text()).child("信息"))
                    .child(button("info-close".into(), "关闭", false).on_click(cx.listener(|v, _, _, cx| v.toggle_info(cx)))),
            )
            .child(body)
    }

    /// S 键：开关超分。视频立即生效；图片在放大超过 1.15 倍时生效
    fn toggle_superres(&mut self, cx: &mut Context<Self>) {
        self.sr_on = !self.sr_on;
        let on = self.sr_on;
        self.video.update(cx, |p, cx| p.set_superres(on, cx));
        if !self.current_is_video() {
            self.show_notice(if on { "超分：开（放大到超过 115% 时用 MetalFX 处理看得见的部分）" } else { "超分：关" }, cx);
        }
        cx.notify();
    }

    /// C 键：开关视频插帧，记在设置里
    fn toggle_interp(&mut self, cx: &mut Context<Self>) {
        self.interp_on = !self.interp_on;
        let on = self.interp_on;
        self.save_prefs();
        self.video.update(cx, |p, cx| p.set_interp(on, cx));
        if !self.current_is_video() {
            self.show_notice(if on { "插帧：开（看视频时生效）" } else { "插帧：关" }, cx);
        }
        cx.notify();
    }

    /// 现在应该做的图片超分：放大后图片的每个像素在屏幕上超过 1.15 个像素时，处理屏幕上看得见的那一块
    fn sharp_request(&self) -> Option<(SharpKey, Arc<RenderImage>, (u32, u32))> {
        if !self.sr_on || self.mode != Mode::Single {
            return None;
        }
        let e = self.entries.get(self.selected)?;
        let Some(Big::Ready { img, .. }) = self.big.get(&e.path) else { return None };
        // 动图每帧都在变，不处理
        if img.frame_count() > 1 {
            return None;
        }
        let dec = img.size(0);
        let (dw, dh) = (dec.width.0.max(1) as u32, dec.height.0.max(1) as u32);
        let (_, b) = self.shown_image()?;
        let (bw, bh) = (f32::from(b.size.width), f32::from(b.size.height));
        if bw <= 0. || bh <= 0. {
            return None;
        }
        let magnify = bw * self.scale_factor / dw as f32;
        // 看得见的部分占整张图的比例
        let (sw, sh) = (f32::from(self.stage.width), f32::from(self.stage.height));
        let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let fx0 = (-ox / bw).clamp(0., 1.);
        let fx1 = ((sw - ox) / bw).clamp(0., 1.);
        let fy0 = (-oy / bh).clamp(0., 1.);
        let fy1 = ((sh - oy) / bh).clamp(0., 1.);
        let x0 = (fx0 * dw as f32).floor() as u32;
        let x1 = ((fx1 * dw as f32).ceil() as u32).min(dw);
        let y0 = (fy0 * dh as f32).floor() as u32;
        let y1 = ((fy1 * dh as f32).ceil() as u32).min(dh);
        if x1 <= x0 + 1 || y1 <= y0 + 1 {
            return None;
        }
        let crop = (x0, y0, x1 - x0, y1 - y0);
        let out = superres::image_target((crop.2, crop.3), magnify)?;
        let key = SharpKey { path: e.path.clone(), img: Arc::as_ptr(img) as usize, crop, out };
        Some((key, img.clone(), (dw, dh)))
    }

    fn clear_sharp(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = self.sharp.take() {
            cx.drop_image(s.img, None);
        }
    }

    /// 每次渲染时检查：看得见的区域或放大倍数变了，就在停下一会儿之后重新超分
    fn update_sharp(&mut self, cx: &mut Context<Self>) {
        let req = self.sharp_request();
        let key = req.as_ref().map(|r| r.0.clone());
        // 换了图（或者关掉了）：旧结果不能再显示
        if self.sharp.as_ref().is_some_and(|s| key.as_ref().is_none_or(|k| k.path != s.path)) {
            self.clear_sharp(cx);
        }
        if key == self.sharp_want {
            return;
        }
        self.sharp_want = key;
        let Some((key, img, dec)) = req else {
            self._sharp_task = None;
            return;
        };
        self._sharp_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(SHARP_DELAY_MS)).await;
            let k = key.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let bytes = img.as_bytes(0).ok_or("取不到像素")?;
                    let (x0, y0, w, h) = k.crop;
                    // 有透明的图不处理（MetalFX 不管 alpha）
                    let stride = dec.0 as usize * 4;
                    let opaque = (y0..y0 + h).all(|y| {
                        let row = &bytes[y as usize * stride + x0 as usize * 4..y as usize * stride + (x0 + w) as usize * 4];
                        row.iter().skip(3).step_by(4).all(|a| *a == 255)
                    });
                    if !opaque {
                        return Err("图片有透明部分".to_string());
                    }
                    let mut guard = superres::image_upscaler().lock().map_err(|_| "锁失败".to_string())?;
                    match guard.get_or_insert_with(superres::ImageUpscaler::new) {
                        Ok(up) => {
                            let t = Instant::now();
                            let px = up.upscale(bytes, dec.0, k.crop, k.out)?;
                            Ok((px, up.last_gpu_ms, t.elapsed()))
                        }
                        Err(e) => Err(e.clone()),
                    }
                })
                .await;
            this.update(cx, |v, cx| {
                // 等待期间又动了：这个结果已经过时
                if v.sharp_want.as_ref() != Some(&key) {
                    return;
                }
                match res {
                    Ok((px, gpu_ms, took)) => {
                        let Some(buf) = image::RgbaImage::from_raw(key.out.0, key.out.1, px) else { return };
                        if timing() {
                            eprintln!(
                                "timing sharp: {}×{} → {}×{}，总 {:.1} ms，GPU {gpu_ms:.2} ms",
                                key.crop.2, key.crop.3, key.out.0, key.out.1, took.as_secs_f64() * 1000.0
                            );
                        }
                        let frac = [
                            key.crop.0 as f32 / dec.0 as f32,
                            key.crop.1 as f32 / dec.1 as f32,
                            key.crop.2 as f32 / dec.0 as f32,
                            key.crop.3 as f32 / dec.1 as f32,
                        ];
                        v.clear_sharp(cx);
                        v.sharp = Some(Sharp {
                            path: key.path.clone(),
                            frac,
                            img: Arc::new(RenderImage::new(vec![image::Frame::new(buf)])),
                            gpu_ms,
                        });
                    }
                    Err(e) => {
                        if timing() {
                            eprintln!("timing sharp: 跳过（{e}）");
                        }
                        v.clear_sharp(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn notice_view(&self) -> Option<impl IntoElement> {
        let (text, seq) = self.notice.as_ref()?;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(56.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px_4()
                        .py_2()
                        .rounded_lg()
                        .bg(gpui::black().opacity(0.78))
                        .border_1()
                        .border_color(theme::border())
                        .text_sm()
                        .text_color(gpui::white())
                        .child(text.clone()),
                )
                .with_animation(
                    ("notice", *seq),
                    gpui::Animation::new(anim::switch()).with_easing(anim::ease_out),
                    |d, t| d.opacity(t).bottom(px(44. + 12. * t)),
                ),
        )
    }

    // ------------------------------------------------------------------ 选择和切换

    fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if mode != self.mode {
            self.mode_at = Instant::now();
            self.prev_img = None;
        }
        self.mode = mode;
        if mode != Mode::Grid {
            self.tree_focus = false;
        }
        self.reset_view();
        match mode {
            Mode::Single => {
                self.ensure_big(cx);
                self.scroll_side();
            }
            Mode::Grid => self.grid_scroll.scroll_to_item(self.selected / self.cols.max(1), ScrollStrategy::Top),
        }
        self.sync_video(cx);
        cx.notify();
    }

    fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        let i = i.min(self.entries.len() - 1);
        if i == self.selected {
            return;
        }
        if self.mode == Mode::Single {
            // 相邻的图才做交叉淡化；跳得远（Home / End）直接切
            let near = i.abs_diff(self.selected) <= PRELOAD;
            self.prev_img = self.shown_image().filter(|_| near);
            self.switch_dir = if i > self.selected { 1.0 } else { -1.0 };
            self.switch_at = Instant::now();
        }
        self.selected = i;
        if timing() && self.mode == Mode::Single {
            self.flip_at = Some(Instant::now());
        }
        match self.mode {
            Mode::Grid => self.grid_scroll.scroll_to_item(i / self.cols.max(1), ScrollStrategy::Top),
            Mode::Single => {
                self.reset_view();
                self.ensure_big(cx);
                self.sync_video(cx);
                self.scroll_side();
            }
        }
        if let Some(t) = self.flip_at.filter(|_| timing()) {
            eprintln!("timing select: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
        }
        cx.notify();
    }

    /// 单张视图里当前画在屏幕上的图和位置
    fn shown_image(&self) -> Option<(Arc<RenderImage>, Bounds<Pixels>)> {
        let e = self.entries.get(self.selected)?;
        let Some(Big::Ready { img, orig, .. }) = self.big.get(&e.path) else { return None };
        let d = self.display_size(*orig);
        let origin = point((self.stage.width - d.width) / 2. + self.pan.x, (self.stage.height - d.height) / 2. + self.pan.y);
        Some((img.clone(), Bounds { origin, size: d }))
    }

    /// 方向键：移到相邻的文件；网格里会取消多选
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.entries.len() as isize;
        if n == 0 {
            return;
        }
        if self.mode == Mode::Grid {
            self.marked.clear();
            self.anchor = None;
        }
        // 看视频时只在视频之间切换，跳过图片
        if self.mode == Mode::Single && self.current_is_video() {
            let dir = delta.signum();
            let mut i = self.selected as isize + dir;
            while (0..n).contains(&i) && self.entries[i as usize].kind != Kind::Video {
                i += dir;
            }
            if (0..n).contains(&i) {
                self.select(i as usize, cx);
            } else {
                self.show_notice(if dir < 0 { "已经是第一个视频" } else { "已经是最后一个视频" }, cx);
            }
            return;
        }
        let i = (self.selected as isize + delta).clamp(0, n - 1);
        self.select(i as usize, cx);
        cx.notify();
    }

    fn index_of(&self, p: &Path) -> Option<usize> {
        self.entries.iter().position(|e| e.path == p)
    }

    /// 选中从起点到 `i` 的一段（Shift + 点击 / 方向键）
    fn mark_range_to(&mut self, i: usize) {
        if self.anchor.is_none() {
            self.anchor = self.entries.get(self.selected).map(|e| e.path.clone());
        }
        let a = self.anchor.as_deref().and_then(|p| self.index_of(p)).unwrap_or(self.selected);
        let (lo, hi) = (a.min(i), a.max(i));
        self.marked = self.entries[lo..=hi].iter().map(|e| e.path.clone()).collect();
    }

    /// 点击格子：⌘ 加选 / 取消，⇧ 选一段，普通点击只选这一个，双击打开
    pub fn click_tile(&mut self, i: usize, mods: Modifiers, clicks: usize, cx: &mut Context<Self>) {
        let Some(path) = self.entries.get(i).map(|e| e.path.clone()) else { return };
        if mods.platform {
            if self.marked.is_empty() {
                if let Some(cur) = self.entries.get(self.selected) {
                    self.marked.insert(cur.path.clone());
                }
            }
            if !self.marked.remove(&path) {
                self.marked.insert(path.clone());
            }
            self.anchor = Some(path);
            self.select(i, cx);
        } else if mods.shift {
            self.mark_range_to(i);
            self.select(i, cx);
        } else {
            self.marked.clear();
            self.anchor = Some(path);
            self.select(i, cx);
            if clicks >= 2 {
                self.set_mode(Mode::Single, cx);
            }
        }
        cx.notify();
    }

    /// Shift + 方向键 / PageUp / PageDown：把选择扩展到相邻的文件
    fn extend(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.extend_to(self.selected as isize + delta, cx);
    }

    /// 把选择扩展到第 `i` 个（超出范围就到头）
    fn extend_to(&mut self, i: isize, cx: &mut Context<Self>) {
        let n = self.entries.len() as isize;
        if n == 0 || self.mode != Mode::Grid || self.tree_focus {
            return;
        }
        let i = i.clamp(0, n - 1) as usize;
        self.mark_range_to(i);
        self.select(i, cx);
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::Grid {
            self.marked = self.entries.iter().map(|e| e.path.clone()).collect();
            cx.notify();
        }
    }

    /// 网格里按 Esc：先取消多选，再清空搜索
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() {
            self.marked.clear();
            self.anchor = None;
            cx.notify();
        } else if !self.query.is_empty() {
            self.search.update(cx, |s, cx| s.set_text("", cx));
            self.set_query(String::new(), cx);
        }
    }

    /// ⌘F：回到网格，焦点放到搜索框
    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Grid {
            self.set_mode(Mode::Grid, cx);
        }
        window.focus(&self.search.focus_handle(cx));
        cx.notify();
    }

    /// 调试用：带参数的动作（search:海边、click:3、cmd-click:5、shift-click:8）
    pub fn debug_command(&mut self, cmd: &str, cx: &mut Context<Self>) -> bool {
        let Some((name, arg)) = cmd.split_once(':') else { return false };
        let click = |mods: Modifiers| (mods, arg.parse::<usize>().ok());
        if let Some(row) = name.strip_prefix("tree-").and_then(|op| Some((op, self.tree_rows().get(arg.parse::<usize>().ok()?)?.path.clone()))) {
            match row {
                ("open", p) => self.open_tree_dir(p, cx),
                ("toggle", p) => self.toggle_tree_node(p, cx),
                _ => return false,
            }
            return true;
        }
        let (mods, i) = match name {
            "search" => {
                self.search.update(cx, |s, cx| s.set_text(arg, cx));
                self.set_query(arg.to_string(), cx);
                return true;
            }
            "click" => click(Modifiers::default()),
            "cmd-click" => click(Modifiers { platform: true, ..Default::default() }),
            "shift-click" => click(Modifiers { shift: true, ..Default::default() }),
            _ => return false,
        };
        match i {
            Some(i) => self.click_tile(i, mods, 1, cx),
            None => return false,
        }
        true
    }

    fn reset_view(&mut self) {
        self.zoom = None;
        self.pan = Point::default();
        self.drag = None;
    }

    // ------------------------------------------------------------------ 缩略图

    fn request_thumb(&mut self, path: &Path) {
        self.tick += 1;
        match self.thumbs.get_mut(path) {
            Some(Thumb::Ready { used, .. }) => *used = self.tick,
            Some(Thumb::Queued) => {
                // 重新看到了，挪到队尾（最先处理）
                if let Some(i) = self.thumb_queue.iter().position(|p| p == path) {
                    let p = self.thumb_queue.remove(i);
                    self.thumb_queue.push(p);
                }
            }
            Some(_) => {}
            None => {
                self.thumbs.insert(path.to_path_buf(), Thumb::Queued);
                self.thumb_queue.push(path.to_path_buf());
                if self.thumb_queue.len() > THUMB_QUEUE_MAX {
                    let stale: Vec<_> = self.thumb_queue.drain(..self.thumb_queue.len() - THUMB_QUEUE_MAX).collect();
                    for p in stale {
                        self.thumbs.remove(&p);
                    }
                }
            }
        }
    }

    fn pump_thumbs(&mut self, cx: &mut Context<Self>) {
        while self.thumb_jobs < THUMB_JOBS {
            let Some(path) = self.thumb_queue.pop() else { break };
            self.thumbs.insert(path.clone(), Thumb::Loading);
            self.thumb_jobs += 1;
            let generation = self.generation;
            cx.spawn(async move |this, cx| {
                let p = path.clone();
                let is_video = library::kind_of(&p.to_string_lossy()) == Some(Kind::Video);
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        // 先查磁盘缓存，没有再解码，解码完写回缓存
                        if let Some((img, dur)) = thumbcache::load(&p, THUMB_PX) {
                            return Ok((vec![image::Frame::new(img)], dur));
                        }
                        let res = if is_video {
                            player::thumbnail(&p, THUMB_PX).map(|(f, d)| (vec![f], d))
                        } else {
                            imageio::decode(&p, THUMB_PX, false).map(|d| (d.frames, None))
                        };
                        if let Ok((frames, dur)) = &res {
                            if let Some(f) = frames.first() {
                                thumbcache::store(&p, THUMB_PX, f.buffer(), *dur);
                            }
                        }
                        res
                    })
                    .await;
                this.update(cx, |v, cx| {
                    if v.generation != generation {
                        return;
                    }
                    v.thumb_jobs -= 1;
                    v.tick += 1;
                    let t = match res {
                        Ok((frames, dur)) => Thumb::Ready { img: Arc::new(RenderImage::new(frames)), used: v.tick, dur, at: Instant::now() },
                        Err(_) => Thumb::Failed,
                    };
                    v.thumbs.insert(path, t);
                    v.evict_thumbs(cx);
                    v.pump_thumbs(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn evict_thumbs(&mut self, cx: &mut Context<Self>) {
        let mut ready: Vec<(u64, PathBuf)> =
            self.thumbs.iter().filter_map(|(p, t)| if let Thumb::Ready { used, .. } = t { Some((*used, p.clone())) } else { None }).collect();
        if ready.len() <= THUMB_KEEP {
            return;
        }
        ready.sort();
        for (_, p) in ready.into_iter().take(self.thumbs.len().saturating_sub(THUMB_KEEP)) {
            if let Some(Thumb::Ready { img, .. }) = self.thumbs.remove(&p) {
                cx.drop_image(img, None);
            }
        }
    }

    fn thumb(&self, path: &Path) -> Option<Arc<RenderImage>> {
        match self.thumbs.get(path) {
            Some(Thumb::Ready { img, .. }) => Some(img.clone()),
            _ => None,
        }
    }

    // ------------------------------------------------------------------ 单张大图

    /// 屏幕大小对应的解码尺寸（像素）
    fn screen_px(&self) -> u32 {
        let s = self.stage.width.max(self.stage.height);
        ((f32::from(s) * self.scale_factor).ceil() as u32).max(1024)
    }

    /// 当前这张和前后几张：没解码的开始解码，太远的释放
    fn ensure_big(&mut self, cx: &mut Context<Self>) {
        if self.mode != Mode::Single || self.entries.is_empty() {
            return;
        }
        let lo = self.selected.saturating_sub(PRELOAD);
        let hi = (self.selected + PRELOAD).min(self.entries.len() - 1);
        // 先当前，再后一张、前一张……
        let mut order = vec![self.selected];
        for d in 1..=PRELOAD {
            if self.selected + d <= hi {
                order.push(self.selected + d);
            }
            if self.selected >= lo + d {
                order.push(self.selected - d);
            }
        }
        let keep: HashSet<PathBuf> = (lo..=hi).map(|i| self.entries[i].path.clone()).collect();
        let far: Vec<PathBuf> = self.big.keys().filter(|p| !keep.contains(*p)).cloned().collect();
        for p in far {
            if let Some(Big::Ready { img, .. }) = self.big.remove(&p) {
                cx.drop_image(img, None);
            }
        }
        let px = self.screen_px();
        for i in order {
            let e = &self.entries[i];
            if e.kind == Kind::Image && !self.big.contains_key(&e.path) {
                let path = e.path.clone();
                self.big.insert(path.clone(), Big::Loading);
                self.decode_big(path, px, cx);
            }
        }
    }

    fn decode_big(&mut self, path: PathBuf, max_px: u32, cx: &mut Context<Self>) {
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let p = path.clone();
            let res = cx.background_executor().spawn(async move { imageio::decode(&p, max_px, true) }).await;
            this.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                v.upgrading.remove(&path);
                // 已经滑远、被释放了就不要了
                if !v.big.contains_key(&path) {
                    return;
                }
                let new = match res {
                    Ok(d) => {
                        let px = d.width().max(d.height());
                        Big::Ready { orig: (d.orig_w, d.orig_h), px, img: Arc::new(RenderImage::new(d.frames)) }
                    }
                    Err(e) => Big::Failed(e),
                };
                // 升级失败时保留原来的屏幕尺寸版本
                if matches!(new, Big::Failed(_)) && matches!(v.big.get(&path), Some(Big::Ready { .. })) {
                    return;
                }
                let is_current = v.entries.get(v.selected).is_some_and(|e| e.path == path);
                if let Some(Big::Ready { img, .. }) = v.big.insert(path, new) {
                    cx.drop_image(img, None);
                }
                // 翻到的这张还没解码好：等解码完才算真正显示出来
                if is_current && timing() {
                    if let Some(t) = v.flip_at.take() {
                        eprintln!("timing flip（等解码）: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 放大到超过已解码的分辨率时，解码更清晰的版本
    fn maybe_upgrade(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.entries.get(self.selected) else { return };
        let Some(Big::Ready { px, orig, .. }) = self.big.get(&e.path) else { return };
        let long = orig.0.max(orig.1);
        let scale = self.zoom.unwrap_or_else(|| self.fit_scale(*orig));
        let need = ((long as f32 * scale).ceil() as u32).min(long).min(FULL_CAP);
        if need as f32 > *px as f32 * 1.05 && !self.upgrading.contains(&e.path) {
            let path = e.path.clone();
            self.upgrading.insert(path.clone());
            // 一步到位解码到上限，继续放大时不用再解码
            self.decode_big(path, long.min(FULL_CAP), cx);
        }
    }

    fn current_orig(&self) -> Option<(u32, u32)> {
        let e = self.entries.get(self.selected)?;
        match self.big.get(&e.path) {
            Some(Big::Ready { orig, .. }) => Some(*orig),
            _ => None,
        }
    }

    /// 适应窗口时的缩放（屏幕像素 / 原图像素）；小图不放大
    fn fit_scale(&self, orig: (u32, u32)) -> f32 {
        let sw = f32::from(self.stage.width) * self.scale_factor;
        let sh = f32::from(self.stage.height) * self.scale_factor;
        (sw / orig.0.max(1) as f32).min(sh / orig.1.max(1) as f32).min(1.0)
    }

    /// 以舞台上的某一点（相对舞台中心）为中心缩放
    fn zoom_to(&mut self, new_scale: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(orig) = self.current_orig() else { return };
        let fit = self.fit_scale(orig);
        let old = self.zoom.unwrap_or(fit);
        let min = (fit * 0.5).min(1.0);
        let new = new_scale.clamp(min, MAX_SCALE);
        if (new / fit - 1.0).abs() < 0.02 {
            self.zoom = None;
            self.pan = Point::default();
        } else {
            let k = new / old;
            self.pan = point(anchor.x - (anchor.x - self.pan.x) * k, anchor.y - (anchor.y - self.pan.y) * k);
            self.zoom = Some(new);
        }
        self.clamp_pan();
        self.maybe_upgrade(cx);
        cx.notify();
    }

    fn zoom_by(&mut self, factor: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(orig) = self.current_orig() else { return };
        let cur = self.zoom.unwrap_or_else(|| self.fit_scale(orig));
        self.zoom_to(cur * factor, anchor, cx);
    }

    /// 图片在舞台上显示的大小（逻辑像素）
    fn display_size(&self, orig: (u32, u32)) -> Size<Pixels> {
        let s = self.zoom.unwrap_or_else(|| self.fit_scale(orig)) / self.scale_factor;
        size(px(orig.0 as f32 * s), px(orig.1 as f32 * s))
    }

    /// 比舞台小的方向居中；比舞台大的方向不能拖出空白
    fn clamp_pan(&mut self) {
        let Some(orig) = self.current_orig() else { return };
        let d = self.display_size(orig);
        let lim = |disp: Pixels, stage: Pixels| if disp <= stage { px(0.) } else { (disp - stage) / 2. };
        let (lx, ly) = (lim(d.width, self.stage.width), lim(d.height, self.stage.height));
        self.pan = point(self.pan.x.clamp(-lx, lx), self.pan.y.clamp(-ly, ly));
    }

    /// 窗口坐标 → 相对舞台中心
    fn stage_point(&self, p: Point<Pixels>) -> Point<Pixels> {
        point(p.x - self.stage.width / 2., p.y - self.bar_h - self.stage.height / 2.)
    }

    fn on_scroll(&mut self, ev: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let anchor = self.stage_point(ev.position);
        match ev.delta {
            ScrollDelta::Lines(l) => self.zoom_by(1.2f32.powf(l.y), anchor, cx),
            ScrollDelta::Pixels(p) if ev.modifiers.platform || ev.modifiers.control => {
                self.zoom_by((f32::from(p.y) * 0.006).exp(), anchor, cx)
            }
            ScrollDelta::Pixels(p) => {
                if self.zoom.is_some() {
                    self.pan = self.pan + p;
                    self.clamp_pan();
                    cx.notify();
                }
            }
        }
    }

    fn on_stage_down(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        if ev.click_count >= 2 {
            // 双击：适应窗口 ↔ 实际像素
            let anchor = self.stage_point(ev.position);
            if self.zoom.is_some() {
                self.reset_view();
                cx.notify();
            } else {
                self.zoom_to(1.0, anchor, cx);
            }
            return;
        }
        if self.zoom.is_some() {
            self.drag = Some((ev.position, self.pan));
        }
    }

    fn on_stage_move(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((start, pan0)) = self.drag else { return };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.drag = None;
            return;
        }
        self.pan = pan0 + (ev.position - start);
        self.clamp_pan();
        cx.notify();
    }

    // ------------------------------------------------------------------ 动作

    fn on_prev(&mut self, _: &Prev, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::Left, cx);
        }
        self.step(-1, cx);
    }
    fn on_next(&mut self, _: &Next, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::Right, cx);
        }
        self.step(1, cx);
    }
    /// 网格一屏有几行
    fn grid_page_rows(&self) -> usize {
        let row_h = self.cell + 4. * theme::scale() + z(LABEL_H - 4.) + GAP;
        (f32::from(self.stage.height) / row_h).floor().max(1.) as usize
    }
    /// PageUp / PageDown：网格里翻一屏；文件夹树里光标跳一屏
    fn page(&mut self, dir: isize, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(if dir < 0 { TreeKey::PageUp } else { TreeKey::PageDown }, cx);
        }
        if self.mode == Mode::Grid {
            self.step(dir * (self.grid_page_rows() * self.cols.max(1)) as isize, cx);
        }
    }
    /// ⇧ + 方向键：放大后平移画面（往哪个方向按就往哪边看）
    fn pan_by(&mut self, dx: f32, dy: f32, cx: &mut Context<Self>) {
        if self.mode != Mode::Single || self.zoom.is_none() {
            return;
        }
        let step = point(self.stage.width * (dx * PAN_FRACTION), self.stage.height * (dy * PAN_FRACTION));
        self.pan = self.pan - step;
        self.clamp_pan();
        cx.notify();
    }
    /// 网格里上下移动一整行；单张视图里就是上一个 / 下一个
    fn row_step(&self) -> isize {
        if self.mode == Mode::Grid { self.cols as isize } else { 1 }
    }
    fn on_up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::Up, cx);
        }
        self.step(-self.row_step(), cx);
    }
    fn on_down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::Down, cx);
        }
        self.step(self.row_step(), cx);
    }
    /// Home / End；看视频时是第一个 / 最后一个视频
    fn on_first(&mut self, _: &First, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::First, cx);
        }
        let video = self.mode == Mode::Single && self.current_is_video();
        let i = if video { self.entries.iter().position(|e| e.kind == Kind::Video) } else { Some(0) };
        self.select(i.unwrap_or(0), cx);
    }
    fn on_last(&mut self, _: &Last, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_key(TreeKey::Last, cx);
        }
        let video = self.mode == Mode::Single && self.current_is_video();
        let last = self.entries.len().saturating_sub(1);
        let i = if video { self.entries.iter().rposition(|e| e.kind == Kind::Video) } else { Some(last) };
        self.select(i.unwrap_or(last), cx);
    }
    fn on_enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        if self.tree_focus {
            return self.tree_open(false, cx);
        }
        if !self.entries.is_empty() {
            self.set_mode(Mode::Single, cx);
        }
    }
    fn on_back(&mut self, _: &Back, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_help {
            self.show_help = false;
            cx.notify();
            return;
        }
        if self.tree_focus {
            self.tree_focus = false;
            cx.notify();
            return;
        }
        // 全屏时 Esc 先退出全屏
        if window.is_fullscreen() {
            window.toggle_fullscreen();
            return;
        }
        self.set_mode(Mode::Grid, cx);
    }
    fn on_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by(1.25, Point::default(), cx);
    }
    fn on_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_by(0.8, Point::default(), cx);
    }
    fn on_zoom_fit(&mut self, _: &ZoomFit, _: &mut Window, cx: &mut Context<Self>) {
        self.reset_view();
        cx.notify();
    }
    fn on_zoom_actual(&mut self, _: &ZoomActual, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_to(1.0, Point::default(), cx);
    }

    // ------------------------------------------------------------------ 渲染

    fn bar(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut bar = div()
            .h(px(z(BAR_H)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            // 左边留给红绿灯
            .pl(px(84.))
            .pr_3()
            .bg(theme::bar())
            .border_b_1()
            .border_color(theme::border())
            .window_control_area(WindowControlArea::Drag)
            .text_sm();
        let Some(dir) = &self.dir else {
            return bar.child(div().text_color(theme::muted()).child("Iris"));
        };
        match self.mode {
            Mode::Grid => {
                let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string());
                let images = self.entries.iter().filter(|e| e.kind == Kind::Image).count();
                let videos = self.entries.len() - images;
                let mut count = match (images, videos) {
                    (i, 0) => format!("{i} 张图片"),
                    (0, v) => format!("{v} 个视频"),
                    (i, v) => format!("{i} 张图片 · {v} 个视频"),
                };
                if self.entries.len() != self.all.len() {
                    count.push_str(&format!("（共 {}）", self.all.len()));
                }
                let marked = self.marked.len();
                bar = bar
                    .child(div().flex_shrink().min_w(px(40.)).overflow_hidden().text_ellipsis().text_color(theme::text()).whitespace_nowrap().child(name))
                    .child(div().flex_shrink().min_w(px(0.)).overflow_hidden().text_ellipsis().text_xs().text_color(theme::faint()).whitespace_nowrap().child(count))
                    .when(marked > 0, |b| {
                        b.child(div().flex_shrink_0().text_xs().text_color(theme::accent()).whitespace_nowrap().child(format!("已选 {marked} 项")))
                            .child(button("unmark".into(), "取消", false).on_click(cx.listener(|v, _, _, cx| v.clear_selection(cx))))
                    })
                    .child(div().flex_1());
                for show in Show::ALL {
                    bar = bar.child(
                        button(SharedString::from(format!("show-{}", show.id())), show.label(), self.show == show)
                            .on_click(cx.listener(move |v, _, _, cx| v.set_show(show, cx))),
                    );
                }
                bar = bar.child(div().flex_shrink_0().w(px(1.)).h(px(14.)).mx_1().bg(theme::border()));
                for key in SortKey::ALL {
                    let active = self.sort == key;
                    // 当前排序方式带箭头：↑ 从小到大（A→Z、旧→新），↓ 从大到小；再点一次反过来
                    let ascending = (key == SortKey::Name) != self.reverse;
                    let label: SharedString = if active { format!("{} {}", key.label(), if ascending { "↑" } else { "↓" }).into() } else { key.label().into() };
                    bar = bar.child(
                        button(SharedString::from(format!("sort-{}", key.id())), label, active).on_click(cx.listener(move |v, _, _, cx| v.set_sort(key, cx))),
                    );
                }
                bar.child(div().w(px(4.)))
                    .child(self.search.clone())
                    .child(button("open".into(), "打开…", false).on_click(cx.listener(|v, _, _, cx| v.prompt_open(cx))))
            }
            Mode::Single => {
                let Some(e) = self.entries.get(self.selected) else { return bar };
                let mut info = vec![format!("{} / {}", self.selected + 1, self.entries.len())];
                if let Some(Big::Ready { orig, .. }) = self.big.get(&e.path) {
                    info.push(format!("{} × {}", orig.0, orig.1));
                    let scale = self.zoom.unwrap_or_else(|| self.fit_scale(*orig));
                    info.push(format!("{:.0}%", scale * 100.));
                }
                let sharp = self.sharp.as_ref().filter(|s| s.path == e.path).map(|s| s.gpu_ms);
                info.push(fmt_bytes(e.size));
                bar.child(button("back".into(), "‹ 网格", false).on_click(cx.listener(|v, _, _, cx| v.set_mode(Mode::Grid, cx))))
                    .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(theme::text()).child(e.name.clone()))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(theme::faint()).whitespace_nowrap().child(info.join("   ")))
                    .when_some(sharp, |d, _| d.child(div().text_xs().text_color(theme::accent()).child("超分")))
            }
        }
    }

    fn grid(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(self.stage.width);
        let cols = self.grid_cols();
        if cols != self.cols {
            self.cols = cols;
        }
        let cell = (width - 2. * PAD - GAP * (cols - 1) as f32) / cols as f32;
        self.cell = cell;
        let rows = self.entries.len().div_ceil(cols);
        uniform_list(
            "grid",
            rows,
            cx.processor(move |v, range: Range<usize>, window, cx| {
                let mut out = Vec::with_capacity(range.len());
                let range_start = range.start;
                for row in range {
                    let start = row * cols;
                    let end = (start + cols).min(v.entries.len());
                    let mut r = div().flex().gap(px(GAP)).px(px(PAD)).pt(px(if row == 0 { PAD } else { 0. })).pb(px(GAP));
                    for i in start..end {
                        let p = v.entries[i].path.clone();
                        v.request_thumb(&p);
                        r = r.child(v.tile(i, cell, cx));
                    }
                    out.push(r);
                }
                v.pump_thumbs(cx);
                // 还有缩略图在淡入就继续画下一帧
                let fading = out.len() > 0
                    && v.entries[(range_start * cols).min(v.entries.len())..((range_start + out.len()) * cols).min(v.entries.len())]
                        .iter()
                        .any(|e| matches!(v.thumbs.get(&e.path), Some(Thumb::Ready { at, .. }) if anim::progress(*at, anim::thumb()) < 1.0));
                if fading {
                    window.request_animation_frame();
                }
                out
            }),
        )
        .track_scroll(self.grid_scroll.clone())
        .flex_1()
    }

    fn tile(&self, i: usize, cell: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let e = &self.entries[i];
        let marked = self.marked.contains(&e.path);
        // 多选时高亮选中的那些，否则高亮当前这一个
        let selected = if self.marked.is_empty() { i == self.selected } else { marked };
        let video = e.kind == Kind::Video;
        let failed = matches!(self.thumbs.get(&e.path), Some(Thumb::Failed));
        let dur = match self.thumbs.get(&e.path) {
            Some(Thumb::Ready { dur, .. }) => *dur,
            _ => None,
        };
        let fade = match self.thumbs.get(&e.path) {
            Some(Thumb::Ready { at, .. }) => anim::ease_out(anim::progress(*at, anim::thumb())),
            _ => 1.0,
        };
        let pic = match self.thumb(&e.path) {
            Some(t) => {
                // 比格子还小的图按原大小显示，不放大
                let s = t.size(0);
                let (w, h) = (s.width.0 as f32 / self.scale_factor, s.height.0 as f32 / self.scale_factor);
                if w.max(h) < cell - 8. {
                    img(t).w(px(w)).h(px(h)).into_any_element()
                } else {
                    img(t).size_full().object_fit(ObjectFit::Contain).into_any_element()
                }
            }
            None if video => div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .text_color(theme::muted())
                .child(div().text_2xl().child("▶"))
                .child(div().text_xs().text_color(theme::faint()).child(if failed || player::is_unsupported(&e.name) {
                    "格式暂不支持"
                } else {
                    "视频"
                }))
                .into_any_element(),
            None => div().text_xs().text_color(theme::faint()).child(if failed { "无法解码" } else { "" }).into_any_element(),
        };
        // 视频：左下角播放标记，右下角时长
        let badge = |text: String| {
            div().px(px(5.)).py(px(1.)).rounded(px(4.)).bg(gpui::black().opacity(0.6)).text_xs().text_color(gpui::white()).child(text)
        };
        let overlay = (video && self.thumb(&e.path).is_some()).then(|| {
            div()
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .bottom(px(8.))
                .flex()
                .justify_between()
                .child(badge("▶".into()))
                .when_some(dur, |d, s| d.child(badge(fmt_time(s))))
        });
        div()
            .id(("tile", i))
            .w(px(cell))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_1()
            .cursor_pointer()
            .child(
                div()
                    .w(px(cell))
                    .h(px(cell))
                    .relative()
                    .rounded_md()
                    .overflow_hidden()
                    .bg(if marked { theme::selected() } else { theme::card() })
                    .border_2()
                    // 键盘焦点在文件夹树上时，网格的选中框变淡
                    .border_color(match (selected, self.tree_focus) {
                        (false, _) => gpui::transparent_black(),
                        (true, false) => theme::accent(),
                        (true, true) => theme::faint(),
                    })
                    .p(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size_full().flex().items_center().justify_center().opacity(fade).child(pic))
                    .children(overlay)
                    // 多选：右上角打勾
                    .when(marked, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .right(px(6.))
                                .size(px(18.))
                                .rounded_full()
                                .bg(theme::accent())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(gpui::white())
                                .child("✓"),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(z(LABEL_H - 4.)))
                    .px_1()
                    .text_xs()
                    .text_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if selected { theme::text() } else { theme::muted() })
                    .child(e.name.clone()),
            )
            .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                window.focus(&v.focus);
                v.tree_focus = false;
                v.click_tile(i, ev.modifiers(), ev.click_count(), cx);
            }))
    }

    fn single(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let stage = div()
            .id("stage")
            .flex_1()
            .relative()
            .overflow_hidden()
            .bg(theme::stage())
            .on_scroll_wheel(cx.listener(|v, ev: &ScrollWheelEvent, _, cx| v.on_scroll(ev, cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|v, ev: &MouseDownEvent, _, cx| v.on_stage_down(ev, cx)))
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| v.on_stage_move(ev, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, _| v.drag = None))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, _| v.drag = None));
        let center = |s: String| div().size_full().flex().items_center().justify_center().text_sm().text_color(theme::faint()).child(s);
        let Some(e) = self.entries.get(self.selected) else { return stage };
        if e.kind == Kind::Video {
            return stage.child(self.video.clone());
        }
        // 切换图片：上一张往反方向滑出并淡出，新的一张滑入并淡入
        let t = anim::ease_out(anim::progress(self.switch_at, anim::switch()));
        let slide = px(28.) * self.switch_dir;
        let stage = match (&self.prev_img, t < 1.0) {
            (Some((image, b)), true) => stage.child(
                img(image.clone()).absolute().left(b.origin.x - slide * t).top(b.origin.y).w(b.size.width).h(b.size.height).opacity(1. - t),
            ),
            _ => stage,
        };
        let (enter_x, enter_op) = if self.prev_img.is_some() && t < 1.0 { (slide * (1. - t), t) } else { (px(0.), 1.) };
        match self.big.get(&e.path) {
            Some(Big::Ready { .. }) => {
                let (image, mut b) = self.shown_image().expect("图已就绪");
                // 刚进入单张：从 94% 大小放大到 100%
                let grow = 0.94 + 0.06 * anim::ease_out(anim::progress(self.mode_at, anim::enter()));
                if grow < 1.0 {
                    let c = b.center();
                    b.size = size(b.size.width * grow, b.size.height * grow);
                    b.origin = point(c.x - b.size.width / 2., c.y - b.size.height / 2.);
                }
                let zoomed = self.zoom.is_some();
                stage
                    .when(zoomed, |s| s.cursor(if self.drag.is_some() { CursorStyle::ClosedHand } else { CursorStyle::OpenHand }))
                    // 带 id 才会播放动图（gpui 按 id 记住当前帧）
                    .child(
                        img(image)
                            .id(("big", self.selected))
                            .absolute()
                            .left(b.origin.x + enter_x)
                            .top(b.origin.y)
                            .w(b.size.width)
                            .h(b.size.height)
                            .opacity(enter_op),
                    )
                    // MetalFX 超分过的可见区域，盖在原图上（位置按比例算，平移缩放时跟着走）
                    .children(self.sharp.as_ref().filter(|s| s.path == e.path && grow >= 1.0 && t >= 1.0).map(|s| {
                        img(s.img.clone())
                            .absolute()
                            .left(b.origin.x + b.size.width * s.frac[0])
                            .top(b.origin.y + b.size.height * s.frac[1])
                            .w(b.size.width * s.frac[2])
                            .h(b.size.height * s.frac[3])
                    }))
            }
            Some(Big::Failed(err)) => stage.child(center(format!("无法显示：{err}")).text_color(theme::bad())),
            _ => match self.thumb(&e.path) {
                // 大图还没解出来：先把缩略图放大顶上
                Some(th) => stage.child(div().absolute().size_full().p_4().child(img(th).size_full().object_fit(ObjectFit::Contain).opacity(0.6 * enter_op))),
                None => stage.child(center("正在解码…".into())),
            },
        }
    }

    /// 网格左边的文件夹树：点三角展开 / 收起，点名字打开
    fn tree_view(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.tree_rows();
        // 打开文件夹后，等它那一行出现了再滚过去
        if self.tree_reveal {
            if let Some(i) = rows.iter().position(|r| Some(&r.path) == self.dir.as_ref()) {
                self.tree_scroll.scroll_to_item(i, ScrollStrategy::Center);
                self.tree_reveal = false;
            }
        }
        let can_up = self.tree_root.as_ref().is_some_and(|r| r.parent().is_some());
        let header = div()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_3()
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(theme::border())
            .child(div().text_color(if self.tree_focus { theme::accent() } else { theme::text() }).child("文件夹"))
            .child(div().flex_1())
            .when(can_up, |d| {
                d.child(
                    div()
                        .id("tree-up")
                        .px_1()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(theme::faint())
                        .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                        .child("上一级")
                        .on_click(cx.listener(|v, _, _, cx| v.tree_up(cx))),
                )
            })
            .child(
                div()
                    .id("tree-close")
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(theme::faint())
                    .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .child("收起 L")
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_sidebar(cx))),
            );
        let count = rows.len();
        let cursor = self.tree_focus.then(|| self.tree_cursor_index(&rows));
        let list = uniform_list(
            "tree",
            count,
            cx.processor(move |v, range: Range<usize>, _, cx| range.map(|i| v.tree_row(&rows[i], i, cursor == Some(i), cx)).collect::<Vec<_>>()),
        )
        .track_scroll(self.tree_scroll.clone())
        .flex_1()
        .pb_2();
        div()
            .id("tree-side")
            .w(px(z(TREE_W)))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme::bar())
            .border_r_1()
            .border_color(theme::border())
            .child(header)
            .child(list)
    }

    fn tree_row(&self, row: &TreeRow, i: usize, cursor: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let current = Some(&row.path) == self.dir.as_ref();
        let expanded = self.tree.get(&row.path).is_some_and(|n| n.expanded);
        let has_sub = self.row_has_sub(row);
        let arrow_path = row.path.clone();
        let open_path = row.path.clone();
        div()
            .id(("tree-row", i))
            .w_full()
            .h(px(z(TREE_ROW_H)))
            .flex()
            .items_center()
            .pl(px(z(8. + TREE_INDENT * row.depth as f32)))
            .pr_2()
            .gap_1()
            .text_xs()
            .cursor_pointer()
            .overflow_hidden()
            .when(current, |d| d.bg(theme::selected()).text_color(theme::text()))
            .when(!current, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover()).text_color(theme::text())))
            // 键盘光标（焦点在树上时）：强调色描边
            .when(cursor, |d| d.border_1().rounded(px(4.)).border_color(theme::accent()).text_color(theme::text()))
            .child(
                // 三角：只管展开 / 收起，不打开文件夹
                div()
                    .id(("tree-arrow", i))
                    .w(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .text_size(px(z(9.)))
                    .text_color(theme::muted())
                    .hover(|s| s.text_color(theme::text()))
                    .child(if !has_sub { "" } else if expanded { "▼" } else { "▶" })
                    .when(has_sub, |d| {
                        d.on_click(cx.listener(move |v, _, _, cx| {
                            cx.stop_propagation();
                            v.toggle_tree_node(arrow_path.clone(), cx);
                        }))
                    }),
            )
            .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(row.name.clone()))
            .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                window.focus(&v.focus);
                // 用鼠标点：光标跟过来，键盘仍然留在网格
                v.tree_cursor = Some(open_path.clone());
                v.open_tree_dir(open_path.clone(), cx);
                // 双击顺便展开 / 收起
                if ev.click_count() >= 2 {
                    v.toggle_tree_node(open_path.clone(), cx);
                }
            }))
    }

    /// 看视频时左边的视频列表：缩略图、文件名、时长，正在播放的高亮，点一下切换
    fn video_list(&mut self, overlay: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let vids: Vec<usize> = self.entries.iter().enumerate().filter(|(_, e)| e.kind == Kind::Video).map(|(i, _)| i).collect();
        let pos = self.video_pos(self.selected).map(|p| p + 1).unwrap_or(0);
        let count = vids.len();
        let header = div()
            .h(px(32.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .px_3()
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(theme::border())
            .child(div().text_color(theme::text()).child("视频"))
            .child(div().text_color(theme::faint()).child(format!("{pos} / {count}")))
            .child(div().flex_1())
            .child(
                div()
                    .id("side-close")
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(theme::faint())
                    .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .child("收起 L")
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_sidebar(cx))),
            );
        let list = uniform_list(
            "video-list",
            vids.len(),
            cx.processor(move |v, range: Range<usize>, _, cx| {
                let mut rows = Vec::with_capacity(range.len());
                for k in range {
                    let i = vids[k];
                    let p = v.entries[i].path.clone();
                    v.request_thumb(&p);
                    rows.push(v.video_row(i, cx));
                }
                v.pump_thumbs(cx);
                rows
            }),
        )
        .track_scroll(self.side_scroll.clone())
        .flex_1();
        div()
            .id("video-side")
            .w(px(z(SIDE_W)))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme::bar())
            .border_r_1()
            .border_color(theme::border())
            .when(overlay, |d| d.absolute().left_0().top_0().bottom_0().shadow_lg())
            // 列表里的点击不要传到下面的画面（单击画面是暂停）
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(header)
            .child(list)
    }

    fn video_row(&self, i: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let e = &self.entries[i];
        let current = i == self.selected;
        let (thumb, dur) = match self.thumbs.get(&e.path) {
            Some(Thumb::Ready { img, dur, .. }) => (Some(img.clone()), *dur),
            _ => (None, None),
        };
        let unsupported = player::is_unsupported(&e.name);
        let sub = if unsupported { "格式暂不支持".to_string() } else if current { "正在播放".to_string() } else { fmt_bytes(e.size) };
        div()
            .id(("video-row", i))
            .w_full()
            .overflow_hidden()
            .h(px(z(SIDE_ROW_H)))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .border_l_2()
            .border_color(if current { theme::accent() } else { gpui::transparent_black() })
            .when(current, |d| d.bg(theme::selected()))
            .when(!current, |d| d.hover(|s| s.bg(theme::hover())))
            .child(
                div()
                    .w(px(z(84.)))
                    .h(px(z(48.)))
                    .flex_shrink_0()
                    .relative()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .bg(theme::card())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(match thumb {
                        Some(t) => img(t).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                        None => div().text_xs().text_color(theme::faint()).child("▶").into_any_element(),
                    })
                    .when_some(dur, |d, s| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(3.))
                                .bottom(px(3.))
                                .px(px(3.))
                                .rounded(px(3.))
                                .bg(gpui::black().opacity(0.65))
                                .text_size(px(z(10.)))
                                .text_color(gpui::white())
                                .child(fmt_time(s)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if current { theme::text() } else { theme::muted() })
                            .child(e.name.clone()),
                    )
                    .child(div().text_size(px(z(10.))).text_color(if current { theme::accent() } else { theme::faint() }).child(sub)),
            )
            .on_click(cx.listener(move |v, _, window, cx| {
                window.focus(&v.focus);
                v.select(i, cx);
            }))
    }

    /// 快捷键面板：盖在整个窗口上，点空白处关闭
    fn help_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let place = match self.mode {
            Mode::Grid if self.tree_focus => help::Place::Tree,
            Mode::Grid => help::Place::Grid,
            Mode::Single if self.current_is_video() => help::Place::Video,
            Mode::Single => help::Place::Single,
        };
        div()
            .id("help")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.45))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.show_help = false;
                    cx.notify();
                }),
            )
            .child(help::card(place).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
    }

    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(div().text_xl().text_color(theme::text()).child(self.error.clone().unwrap_or_else(|| "把文件夹或图片拖到这里".into())))
            .child(div().text_sm().text_color(theme::faint()).child("也可以按 ⌘O 选择"))
            .child(button("open-empty".into(), "打开…", true).on_click(cx.listener(|v, _, _, cx| v.prompt_open(cx))))
    }
}

/// 并行读一批图片的拍摄时间（只读文件头）
fn read_taken(todo: Vec<(PathBuf, std::time::SystemTime)>) -> Vec<(PathBuf, std::time::SystemTime, Option<i64>)> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
    let chunk = todo.len().div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let jobs: Vec<_> = todo.chunks(chunk).map(|c| s.spawn(move || c.iter().map(|(p, m)| (p.clone(), *m, meta::shot_time(p))).collect::<Vec<_>>())).collect();
        jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
    })
}

fn button(id: SharedString, label: impl Into<SharedString>, active: bool) -> gpui::Stateful<gpui::Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .flex_shrink_0()
        .px_2()
        .py(px(3.))
        .rounded_md()
        .text_xs()
        .cursor_pointer()
        .whitespace_nowrap()
        .when(active, |d| d.bg(theme::selected()).text_color(theme::text()))
        .when(!active, |d| d.text_color(theme::muted()).hover(|s| s.bg(theme::hover()).text_color(theme::text())))
        .child(label)
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_start = Instant::now();
        self.renders += 1;
        // 字号：整个界面（文字和以 rem 为单位的间距）一起缩放
        window.set_rem_size(px(16. * theme::scale()));
        if std::mem::take(&mut self.want_focus) {
            window.focus(&self.focus);
        }
        let searching = self.search.focus_handle(cx).is_focused(window);
        let vp = window.viewport_size();
        let panel_w = if self.show_info { px(z(INFO_W)) } else { px(0.) };
        // 全屏看单张 / 视频时不要顶栏；看视频时左边是视频列表（全屏时鼠标移到左边缘才滑出）
        let fs = window.is_fullscreen();
        if fs != self.fullscreen {
            self.fullscreen = fs;
            self.peek = false;
            self.peek_pinned = false;
        }
        let video_mode = self.mode == Mode::Single && self.current_is_video();
        let hide_bar = fs && self.mode == Mode::Single;
        let narrow = vp.width < px(z(SIDE_MIN_WINDOW));
        self.narrow = narrow;
        let side_docked = video_mode && self.show_sidebar && !fs && !narrow;
        let tree_docked = self.mode == Mode::Grid && self.dir.is_some() && self.show_tree && !narrow;
        // 树没显示出来（窗口变窄等）就不能再接键盘
        self.tree_focus &= tree_docked;
        let side_peek = video_mode && fs && self.peek;
        self.side_state = match () {
            _ if side_docked => "列表",
            _ if side_peek => "滑出",
            _ if video_mode && self.show_sidebar && !fs && narrow => "窄",
            _ => "无",
        };
        let side_w = if side_docked { px(z(SIDE_W)) } else if tree_docked { px(z(TREE_W)) } else { px(0.) };
        let bar_h = if hide_bar { px(0.) } else { px(z(BAR_H)) };
        self.bar_h = bar_h;
        let stage = size((vp.width - panel_w - side_w).max(px(1.)), (vp.height - bar_h).max(px(1.)));
        if self.show_info {
            self.request_info(cx);
        }
        self.update_sharp(cx);
        let sf = window.scale_factor();
        if stage != self.stage || sf != self.scale_factor {
            self.stage = stage;
            self.scale_factor = sf;
            self.clamp_pan();
            // 窗口变大后屏幕尺寸的解码可能不够清楚了
            self.maybe_upgrade(cx);
        }
        let title = match (&self.dir, self.mode) {
            (None, _) => "Iris".to_string(),
            (Some(_), Mode::Single) => self.entries.get(self.selected).map(|e| e.name.clone()).unwrap_or_default(),
            (Some(d), Mode::Grid) => d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        if title != self.title {
            window.set_window_title(&title);
            self.title = title;
        }
        // 进入单张：从略小的尺寸放大并淡入；回到网格：网格淡入
        let k = anim::ease_out(anim::progress(self.mode_at, anim::enter()));
        let switching = anim::progress(self.switch_at, anim::switch()) < 1.0;
        if k < 1.0 || switching {
            window.request_animation_frame();
        } else if self.prev_img.is_some() {
            self.prev_img = None;
        }
        let body = if self.dir.is_none() || (self.entries.is_empty() && self.error.is_some()) {
            self.empty(cx).into_any_element()
        } else if self.entries.is_empty() {
            let text = if self.all.is_empty() { "这个文件夹里没有图片或视频" } else { "没有符合条件的文件（Esc 清空搜索）" };
            div().flex_1().flex().items_center().justify_center().text_sm().text_color(theme::faint()).child(text).into_any_element()
        } else {
            match self.mode {
                Mode::Grid => div().flex_1().flex().flex_col().opacity(k).child(self.grid(cx)).into_any_element(),
                Mode::Single => div().flex_1().flex().flex_col().opacity(k).child(self.single(cx)).into_any_element(),
            }
        };
        if timing() {
            if !self.first_frame_done {
                self.first_frame_done = true;
                eprintln!("timing first-render: 启动后 {:.1} ms", since_start());
                window.on_next_frame(|_, _| {
                    let epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                    eprintln!("timing first-frame: 启动后 {:.1} ms（epoch {:.3}）", since_start(), epoch.as_secs_f64());
                });
            }
            // 已经解码好的图：从按键到画出这一帧
            let ready = self.entries.get(self.selected).is_some_and(|e| e.kind == Kind::Video || matches!(self.big.get(&e.path), Some(Big::Ready { .. })));
            if ready {
                if let Some(t) = self.flip_at.take() {
                    let before_render = (render_start - t).as_secs_f64() * 1000.0;
                    let render = render_start.elapsed().as_secs_f64() * 1000.0;
                    window.on_next_frame(move |_, _| {
                        eprintln!(
                            "timing flip: 按键到画出 {:.2} ms（处理按键 {before_render:.2} ms，render {render:.2} ms）",
                            t.elapsed().as_secs_f64() * 1000.0
                        )
                    });
                }
            }
        }
        div()
            .id("root")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::font())
            .track_focus(&self.focus)
            // 在搜索框里打字时，网格的单键快捷键（I、F、空格、方向键…）不能生效
            .key_context(match self.mode {
                _ if searching => "Searching",
                _ if self.show_help => "Help",
                Mode::Grid if self.tree_focus => "Tree",
                Mode::Grid => "Grid",
                Mode::Single if self.current_is_video() => "Video",
                Mode::Single => "Single",
            })
            .on_action(cx.listener(|v, _: &PlayPause, _, cx| v.video.update(cx, |p, cx| p.toggle(cx))))
            .on_action(cx.listener(|v, _: &SeekBack, _, cx| v.video.update(cx, |p, cx| p.skip(-SEEK_STEP, cx))))
            .on_action(cx.listener(|v, _: &SeekForward, _, cx| v.video.update(cx, |p, cx| p.skip(SEEK_STEP, cx))))
            .on_action(cx.listener(|v, _: &SeekBackLong, _, cx| v.video.update(cx, |p, cx| p.skip(-SEEK_LONG, cx))))
            .on_action(cx.listener(|v, _: &SeekForwardLong, _, cx| v.video.update(cx, |p, cx| p.skip(SEEK_LONG, cx))))
            .on_action(cx.listener(|v, _: &StepBack, _, cx| v.video.update(cx, |p, cx| p.step_frame(-1, cx))))
            .on_action(cx.listener(|v, _: &StepForward, _, cx| v.video.update(cx, |p, cx| p.step_frame(1, cx))))
            .on_action(cx.listener(|v, _: &Jump0, _, cx| v.jump(0, cx)))
            .on_action(cx.listener(|v, _: &Jump1, _, cx| v.jump(1, cx)))
            .on_action(cx.listener(|v, _: &Jump2, _, cx| v.jump(2, cx)))
            .on_action(cx.listener(|v, _: &Jump3, _, cx| v.jump(3, cx)))
            .on_action(cx.listener(|v, _: &Jump4, _, cx| v.jump(4, cx)))
            .on_action(cx.listener(|v, _: &Jump5, _, cx| v.jump(5, cx)))
            .on_action(cx.listener(|v, _: &Jump6, _, cx| v.jump(6, cx)))
            .on_action(cx.listener(|v, _: &Jump7, _, cx| v.jump(7, cx)))
            .on_action(cx.listener(|v, _: &Jump8, _, cx| v.jump(8, cx)))
            .on_action(cx.listener(|v, _: &Jump9, _, cx| v.jump(9, cx)))
            .on_action(cx.listener(|v, _: &ThumbBigger, _, cx| v.resize_thumbs(1, cx)))
            .on_action(cx.listener(|v, _: &ThumbSmaller, _, cx| v.resize_thumbs(-1, cx)))
            .on_action(cx.listener(|v, _: &GoBack, _, cx| v.go_history(true, cx)))
            .on_action(cx.listener(|v, _: &GoForward, _, cx| v.go_history(false, cx)))
            .on_action(cx.listener(|v, _: &ToggleMute, _, cx| v.video.update(cx, |p, cx| p.toggle_mute(cx))))
            .on_action(cx.listener(|v, _: &SpeedUp, _, cx| v.video.update(cx, |p, cx| p.change_speed(1, cx))))
            .on_action(cx.listener(|v, _: &SpeedDown, _, cx| v.video.update(cx, |p, cx| p.change_speed(-1, cx))))
            .on_action(cx.listener(|v, _: &ToggleSuperRes, _, cx| v.toggle_superres(cx)))
            .on_action(cx.listener(|v, _: &ToggleInterp, _, cx| v.toggle_interp(cx)))
            .on_action(cx.listener(|v, _: &Open, _, cx| v.prompt_open(cx)))
            .on_action(cx.listener(|v, _: &Trash, _, cx| v.trash_selected(cx)))
            .on_action(cx.listener(|v, _: &UndoTrash, _, cx| v.undo_trash(cx)))
            .on_action(cx.listener(|v, _: &Reveal, _, cx| v.reveal_selected(cx)))
            .on_action(cx.listener(|v, _: &ToggleInfo, _, cx| v.toggle_info(cx)))
            .on_action(cx.listener(|_, _: &ToggleFullscreen, w, _| w.toggle_fullscreen()))
            .on_action(cx.listener(|v, _: &SortName, _, cx| v.set_sort(SortKey::Name, cx)))
            .on_action(cx.listener(|v, _: &SortTaken, _, cx| v.set_sort(SortKey::Taken, cx)))
            .on_action(cx.listener(|v, _: &SortModified, _, cx| v.set_sort(SortKey::Modified, cx)))
            .on_action(cx.listener(|v, _: &SortSize, _, cx| v.set_sort(SortKey::Size, cx)))
            .on_action(cx.listener(|v, _: &ReverseSort, _, cx| v.reverse_sort(cx)))
            .on_action(cx.listener(|v, _: &ShowAll, _, cx| v.set_show(Show::All, cx)))
            .on_action(cx.listener(|v, _: &ShowImages, _, cx| v.set_show(Show::Images, cx)))
            .on_action(cx.listener(|v, _: &ShowVideos, _, cx| v.set_show(Show::Videos, cx)))
            .on_action(cx.listener(|v, _: &Find, w, cx| v.find(w, cx)))
            .on_action(cx.listener(|v, _: &SelectAll, _, cx| v.select_all(cx)))
            .on_action(cx.listener(|v, _: &ClearSelection, _, cx| v.clear_selection(cx)))
            .on_action(cx.listener(|v, _: &ExtendPrev, _, cx| v.extend(-1, cx)))
            .on_action(cx.listener(|v, _: &ExtendNext, _, cx| v.extend(1, cx)))
            .on_action(cx.listener(|v, _: &ExtendUp, _, cx| v.extend(-(v.cols as isize), cx)))
            .on_action(cx.listener(|v, _: &ExtendDown, _, cx| v.extend(v.cols as isize, cx)))
            .on_action(cx.listener(|v, _: &CopyFiles, _, cx| v.copy_selected(cx)))
            .on_action(cx.listener(|v, _: &ToggleSidebar, _, cx| v.toggle_sidebar(cx)))
            .on_action(cx.listener(|v, _: &OpenParent, _, cx| v.open_parent(cx)))
            .on_action(cx.listener(|v, _: &SwitchFocus, _, cx| v.switch_focus(cx)))
            .on_action(cx.listener(|v, _: &TreeOpenStay, _, cx| v.tree_open(true, cx)))
            .on_action(cx.listener(|v, _: &ToggleHelp, _, cx| {
                v.show_help = !v.show_help;
                cx.notify();
            }))
            .on_action(cx.listener(|v, _: &PageUp, _, cx| v.page(-1, cx)))
            .on_action(cx.listener(|v, _: &PageDown, _, cx| v.page(1, cx)))
            .on_action(cx.listener(|v, _: &ExtendFirst, _, cx| v.extend_to(0, cx)))
            .on_action(cx.listener(|v, _: &ExtendLast, _, cx| v.extend_to(isize::MAX, cx)))
            .on_action(cx.listener(|v, _: &ExtendPageUp, _, cx| v.extend(-((v.grid_page_rows() * v.cols.max(1)) as isize), cx)))
            .on_action(cx.listener(|v, _: &ExtendPageDown, _, cx| v.extend((v.grid_page_rows() * v.cols.max(1)) as isize, cx)))
            .on_action(cx.listener(|v, _: &PanLeft, _, cx| v.pan_by(-1., 0., cx)))
            .on_action(cx.listener(|v, _: &PanRight, _, cx| v.pan_by(1., 0., cx)))
            .on_action(cx.listener(|v, _: &PanUp, _, cx| v.pan_by(0., -1., cx)))
            .on_action(cx.listener(|v, _: &PanDown, _, cx| v.pan_by(0., 1., cx)))
            // 全屏看视频时，鼠标碰到左边缘滑出视频列表，离开列表后收回
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                if !v.fullscreen || v.mode != Mode::Single || !v.current_is_video() {
                    return;
                }
                let x = f32::from(ev.position.x);
                if !v.peek && x < 4. {
                    v.peek = true;
                    v.scroll_side();
                    cx.notify();
                } else if v.peek && !v.peek_pinned && x > z(SIDE_W) + 40. {
                    v.peek = false;
                    cx.notify();
                }
            }))
            .on_action(cx.listener(Self::on_prev))
            .on_action(cx.listener(Self::on_next))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_first))
            .on_action(cx.listener(Self::on_last))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_back))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_fit))
            .on_action(cx.listener(Self::on_zoom_actual))
            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(theme::hover()))
            .on_drop(cx.listener(|v, paths: &ExternalPaths, window, cx| {
                if let Some(p) = paths.paths().first() {
                    v.open_path(p, cx);
                    window.focus(&v.focus);
                }
            }))
            .relative()
            .when(!hide_bar, |d| d.child(self.bar(cx)))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .relative()
                    .when(side_docked, |d| d.child(self.video_list(false, cx)))
                    .when(tree_docked, |d| d.child(self.tree_view(cx)))
                    .child(div().flex_1().min_w_0().flex().flex_col().child(body))
                    .when(self.show_info, |d| d.child(self.info_panel(cx)))
                    .when(side_peek, |d| d.child(self.video_list(true, cx))),
            )
            .children(self.notice_view())
            .when(self.show_help, |d| d.child(self.help_view(cx)))
    }
}
