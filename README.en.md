# Iris: a local photo and video viewer

[中文](README.md) | English

A small macOS app for browsing photos and videos on your disk. Open a folder to see a thumbnail grid, press Return to view one item, use the arrow keys to move between items, and press Esc to go back to the grid. Built with Rust + GPUI. Images are decoded with the system's ImageIO; videos are hardware-decoded by AVPlayer and drawn directly with Metal.

> The interface is currently in Chinese only. This README gives English meanings next to the on-screen labels.

## Download

Get the latest `Iris-x.y.z-macos-arm64.zip` from [Releases](https://github.com/wangyuzhao0118-sketch/iris/releases), unzip it and move `Iris.app` to Applications. Requires an Apple silicon Mac running macOS 13 or later. The app is not notarized: on first launch, right-click it in Finder and choose **Open**, or click **Open Anyway** in System Settings → Privacy & Security.

## About the name

*Iris* is both the iris of the eye and the aperture of a camera. Its symbol Ir is iridium, an element named after Iris, goddess of the rainbow, because its salts come in many colours. The icon follows the style of its sibling project Lithium: a black rounded square with the element symbol in bold white. The older photo-style icon is kept at `assets/icon-options/lumen-photo.svg`.

Iris used to be called Lumen. On first launch it moves `~/Library/Caches/Lumen` and `~/Library/Application Support/Lumen` to matching `Iris` folders, so playback positions, settings and the thumbnail cache carry over. `./bundle.sh` also removes the old `target/Lumen.app` and unregisters it from "Open With".

Videos remember where you stopped (stored in `~/Library/Application Support/Iris/positions.txt`) and resume from there next time. Formats that macOS's built-in decoders do not handle, such as mkv, webm and avi, are not supported yet.

## Folder tree

The folder tree sits to the left of the grid, rooted at the folder you opened. Click a name to open it in the grid; click the triangle (or double-click) to expand or collapse it. Subfolders are read the first time they are expanded and refreshed on every expand, and subfolders created or deleted inside the current folder appear and disappear automatically. **上一级** (Up) moves the tree's root up one level; ⌘↑ opens the parent folder directly (the tree's root follows if needed). The opened folder is always revealed: every level above it is expanded and the tree scrolls to it. Packages such as Photos libraries and apps, and hidden folders, are not shown, and symbolic links are not followed. Press L to show or hide the tree (remembered); it hides automatically when the window is narrower than 760 points.

## Sorting, filtering and selection

The grid's top bar sorts by name, date taken, date modified or size; click the active option again to reverse it (↑ means smallest / oldest first, ↓ the opposite). Date taken comes from EXIF (only the file header is read, so a few thousand photos take a second or two; the grid re-sorts once it is done in the background). Images without EXIF, and videos, use the earlier of the file's creation and modification dates. **全部 / 图片 / 视频** (All / Images / Videos) limit the grid to one kind, and the search box on the right filters by file name (case-insensitive; every space-separated word must match; input methods such as Chinese work). Sort order and the kind filter are saved in `~/Library/Application Support/Iris/prefs.txt`; the search text is cleared when you change folders.

In the grid, ⌘-click adds or removes an item, ⇧-click or ⇧ + arrow keys select a range, ⌘A selects all, and Esc clears the selection. With several items selected, ⌘⌫ moves them all to the Trash (⌘Z puts them back), ⌘R reveals them in Finder, and ⌘C puts the files on the clipboard so you can paste them into Finder or a chat window.

Thumbnails are cached in `~/Library/Caches/Iris/thumbs`. A cached thumbnail is invalidated when its file changes, and when the cache grows past 512 MB the least recently used entries are removed shortly after launch.

## Watching videos: list and full screen

While a video plays, the left side shows the current folder's videos (with the same sort, filter and search as the grid): thumbnail, name and duration, with the playing one highlighted; click one to switch. ↑ ↓, PageUp / PageDown and the ⏮ ⏭ buttons move between videos only, skipping images; Home / End go to the first / last video. Press L or click **列表** (List) to show or hide it (remembered); it hides automatically when the window is narrower than 760 points. When you switch, the new video's thumbnail is shown enlarged until its first frame is ready, so the screen never goes black.

