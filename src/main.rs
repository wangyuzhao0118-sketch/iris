//! Iris：本地看图看片。
//!
//! 用法：`iris [文件夹或文件]`
//! 调试：`iris --selftest-decode 路径…` 只解码并打印耗时，不打开窗口；
//! `iris --selftest-video 路径` 取缩略图并播放 3 秒；`iris --selftest-interp 视频 导出目录` 试插帧。
mod anim;
mod help;
mod imageio;
mod library;
mod macos;
mod meta;
mod player;
mod prefs;
mod thumbcache;
mod resume;
mod search;
mod settings;
mod superres;
mod interp;
mod theme;
mod viewer;
mod watch;

use std::path::PathBuf;
use std::time::Instant;

use gpui::{App, Application, Bounds, Focusable, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, actions, point, prelude::*, px, size};

use viewer::*;

actions!(iris, [Quit]);

fn selftest_decode(paths: &[String]) {
    for p in paths {
        let path = PathBuf::from(p);
        let t = Instant::now();
        let info = imageio::info(&path);
        let t_info = t.elapsed();
        let t = Instant::now();
        let thumb = imageio::decode(&path, 384, false);
        let t_thumb = t.elapsed();
        // 缩略图走磁盘缓存再读一次，对比耗时
        let t_cache = thumb.as_ref().ok().and_then(|th| {
            thumbcache::store(&path, 384, th.frames[0].buffer(), None);
            let t = Instant::now();
            thumbcache::load(&path, 384).map(|_| t.elapsed())
        });
        let t = Instant::now();
        let screen = imageio::decode(&path, 3840, true);
        let t_screen = t.elapsed();
        match (info, thumb, screen) {
            (Ok(i), Ok(th), Ok(sc)) => println!(
                "{p}\n  原图 {}×{} {} 帧（{t_info:.1?}）\n  缩略图 {}×{}（{t_thumb:.1?}，缓存 {t_cache:.1?}）\n  屏幕尺寸 {}×{} {} 帧（{t_screen:.1?}）",
                i.width,
                i.height,
                i.frames,
                th.width(),
                th.height(),
                sc.width(),
                sc.height(),
                sc.frames.len()
            ),
            (a, b, c) => println!("{p}\n  失败：{:?} {:?} {:?}", a.err(), b.err().map(|_| ()), c.err().map(|_| ())),
        }
    }
}

/// 图片超分自测：把图缩小 `factor` 倍，再分别用线性插值和 MetalFX 放大回来，和原图比 PSNR，
/// 并把中间一块导出成 PNG（原图 / 线性 / MetalFX）放到 `dir`
fn selftest_superres_image(path: &std::path::Path, factor: f32, dir: &std::path::Path) {
    let reference = match imageio::decode(path, 2400, false) {
        Ok(d) => d.frames.into_iter().next().unwrap().into_buffer(),
        Err(e) => return println!("解码失败：{e}"),
    };
    let (rw, rh) = reference.dimensions();
    let small_px = (rw.max(rh) as f32 / factor).round() as u32;
    let small = imageio::decode(path, small_px, false).unwrap().frames.into_iter().next().unwrap().into_buffer();
    let (sw, sh) = small.dimensions();
    println!("原图 {rw}×{rh}，缩小到 {sw}×{sh}，再放大 {factor} 倍比较");
    let mut up = match superres::ImageUpscaler::new() {
        Ok(u) => u,
        Err(e) => return println!("超分不可用：{e}"),
    };
    let t = Instant::now();
    let fx = up.upscale(small.as_raw(), sw, (0, 0, sw, sh), (rw, rh)).expect("超分失败");
    println!("MetalFX：总 {:.1?}（含创建放大器），GPU {:.2} ms", t.elapsed(), up.last_gpu_ms);
    let fx = image::RgbaImage::from_raw(rw, rh, fx).unwrap();
    let lin = image::imageops::resize(&small, rw, rh, image::imageops::FilterType::Triangle);
    let psnr = |a: &image::RgbaImage| {
        let mse: f64 = a
            .as_raw()
            .chunks_exact(4)
            .zip(reference.as_raw().chunks_exact(4))
            .map(|(p, q)| (0..3).map(|i| (p[i] as f64 - q[i] as f64).powi(2)).sum::<f64>())
            .sum::<f64>()
            / (rw as f64 * rh as f64 * 3.0);
        10.0 * (255.0f64 * 255.0 / mse).log10()
    };
    println!("PSNR（越高越接近原图）：线性 {:.2} dB，MetalFX {:.2} dB", psnr(&lin), psnr(&fx));
    let (cw, ch) = (rw / 3, rh / 3);
    let (x, y) = ((rw - cw) / 2, (rh - ch) / 2);
    for (name, img) in [("reference", &reference), ("bilinear", &lin), ("metalfx", &fx)] {
        let crop = image::imageops::crop_imm(img, x, y, cw, ch).to_image();
        let p = dir.join(format!("{name}.png"));
        std::fs::write(&p, imageio::encode_png(&crop).unwrap()).unwrap();
        println!("已导出 {}", p.display());
    }
}

