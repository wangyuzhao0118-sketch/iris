# Lumen：本地看图看片

一个专注于浏览本地图片和视频的 macOS 小软件。打开文件夹后先看缩略图网格，回车进入单张查看，方向键切换，Esc 返回网格。基于 Rust + GPUI，图片用系统自带的 ImageIO 解码，视频用 AVPlayer 硬件解码、Metal 直接绘制。

视频会记住播放位置（存在 `~/Library/Application Support/Lumen/positions.txt`），下次打开从那里继续。暂不支持 mkv / webm / avi 等 macOS 自带解码器不认的格式。

缩略图缓存在 `~/Library/Caches/Lumen/thumbs`，文件改动后自动失效，总量超过 512 MB 时启动后会删掉最久没用的。

打开的文件夹会被监听：在 Finder 里新增、删除、改名或覆盖文件，网格会自动刷新。按 I 打开信息面板，可以看到尺寸、颜色、相机、镜头、光圈快门 ISO、GPS 坐标；视频则显示编码、帧率、码率和音频参数。

## 运行

```bash
cargo run --release -- ~/Pictures
```

也可以不带参数启动，再把文件夹拖进窗口，或按 ⌘O 选择。

## 打包成 App

```bash
./bundle.sh
```

生成 `target/Lumen.app`，可以拖进「应用程序」。装好后在 Finder 里对图片、视频或文件夹点右键 →「打开方式」就能看到 Lumen，也可以直接拖到 Dock 图标上打开。图标源文件是 `assets/AppIcon.svg`，改完运行 `tools/make-icon.sh assets/AppIcon.svg` 重新生成 `AppIcon.icns`。

## 快捷键

| 位置 | 按键 | 作用 |
|---|---|---|
| 网格 | 方向键 | 移动选中 |
| 网格 | 回车 / 双击 | 打开 |
| 网格 | Home / End | 第一个 / 最后一个 |
| 单张 | ← → / 空格 | 上一张 / 下一张 |
| 单张 | Esc | 回到网格 |
| 单张 | = / - | 放大 / 缩小 |
| 单张 | 0 / 1 | 适应窗口 / 实际像素 |
| 单张 | 滚轮，或 ⌘ + 触控板滚动 | 以光标为中心缩放 |
| 单张 | 拖拽，或触控板滚动 | 放大后平移 |
| 单张 | 双击 | 在适应窗口和实际像素之间切换 |
| 视频 | 空格 / K / 单击画面 | 播放 / 暂停 |
| 视频 | ← → | 快退 / 快进 5 秒 |
| 视频 | ↑ ↓ / PageUp PageDown | 上一个 / 下一个文件 |
| 视频 | [ / ] | 减速 / 加速（0.5× ~ 3×） |
| 视频 | M | 静音 |
| 视频 | Esc | 回到网格 |
| 任意 | I | 显示 / 隐藏信息面板 |
| 任意 | ⌘⌫ | 移到废纸篓 |
| 任意 | ⌘Z | 撤销移到废纸篓（放回原处） |
| 任意 | ⌘R | 在 Finder 中显示 |
| 任意 | ⌘O | 打开文件或文件夹 |
| 任意 | F / ⌃⌘F | 全屏 |

## 调试

```bash
# 只解码、打印尺寸和耗时，不开窗口
cargo run --release -- --selftest-decode a.jpg b.heic
# 取视频缩略图并播放 3 秒，打印帧数和画面尺寸
cargo run --release -- --selftest-video a.mp4
# 启动后每 0.8 秒执行一个动作，并在终端打印当前状态，方便截图检查
cargo run --release -- ~/Pictures --debug-actions next,enter,zoom-actual,back
# 动画放慢 8 倍，方便看中间帧；缩略图缓存换到别的目录
LUMEN_SLOW_ANIM=8 LUMEN_CACHE_DIR=/tmp/lumen-cache cargo run --release -- ~/Pictures
# 打印启动、扫描和每次翻图的耗时；--debug-interval 调小动作间隔，模拟按住方向键
LUMEN_TIMING=1 cargo run --release -- ~/Pictures --debug-interval 60 --debug-actions enter,next,next,next
```

## 性能（M6 Mac mini，40 张 6000×4000 JPEG）

| 项目 | 结果 |
|---|---|
| 启动到第一帧 | 约 150 ms（从 `open` 命令算起 190～330 ms） |
| 扫描文件夹完成 | 约 175～230 ms |
| 翻图：处理按键 | 约 0.01 ms |
| 翻图：render | 约 0.5 ms |
| 翻图：按键到画出 | 一般约 9 ms（一帧以内），刚开始几次 12～18 ms |

## 进度

- [x] M1：打开文件夹、缩略图网格、单张看图（缩放、平移、切换、预加载、GIF 动图）
- [x] M2：视频播放（移植 prj22 的 AVPlayer + Metal 播放器）、竖拍视频转正、视频缩略图和时长、记住播放位置
- [x] M3：磁盘缩略图缓存、过渡动画（缩略图淡入、进入单张放大、切换时滑动交叉淡化）、Finder「打开方式」和拖到 Dock、图标和 bundle.sh
- [x] M4：信息面板（EXIF / 视频编码）、移到废纸篓和撤销、在 Finder 中显示、监听文件夹自动刷新、启动和翻图计时