Double-click the picture, press F or click **全屏** (Full screen) to go full screen (a single click still plays / pauses; it waits 0.25 s to make sure it is not a double-click). In full screen there is no top bar and the controls float translucently over the bottom of the video. While playing, they hide together with the pointer after 2 seconds without mouse movement and come back when you move the mouse. Touch the left edge of the screen to slide the video list out; it slides back when the pointer leaves, unless you opened it with L. Esc leaves full screen. Viewing a photo in full screen also hides the top bar.

## Settings (⌘,)

Iris → **设置…** (Settings…) in the menu bar, or ⌘,. A small separate window with categories on the left and options on the right. Changes apply to the main window immediately and are saved automatically (in the same `prefs.txt` as the sort order).

- **外观 (Appearance)**
  - Theme: Dark, Light (shared with Lithium), Follow System (switches between dark and light with macOS), plus Paper (warm yellowed beige), Mist (cool light grey), Graphite (neutral dark grey that interferes least with photo colours), Midnight (deep navy) and Forest (dark green).
  - Viewer background: follow theme / black / dark grey / neutral grey. This is the colour behind a single photo or a video playing in the window; videos in full screen always have a black background.
- **文字 (Text)**
  - Interface font: any font installed on the system, each name shown in its own font. Missing Chinese characters fall back to the system font.
  - Text size: small / standard / large / extra large. Text, spacing and sidebar row heights scale together, with a preview below.

Each page has **恢复默认** (Restore Defaults) in its lower-right corner.

## Super-resolution (MetalFX)

When a video's resolution is lower than the area it is shown in (for example 720p or 1080p on a 4K / 2K display), Iris upscales it with MetalFX spatial scaling (`MTLFXSpatialScaler`) to the actual pixel size on screen, up to 3×. Videos that are already sharp enough are left alone. Press S or click **超分** (Super-res) in the controls to toggle it for comparison.

GPUI can only display video frames in 420f (YUV), so each frame is converted to RGB with a compute shader, upscaled by MetalFX, then converted back to 420f. Both conversions use the same matrix GPUI uses to display video, so colours do not change when you toggle it. Measured on an M6 Mac mini:

| Upscale | Total per frame | GPU part |
|---|---|---|
| 1280×720 → 2560×1440 | 1.9 ms | 1.4 ms |
| 1280×720 → 3840×2160 | 1.7 ms | 1.3 ms |

Photos get the same treatment. When you zoom a photo past 115%, its pixels no longer cover the screen's pixels. About 150 ms after you stop zooming or panning, the visible part is upscaled with MetalFX to screen resolution (up to 3×) and laid over the original. Zooming, panning or switching photos falls back to normal display until you stop again. Animated GIFs and images with transparency are skipped. S toggles it here too, and the status bar shows **超分** while it is active. A region of about 2000×1600 takes roughly 12–30 ms (about 1.4 ms on the GPU; the rest is upload and readback).

Tested on the system wallpaper DefaultAerial.jpg by shrinking it and scaling it back to full size, then comparing with the original (PSNR, higher is closer):

| Upscale | Bilinear | MetalFX |
|---|---|---|
| 2× | 34.22 dB | 35.09 dB |
| 3× | 31.09 dB | 31.53 dB |

To the eye, MetalFX gives visibly sharper ridgelines and water edges, at the cost of occasional slight ringing along edges.

The open folder is watched: adding, deleting, renaming or overwriting files in Finder refreshes the grid automatically. Press I to open the info panel, which shows dimensions, colour profile, camera, lens, aperture / shutter / ISO and GPS coordinates; for videos it shows codec, frame rate, bit rate and audio details.

## Frame interpolation (smooth mode)

For 24 / 25 / 30 fps videos, Iris adds a frame halfway between each pair of frames, so they play at 48 / 50 / 60 fps and pans and motion look smoother. It is on by default; press C or click **插帧** (Interpolation) in the controls to toggle it (remembered). While it is working, the button reads **插帧 2×**. Two methods are used depending on the frame size:

| Source | Method | Per frame (M6 Mac mini) | Frame rates |
|---|---|---|---|
| Up to 1080p | VideoToolbox frame interpolation (`VTFrameRateConversion`, macOS 15.4+) | 12–27 ms | about 30 fps and below |
| Above 1080p up to 4K | VideoToolbox optical flow + MetalFX interpolation (`MTLFXFrameInterpolator`, macOS 26+) | 22–32 ms | 25 fps and below |