fn debug_action(name: &str) -> Option<Box<dyn gpui::Action>> {
    Some(match name {
        "prev" => Box::new(Prev),
        "next" => Box::new(Next),
        "up" => Box::new(Up),
        "down" => Box::new(Down),
        "first" => Box::new(First),
        "last" => Box::new(Last),
        "enter" => Box::new(Enter),
        "back" => Box::new(Back),
        "zoom-in" => Box::new(ZoomIn),
        "zoom-out" => Box::new(ZoomOut),
        "zoom-fit" => Box::new(ZoomFit),
        "zoom-actual" => Box::new(ZoomActual),
        "sort-name" => Box::new(SortName),
        "sort-taken" => Box::new(SortTaken),
        "sort-modified" => Box::new(SortModified),
        "reverse" => Box::new(ReverseSort),
        "show-all" => Box::new(ShowAll),
        "show-images" => Box::new(ShowImages),
        "show-videos" => Box::new(ShowVideos),
        "select-all" => Box::new(SelectAll),
        "clear" => Box::new(ClearSelection),
        "extend-prev" => Box::new(ExtendPrev),
        "extend-next" => Box::new(ExtendNext),
        "extend-up" => Box::new(ExtendUp),
        "extend-down" => Box::new(ExtendDown),
        "reveal" => Box::new(Reveal),
        "sidebar" => Box::new(ToggleSidebar),
        "parent" => Box::new(OpenParent),
        "fullscreen" => Box::new(ToggleFullscreen),
        "sort-size" => Box::new(SortSize),
        "play-pause" => Box::new(PlayPause),
        "seek-back" => Box::new(SeekBack),
        "seek-forward" => Box::new(SeekForward),
        "mute" => Box::new(ToggleMute),
        "speed-up" => Box::new(SpeedUp),
        "speed-down" => Box::new(SpeedDown),
        "trash" => Box::new(Trash),
        "undo" => Box::new(UndoTrash),
        "info" => Box::new(ToggleInfo),
        "superres" => Box::new(ToggleSuperRes),
        "interp" => Box::new(ToggleInterp),
        "tab" => Box::new(SwitchFocus),
        "space-tree" => Box::new(TreeOpenStay),
        "help" => Box::new(ToggleHelp),
        "page-up" => Box::new(PageUp),
        "page-down" => Box::new(PageDown),
        "extend-first" => Box::new(ExtendFirst),
        "extend-last" => Box::new(ExtendLast),
        "pan-left" => Box::new(PanLeft),
        "pan-right" => Box::new(PanRight),
        "pan-up" => Box::new(PanUp),
        "pan-down" => Box::new(PanDown),
        "seek-back-long" => Box::new(SeekBackLong),
        "seek-forward-long" => Box::new(SeekForwardLong),
        "step-back" => Box::new(StepBack),
        "step-forward" => Box::new(StepForward),
        "jump-0" => Box::new(Jump0),
        "jump-1" => Box::new(Jump1),
        "jump-5" => Box::new(Jump5),
        "jump-9" => Box::new(Jump9),
        "thumb-bigger" => Box::new(ThumbBigger),
        "thumb-smaller" => Box::new(ThumbSmaller),
        "go-back" => Box::new(GoBack),
        "go-forward" => Box::new(GoForward),
        "wait" => return Some(Box::new(gpui::NoAction)),
        _ => return None,
    })
}

fn main() {
    viewer::START.get_or_init(Instant::now);
    prefs::migrate_from_lumen();
    theme::set_look(prefs::load().look);
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--selftest-decode") {
        return selftest_decode(&args[1..]);
    }
    // --selftest-superres-image 图片 倍数 导出目录
    if args.len() == 4 && args[0] == "--selftest-superres-image" {
        return selftest_superres_image(std::path::Path::new(&args[1]), args[2].parse().expect("倍数要是数字"), std::path::Path::new(&args[3]));
    }
    // --selftest-superres 视频 宽 高 导出目录
    if args.len() == 5 && args[0] == "--selftest-superres" {
        let n = |i: usize| args[i].parse::<u32>().expect("宽高要是数字");
        return player::selftest_superres(std::path::Path::new(&args[1]), (n(2), n(3)), std::path::Path::new(&args[4]));
    }
    // --selftest-interp 视频 导出目录
    if args.len() == 3 && args[0] == "--selftest-interp" {
        return player::selftest_interp(std::path::Path::new(&args[1]), std::path::Path::new(&args[2]));
    }
    if args.len() == 2 && args[0] == "--selftest-video" {
        return player::selftest(std::path::Path::new(&args[1]));
    }
    let debug_actions = args.iter().position(|a| a == "--debug-actions").and_then(|i| args.get(i + 1)).cloned();
    // 动作间隔（毫秒），默认 800；测连续翻图时调小
    let debug_interval: u64 =
        args.iter().position(|a| a == "--debug-interval").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(800);
    let open: Option<PathBuf> =
        args.iter().enumerate().find(|(i, a)| !a.starts_with('-') && (*i == 0 || !args[i - 1].starts_with("--debug-"))).map(|(_, a)| PathBuf::from(a));

    // 启动几秒后在后台检查缩略图缓存大小，超了就删掉最久没用的
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(5));
        let (total, removed) = thumbcache::trim();
        if removed > 0 {
            eprintln!("缩略图缓存 {}，清理了 {removed} 个文件", library::fmt_bytes(total));
        }
    });

    // Finder「打开方式」、拖到 Dock 图标：系统发来 file:// 地址，转交给窗口
    let (url_tx, mut url_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();
    let app = Application::new();
    app.on_open_urls(move |urls| {
        let _ = url_tx.unbounded_send(urls);
    });
    app.run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-o", Open, None),
            KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, None),
            KeyBinding::new("cmd-1", SortName, None),
            KeyBinding::new("cmd-2", SortTaken, None),
            KeyBinding::new("cmd-3", SortModified, None),
            KeyBinding::new("cmd-4", SortSize, None),
            KeyBinding::new("cmd-f", Find, None),
            KeyBinding::new("cmd-up", OpenParent, None),
            KeyBinding::new("cmd-c", CopyFiles, None),
            KeyBinding::new("cmd-backspace", Trash, None),
            KeyBinding::new("cmd-z", UndoTrash, None),
            KeyBinding::new("cmd-r", Reveal, None),
            KeyBinding::new("alt-1", ShowAll, None),
            KeyBinding::new("alt-2", ShowImages, None),
            KeyBinding::new("alt-3", ShowVideos, None),
            KeyBinding::new("cmd-[", GoBack, None),
            KeyBinding::new("cmd-]", GoForward, None),
            KeyBinding::new("cmd-=", ThumbBigger, Some("Grid")),
            KeyBinding::new("cmd-+", ThumbBigger, Some("Grid")),
            KeyBinding::new("cmd--", ThumbSmaller, Some("Grid")),
            KeyBinding::new("cmd-=", ThumbBigger, Some("Tree")),
            KeyBinding::new("cmd-+", ThumbBigger, Some("Tree")),
            KeyBinding::new("cmd--", ThumbSmaller, Some("Tree")),
            // 网格
            KeyBinding::new("left", Prev, Some("Grid")),
            KeyBinding::new("right", Next, Some("Grid")),
            KeyBinding::new("up", Up, Some("Grid")),
            KeyBinding::new("down", Down, Some("Grid")),
            KeyBinding::new("home", First, Some("Grid")),
            KeyBinding::new("end", Last, Some("Grid")),
            KeyBinding::new("enter", Enter, Some("Grid")),
            KeyBinding::new("space", Enter, Some("Grid")),
            KeyBinding::new("f", ToggleFullscreen, Some("Grid")),
            KeyBinding::new("i", ToggleInfo, Some("Grid")),
            KeyBinding::new("/", Find, Some("Grid")),
            KeyBinding::new("l", ToggleSidebar, Some("Grid")),
            KeyBinding::new("cmd-a", SelectAll, Some("Grid")),
            KeyBinding::new("escape", ClearSelection, Some("Grid")),
            KeyBinding::new("shift-left", ExtendPrev, Some("Grid")),
            KeyBinding::new("shift-right", ExtendNext, Some("Grid")),
            KeyBinding::new("shift-up", ExtendUp, Some("Grid")),
            KeyBinding::new("shift-down", ExtendDown, Some("Grid")),
            KeyBinding::new("pageup", PageUp, Some("Grid")),
            KeyBinding::new("pagedown", PageDown, Some("Grid")),
            KeyBinding::new("shift-home", ExtendFirst, Some("Grid")),
            KeyBinding::new("shift-end", ExtendLast, Some("Grid")),
            KeyBinding::new("shift-pageup", ExtendPageUp, Some("Grid")),
            KeyBinding::new("shift-pagedown", ExtendPageDown, Some("Grid")),
            KeyBinding::new("tab", SwitchFocus, Some("Grid")),
            KeyBinding::new("shift-tab", SwitchFocus, Some("Grid")),
            // 文件夹树（Tab 切过来以后）
            KeyBinding::new("up", Up, Some("Tree")),
            KeyBinding::new("down", Down, Some("Tree")),
            KeyBinding::new("left", Prev, Some("Tree")),
            KeyBinding::new("right", Next, Some("Tree")),
            KeyBinding::new("home", First, Some("Tree")),
            KeyBinding::new("end", Last, Some("Tree")),
            KeyBinding::new("pageup", PageUp, Some("Tree")),
            KeyBinding::new("pagedown", PageDown, Some("Tree")),
            KeyBinding::new("enter", Enter, Some("Tree")),
            KeyBinding::new("space", TreeOpenStay, Some("Tree")),
            KeyBinding::new("escape", Back, Some("Tree")),
            KeyBinding::new("tab", SwitchFocus, Some("Tree")),
            KeyBinding::new("shift-tab", SwitchFocus, Some("Tree")),
            KeyBinding::new("l", ToggleSidebar, Some("Tree")),
            KeyBinding::new("f", ToggleFullscreen, Some("Tree")),
            KeyBinding::new("i", ToggleInfo, Some("Tree")),
            KeyBinding::new("/", Find, Some("Tree")),
            // 快捷键面板：各处都能打开，打开时只认关闭的键
            KeyBinding::new("?", ToggleHelp, Some("Grid")),
            KeyBinding::new("?", ToggleHelp, Some("Tree")),
            KeyBinding::new("?", ToggleHelp, Some("Single")),
            KeyBinding::new("?", ToggleHelp, Some("Video")),
            KeyBinding::new("?", ToggleHelp, Some("Help")),
            KeyBinding::new("escape", Back, Some("Help")),
            KeyBinding::new("enter", Back, Some("Help")),
            KeyBinding::new("i", ToggleInfo, Some("Single")),
            KeyBinding::new("i", ToggleInfo, Some("Video")),
            // 单张
            KeyBinding::new("left", Prev, Some("Single")),
            KeyBinding::new("right", Next, Some("Single")),
            KeyBinding::new("up", Prev, Some("Single")),
            KeyBinding::new("down", Next, Some("Single")),
            KeyBinding::new("space", Next, Some("Single")),
            KeyBinding::new("shift-space", Prev, Some("Single")),
            KeyBinding::new("home", First, Some("Single")),
            KeyBinding::new("end", Last, Some("Single")),
            KeyBinding::new("escape", Back, Some("Single")),
            KeyBinding::new("enter", Back, Some("Single")),
            KeyBinding::new("=", ZoomIn, Some("Single")),
            KeyBinding::new("+", ZoomIn, Some("Single")),
            KeyBinding::new("shift-=", ZoomIn, Some("Single")),
            KeyBinding::new("-", ZoomOut, Some("Single")),
            KeyBinding::new("0", ZoomFit, Some("Single")),
            KeyBinding::new("1", ZoomActual, Some("Single")),
            KeyBinding::new("f", ToggleFullscreen, Some("Single")),
            KeyBinding::new("s", ToggleSuperRes, Some("Single")),
            KeyBinding::new("shift-left", PanLeft, Some("Single")),
            KeyBinding::new("shift-right", PanRight, Some("Single")),
            KeyBinding::new("shift-up", PanUp, Some("Single")),
            KeyBinding::new("shift-down", PanDown, Some("Single")),
            // 视频：← → 快退快进，↑ ↓ 切换文件
            KeyBinding::new("space", PlayPause, Some("Video")),
            KeyBinding::new("k", PlayPause, Some("Video")),
            KeyBinding::new("left", SeekBack, Some("Video")),
            KeyBinding::new("right", SeekForward, Some("Video")),
            KeyBinding::new("up", Prev, Some("Video")),
            KeyBinding::new("down", Next, Some("Video")),
            KeyBinding::new("pageup", Prev, Some("Video")),
            KeyBinding::new("pagedown", Next, Some("Video")),
            KeyBinding::new("home", First, Some("Video")),
            KeyBinding::new("end", Last, Some("Video")),
            KeyBinding::new("escape", Back, Some("Video")),
            KeyBinding::new("enter", Back, Some("Video")),
            KeyBinding::new("m", ToggleMute, Some("Video")),
            KeyBinding::new("s", ToggleSuperRes, Some("Video")),
            KeyBinding::new("c", ToggleInterp, Some("Video")),
            KeyBinding::new("l", ToggleSidebar, Some("Video")),
            KeyBinding::new("]", SpeedUp, Some("Video")),
            KeyBinding::new("[", SpeedDown, Some("Video")),
            KeyBinding::new("f", ToggleFullscreen, Some("Video")),
            KeyBinding::new("shift-left", SeekBackLong, Some("Video")),
            KeyBinding::new("shift-right", SeekForwardLong, Some("Video")),
            KeyBinding::new(",", StepBack, Some("Video")),
            KeyBinding::new(".", StepForward, Some("Video")),
            KeyBinding::new("0", Jump0, Some("Video")),
            KeyBinding::new("1", Jump1, Some("Video")),
            KeyBinding::new("2", Jump2, Some("Video")),
            KeyBinding::new("3", Jump3, Some("Video")),
            KeyBinding::new("4", Jump4, Some("Video")),
            KeyBinding::new("5", Jump5, Some("Video")),
            KeyBinding::new("6", Jump6, Some("Video")),
            KeyBinding::new("7", Jump7, Some("Video")),
            KeyBinding::new("8", Jump8, Some("Video")),
            KeyBinding::new("9", Jump9, Some("Video")),
        ]);
        cx.bind_keys(search::bindings());
        cx.on_action(|_: &Quit, cx| cx.quit());
        // 只有一个窗口，关掉就退出（退出时播放器会记下播放位置）
        // 关掉主窗口就退出；只关设置窗口不退出
        cx.on_window_closed(|cx| {
            if !cx.windows().iter().any(|w| w.downcast::<Viewer>().is_some()) {
                cx.quit();
            }
        })
        .detach();
        cx.on_action(|_: &settings::OpenSettings, cx| settings::open(cx));
        cx.bind_keys(settings::bindings());
        theme::set_system(cx.window_appearance());
        cx.set_menus(vec![
            Menu {
                name: "Iris".into(),
                items: vec![MenuItem::action("设置…", settings::OpenSettings), MenuItem::separator(), MenuItem::action("退出 Iris", Quit)],
            },
            Menu {
                name: "文件".into(),
                items: vec![
                    MenuItem::action("打开…", Open),
                    MenuItem::action("上一级文件夹", OpenParent),
                    MenuItem::action("后退", GoBack),
                    MenuItem::action("前进", GoForward),
                    MenuItem::action("在 Finder 中显示", Reveal),
                    MenuItem::action("拷贝文件", CopyFiles),
                    MenuItem::separator(),
                    MenuItem::action("移到废纸篓", Trash),
                    MenuItem::action("撤销移到废纸篓", UndoTrash),
                ],
            },
            Menu {
                name: "编辑".into(),
                items: vec![
                    MenuItem::action("全选", SelectAll),
                    MenuItem::action("取消选择", ClearSelection),
                    MenuItem::separator(),
                    MenuItem::action("搜索文件名", Find),
                ],
            },
            Menu {
                name: "显示".into(),
                items: vec![
                    MenuItem::action("按名称排序", SortName),
                    MenuItem::action("按拍摄时间排序", SortTaken),
                    MenuItem::action("按修改时间排序", SortModified),
                    MenuItem::action("按大小排序", SortSize),
                    MenuItem::action("反向排序", ReverseSort),
                    MenuItem::separator(),
                    MenuItem::action("显示全部", ShowAll),
                    MenuItem::action("只看图片", ShowImages),
                    MenuItem::action("只看视频", ShowVideos),
                    MenuItem::separator(),
                    MenuItem::action("放大", ZoomIn),
                    MenuItem::action("缩小", ZoomOut),
                    MenuItem::action("适应窗口", ZoomFit),
                    MenuItem::action("实际像素", ZoomActual),
                    MenuItem::action("放大缩略图", ThumbBigger),
                    MenuItem::action("缩小缩略图", ThumbSmaller),
                    MenuItem::separator(),
                    MenuItem::action("显示信息", ToggleInfo),
                    MenuItem::action("超分（MetalFX）", ToggleSuperRes),
                    MenuItem::action("视频插帧", ToggleInterp),
                    MenuItem::action("侧栏（文件夹 / 视频列表）", ToggleSidebar),
                    MenuItem::action("全屏", ToggleFullscreen),
                    MenuItem::separator(),
                    MenuItem::action("键盘快捷键", ToggleHelp),
                ],
            },
        ]);
        let bounds = Bounds::centered(None, size(px(1280.), px(840.)), cx);
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Iris".into()),
                        appears_transparent: true,
                        traffic_light_position: Some(point(px(14.), px(13.))),
                    }),
                    window_min_size: Some(size(px(560.), px(400.))),
                    ..Default::default()
                },
                |window, cx| {
                    // 「跟随系统」：系统切换深浅色时重画
                    window
                        .observe_window_appearance(|window, cx| {
                            theme::set_system(window.appearance());
                            cx.refresh_windows();
                        })
                        .detach();
                    let v = cx.new(|cx| {
                        let mut v = Viewer::new(cx);
                        if let Some(p) = &open {
                            v.open_path(p, cx);
                        }
                        v
                    });
                    window.focus(&v.focus_handle(cx));
                    v
                },
            )
            .unwrap();
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some(urls) = url_rx.next().await {
                // 选了多个文件时打开第一个所在的文件夹并选中它
                let Some(path) = urls.iter().find_map(|u| library::path_from_url(u)) else { continue };
                eprintln!("open-url: {}", path.display());
                window
                    .update(cx, |v, window, cx| {
                        v.open_path(&path, cx);
                        window.activate_window();
                        cx.activate(true);
                    })
                    .ok();
            }
        })
        .detach();
        // 调试：--debug-actions next,enter,zoom-actual,… 每隔 0.8 秒执行一个动作，方便截图检查各个状态
        if let Some(list) = debug_actions.clone() {
            cx.spawn(async move |cx| {
                for name in list.split(',') {
                    cx.background_executor().timer(std::time::Duration::from_millis(debug_interval)).await;
                    match debug_action(name.trim()) {
                        Some(action) => {
                            window.update(cx, |_, window, cx| window.dispatch_action(action, cx)).ok();
                        }
                        None => {
                            let cmd = name.trim().to_string();
                            let ok = cx.update(|cx| settings::debug_command(&cmd, cx)).unwrap_or(false)
                                || window.update(cx, |v, _, cx| v.debug_command(&cmd, cx)).unwrap_or(false);
                            if !ok {
                                eprintln!("未知动作：{name}");
                                continue;
                            }
                        }
                    }
                    // 等动作处理完再打印状态
                    cx.background_executor().timer(std::time::Duration::from_millis(300.min(debug_interval / 2))).await;
                    let state = window.update(cx, |v, _, cx| v.debug_state(cx)).unwrap_or_default();
                    eprintln!("debug-action {name}: {state}");
                }
            })
            .detach();
        }
        cx.activate(true);
    });
}