- At 4K, VideoToolbox needs over 45 ms per frame, longer than the 41.7 ms between frames at 24 fps, so MetalFX is used instead. MetalFX interpolation is designed for games and needs per-pixel motion vectors and depth. The motion vectors come from VideoToolbox optical flow computed on a half-size frame and scaled up. Optical flow only outputs 1/8 resolution anyway, so shrinking the input barely affects quality and nearly doubles the speed. Depth is a constant.
- MetalFX quality is lower than VideoToolbox. On a test video with a known correct answer, PSNR at 4K is 32.0 dB vs 37.7 dB (19.7 dB without interpolation). The difference is ghosting at the edges where moving objects uncover the background: without real depth it cannot tell what is in front. So VideoToolbox is still used up to 1080p.
- 50 / 60 fps sources are already smooth and are not interpolated. Nor is anything where frame rate × playback speed exceeds the limit (40 up to 1080p, 26 for 4K; for example 24 fps at 2× speed, or 4K at 1.25×), or anything above 4K. Pressing C in these cases explains why.
- Interpolation runs on its own thread and never blocks the interface. Iris reads frames about 0.1 s ahead (`AVPlayerItemVideoOutput` can return frames for future times), queues interpolated frames by timestamp and shows each one when its time comes. While interpolating, it checks every 4 ms which frame to show.
- Interpolation only accepts half-float RGBA (`RGhA`), so each frame is converted from 420f with `VTPixelTransferSession` and back again afterwards. Each conversion takes about 0.6 ms at 1080p and about 1.5 ms at 4K. The source frame's colour information (YCbCr matrix, primaries) is copied over first, so SD videos do not shift colour.
- Interpolated frames go through super-resolution just like original frames.
- With very fast motion and occlusion, interpolated frames can occasionally show slight warping at edges. If you dislike the "soap opera effect", turn it off.

## Running

```bash
cargo run --release -- ~/Pictures
```

You can also start it without arguments and drag a folder into the window, or press ⌘O to choose one.

## Building the app

```bash
./bundle.sh
```

This produces `target/Iris.app`, which you can drag into Applications. Once installed, Iris shows up under right-click → **Open With** for images, videos and folders in Finder, and you can drop files onto its Dock icon. The icon source is `assets/AppIcon.svg`; after editing it, run `tools/make-icon.sh assets/AppIcon.svg` to regenerate `AppIcon.icns`.

## Keyboard shortcuts

| Where | Keys | Action |
|---|---|---|
| Grid | Arrow keys | Move the selection |
| Grid | ⌘-click / ⇧-click | Add or remove / select a range |
| Grid | ⇧ + arrow keys | Extend the selection |
| Grid | ⌘A / Esc | Select all / clear selection (clears the search when nothing is multi-selected) |
| Grid | ⌘F or / | Search file names (Return or ↓ goes back to the grid, Esc clears) |
| Grid | Return / double-click | Open |
| Grid | L | Show / hide the folder tree |
| Grid | ⌘= / ⌘- | Larger / smaller thumbnails (5 sizes, remembered) |
| Anywhere | ⌘↑ | Open the parent folder |
| Anywhere | ⌘[ / ⌘] | Back / forward through visited folders (going back reselects the file you had selected) |
| Grid | Home / End | First / last item |
| Grid | PageUp / PageDown | Move one screen |
| Grid | ⇧Home / ⇧End / ⇧PageUp / ⇧PageDown | Extend the selection to the start / end / by one screen |
| Grid | Tab | Move keyboard focus to the folder tree (shows it first if hidden) |
| Folder tree | ↑ ↓ / PageUp PageDown / Home End | Move the cursor |
| Folder tree | → / ← | Expand, then enter the subfolder / collapse, then go to the parent (at the root, moves the tree up a level) |
| Folder tree | Return / Space | Open the folder and return to the grid / open the folder and stay in the tree |
| Folder tree | Tab / Esc | Back to the grid |
| Single photo | ← → / Space | Previous / next |
| Single photo | Esc | Back to the grid |
| Single photo | = / - | Zoom in / out |
| Single photo | 0 / 1 | Fit to window / actual pixels |
| Single photo | Scroll wheel, or ⌘ + trackpad scroll | Zoom around the pointer |
| Single photo | Drag, trackpad scroll, or ⇧ + arrow keys | Pan when zoomed in |
| Single photo | Double-click | Toggle between fit to window and actual pixels |
| Single photo | S | Toggle MetalFX super-resolution (applies above 115% zoom) |
| Video | Space / K / click the picture | Play / pause |
| Video | Double-click the picture / F | Full screen |
| Video | L | Show / hide the video list |
| Video | ← → | Back / forward 5 seconds |
| Video | ⇧← / ⇧→ | Back / forward 30 seconds |
| Video | , / . | Previous / next frame (pauses first if playing) |
| Video | 1 – 9 / 0 | Jump to 10% – 90% of the video / back to the start |
| Video | ↑ ↓ / PageUp PageDown | Previous / next video (skips images) |
| Video | [ / ] | Slower / faster (0.5× – 3×) |
| Video | M | Mute |
| Video | S | Toggle MetalFX super-resolution |
| Video | C | Toggle frame interpolation (doubles the frame rate, up to 4K) |
| Video | Esc | Back to the grid |
| Anywhere | ? | Shortcut panel listing the keys for where you are (menu: 显示 → 键盘快捷键, View → Keyboard Shortcuts) |
| Anywhere | I | Show / hide the info panel |
| Anywhere | ⌘⌫ | Move to Trash (all selected items in the grid) |
| Anywhere | ⌘Z | Undo Move to Trash (puts files back where they were) |
| Anywhere | ⌘R | Reveal in Finder |
| Anywhere | ⌘C | Copy files, ready to paste into Finder or a chat window |
| Anywhere | ⌥1 / ⌥2 / ⌥3 | Show all / images only / videos only |
| Anywhere | ⌘1 / ⌘2 / ⌘3 / ⌘4 | Sort by name / date taken / date modified / size (press again to reverse) |
| Anywhere | ⌘O | Open a file or folder |
| Anywhere | F / ⌃⌘F | Full screen |
| Anywhere | ⌘, | Settings (⌘W / Esc closes the settings window) |

## Debugging

```bash
# Decode only, print sizes and timings, no window
cargo run --release -- --selftest-decode a.jpg b.heic
# Grab a video thumbnail and play for 3 seconds, printing frame count and size
cargo run --release -- --selftest-video a.mp4
# Super-resolution self-test: upscale one frame to 2560×1440, print timings, and export the original,
# bilinear and MetalFX frames as PNGs to /tmp/sr
cargo run --release -- --selftest-superres a.mp4 2560 1440 /tmp/sr
# Interpolation self-test: play 3 seconds without a window, print how many frames were interpolated, time per
# frame and how many arrived before their display time, and export previous / interpolated / next frames as PNGs
cargo run --release -- --selftest-interp a.mp4 /tmp/fi
# Photo super-resolution self-test: shrink 3× and scale back, print bilinear and MetalFX PSNR against the
# original, and export a crop from the middle for comparison
cargo run --release -- --selftest-superres-image a.jpg 3 /tmp/isr
# Run one action every 0.8 s after launch and print the current state to the terminal, for screenshot checks
cargo run --release -- ~/Pictures --debug-actions next,enter,zoom-actual,back
# Folder tree: tree-open:ROW opens, tree-toggle:ROW expands / collapses, parent goes up a level
cargo run --release -- ~/Pictures --debug-actions parent,tree-toggle:1,tree-open:2
# Sorting, filtering, selection: search:WORD sets the search; click: / cmd-click: / shift-click: plus a cell
# index simulate clicks
cargo run --release -- ~/Pictures --debug-actions sort-taken,reverse,show-images,search:beach,clear,click:0,shift-click:3,cmd-click:1
# Settings: settings:look / settings:text open a page; look:KEY=VALUE changes appearance directly
# (theme=dark|light|system|paper|mist|graphite|midnight|forest, stage=theme|black|dark|gray, size=s|m|l|xl,
# font=NAME|system)
cargo run --release -- ~/Pictures --debug-actions settings:text,look:theme=light,look:size=l,settings:close
# Keyboard: tab focuses the folder tree, space-tree opens in the tree without leaving it, help opens the shortcut
# panel; also page-up/down, extend-first/last, pan-left/right/up/down
cargo run --release -- ~/Pictures --debug-actions tab,down,next,enter,help,back,page-down
# More keys: jump-0/1/5/9 jump to the start / 10% / 50% / 90%, step-back/forward step one frame,
# seek-back-long/forward-long jump 30 s, thumb-bigger/smaller change thumbnail size, go-back/forward folder history
cargo run --release -- a.mp4 --debug-actions wait,jump-5,step-forward,step-back,seek-forward-long
# Video: interp toggles interpolation; "插帧=" in the state shows original frames per second, interpolated
# frames, late frames and time per interpolated frame
cargo run --release -- a.mp4 --debug-actions wait,wait,interp,wait,speed-up,speed-up
# Slow animations down 8× to inspect in-between frames; put the thumbnail cache somewhere else
IRIS_SLOW_ANIM=8 IRIS_CACHE_DIR=/tmp/iris-cache cargo run --release -- ~/Pictures
# Print timings for launch, folder scan and each photo switch; a smaller --debug-interval simulates holding an arrow key
IRIS_TIMING=1 cargo run --release -- ~/Pictures --debug-interval 60 --debug-actions enter,next,next,next
```

## Performance (M6 Mac mini, 40 JPEGs at 6000×4000)

| Measure | Result |
|---|---|
| Launch to first frame | about 150 ms (190–330 ms counting from the `open` command) |
| Folder scan finished | about 175–230 ms |
| Switching photos: key handling | about 0.01 ms |
| Switching photos: render | about 0.5 ms |
| Switching photos: key press to drawn | usually about 9 ms (within one frame), 12–18 ms for the first few |

## Progress

- [x] M1: open folders, thumbnail grid, single photo view (zoom, pan, switching, preloading, animated GIFs)
- [x] M2: video playback (AVPlayer + Metal player ported from the sibling project Lithium), upright portrait videos, video thumbnails and durations, remembered playback position
- [x] M3: on-disk thumbnail cache, transitions (thumbnail fade-in, zoom into single view, sliding cross-fade when switching), Finder "Open With" and dropping onto the Dock, icon and bundle.sh
- [x] M4: info panel (EXIF / video codec), Move to Trash with undo, Reveal in Finder, automatic refresh when the folder changes, launch and photo-switch timing
- [x] M5: MetalFX super-resolution for video (automatic upscale to display size, S to toggle, follows window resizes)
- [x] M6: MetalFX super-resolution for photos (only the visible region when zoomed in, sharpens once you stop)
- [x] M7: sort by date taken, ascending / descending, images / videos only, file name search (works with input methods), multi-select in the grid, batch Move to Trash / undo / copy / Reveal in Finder
- [x] M8: video list on the left while watching, switching between videos only, thumbnail shown while switching; full screen button, double-click for full screen, immersive full screen (auto-hiding controls, list slides out from the left edge)
- [x] M9: folder tree to the left of the grid (lazy loading, auto-expands to the current folder, watches for subfolder changes), ⌘↑ for the parent folder
- [x] Renamed to Iris (Ir), icon switched to Lithium's element-symbol style, old data migrated automatically
- [x] Settings window (⌘,): dark / light / follow-system themes, viewer background, interface font, text size
- [x] Five more themes: Paper, Mist, Graphite, Midnight, Forest
- [x] Keyboard: folder tree (Tab switches focus), ? shortcut panel, paging in the grid, ⇧ + arrow keys to pan when zoomed in
- [x] Frame interpolation (VideoToolbox): doubles the frame rate of videos up to 1080p at about 30 fps and below, C to toggle
- [x] 4K frame interpolation (VideoToolbox optical flow + MetalFX): 4K videos at 25 fps and below are doubled too
- [x] More keyboard shortcuts: number keys to jump in videos, frame stepping, ⇧← → to jump 30 s, ⌥1/2/3 filters, ⌘= / ⌘- thumbnail size, ⌘[ / ⌘] folder back / forward

## License

MIT, see [LICENSE](LICENSE).
