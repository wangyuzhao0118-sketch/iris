# Lumen：本地看图看片

一个专注于浏览本地图片和视频的 macOS 小软件。打开文件夹后先看缩略图网格，回车进入单张查看，方向键切换，Esc 返回网格。基于 Rust + GPUI，图片用系统自带的 ImageIO 解码，视频用 AVPlayer 硬件解码、Metal 直接绘制。

视频会记住播放位置（存在 `~/Library/Application Support/Lumen/positions.txt`），下次打开从那里继续。暂不支持 mkv / webm / avi 等 macOS 自带解码器不认的格式。

## 排序、筛选和多选

网格顶栏可以按名称、拍摄时间、修改时间、大小排序，再点一次当前的方式就反过来（箭头 ↑ 表示从小到大 / 从旧到新，↓ 相反）。拍摄时间读图片的 EXIF（只读文件头，几千张也就一两秒，在后台读完再重新排）；没有 EXIF 的图片和视频用文件的创建时间和修改时间里早的那个。旁边的「全部 / 图片 / 视频」只看某一类，右边的搜索框按文件名筛选（不分大小写，空格隔开的几个词都要包含），支持中文输入法。排序方式和类型筛选会记在 `~/Library/Application Support/Lumen/prefs.txt`，下次打开还是一样；搜索词换文件夹时清空。

网格里 ⌘ + 点击加选或取消，⇧ + 点击或 ⇧ + 方向键选一段，⌘A 全选，Esc 取消。选了多个之后，⌘⌫ 一起移到废纸篓（⌘Z 一起放回）、⌘R 在 Finder 里一起选中、⌘C 把文件放到剪贴板，可以直接粘贴到 Finder 或聊天窗口。

缩略图缓存在 `~/Library/Caches/Lumen/thumbs`，文件改动后自动失效，总量超过 512 MB 时启动后会删掉最久没用的。

## 超分（MetalFX）

视频分辨率比屏幕上的显示区域小时（比如在 4K / 2K 屏上看 720p、1080p），自动用 MetalFX 空间放大（`MTLFXSpatialScaler`）把画面放大到实际显示的像素尺寸，最多 3 倍；视频本来就够清楚时不处理。按 S 或点控制栏里的「超分」开关，方便对比。

gpui 只能显示 420f（YUV）格式的视频帧，所以每帧先用计算着色器转成 RGB，交给 MetalFX 放大，再转回 420f。前后两次转换用的是 gpui 自己显示视频时的同一个矩阵，开关超分颜色不变。实测（M6 Mac mini）：

| 放大 | 每帧总耗时 | 其中 GPU |
|---|---|---|
| 1280×720 → 2560×1440 | 1.9 ms | 1.4 ms |
| 1280×720 → 3840×2160 | 1.7 ms | 1.3 ms |

图片也一样：单张查看时放大超过 115%，原图像素已经不够填满屏幕像素，停止缩放或平移约 150 ms 后，把当前看得见的那一块用 MetalFX 放大到屏幕像素尺寸（最多 3 倍），盖在原图上面；继续缩放、平移或切换图片时先退回普通显示，停下后再算。GIF 动图和带透明的图片不处理。S 键同样可以开关，状态栏显示「超分」表示正在生效。一块 2000×1600 左右的区域约 12～30 ms（GPU 部分约 1.4 ms，其余是上传和读回）。

用系统壁纸 DefaultAerial.jpg 测：先缩小再放大回原尺寸，和原图比 PSNR（越高越接近原图）：

| 放大 | 线性插值 | MetalFX |
|---|---|---|
| 2 倍 | 34.22 dB | 35.09 dB |
| 3 倍 | 31.09 dB | 31.53 dB |

肉眼看 MetalFX 的山脊、水面边缘明显更锐利，代价是边缘偶尔有一点点振铃。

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
| 网格 | ⌘ + 点击 / ⇧ + 点击 | 加选或取消 / 选一段 |
| 网格 | ⇧ + 方向键 | 扩展选择 |
| 网格 | ⌘A / Esc | 全选 / 取消选择（没有多选时清空搜索） |
| 网格 | ⌘F 或 / | 搜索文件名（回车或 ↓ 回到网格，Esc 清空） |
| 网格 | 回车 / 双击 | 打开 |
| 网格 | Home / End | 第一个 / 最后一个 |
| 单张 | ← → / 空格 | 上一张 / 下一张 |
| 单张 | Esc | 回到网格 |
| 单张 | = / - | 放大 / 缩小 |
| 单张 | 0 / 1 | 适应窗口 / 实际像素 |
| 单张 | 滚轮，或 ⌘ + 触控板滚动 | 以光标为中心缩放 |
| 单张 | 拖拽，或触控板滚动 | 放大后平移 |
| 单张 | 双击 | 在适应窗口和实际像素之间切换 |
| 单张 | S | 开关 MetalFX 超分（放大超过 115% 时生效） |
| 视频 | 空格 / K / 单击画面 | 播放 / 暂停 |
| 视频 | ← → | 快退 / 快进 5 秒 |
| 视频 | ↑ ↓ / PageUp PageDown | 上一个 / 下一个文件 |
| 视频 | [ / ] | 减速 / 加速（0.5× ~ 3×） |
| 视频 | M | 静音 |
| 视频 | S | 开关 MetalFX 超分 |
| 视频 | Esc | 回到网格 |
| 任意 | I | 显示 / 隐藏信息面板 |
| 任意 | ⌘⌫ | 移到废纸篓（网格里多选时一起） |
| 任意 | ⌘Z | 撤销移到废纸篓（放回原处） |
| 任意 | ⌘R | 在 Finder 中显示 |
| 任意 | ⌘C | 拷贝文件，可粘贴到 Finder 或聊天窗口 |
| 任意 | ⌘1 / ⌘2 / ⌘3 / ⌘4 | 按名称 / 拍摄时间 / 修改时间 / 大小排序（再按一次反过来） |
| 任意 | ⌘O | 打开文件或文件夹 |
| 任意 | F / ⌃⌘F | 全屏 |

## 调试

```bash
# 只解码、打印尺寸和耗时，不开窗口
cargo run --release -- --selftest-decode a.jpg b.heic
# 取视频缩略图并播放 3 秒，打印帧数和画面尺寸
cargo run --release -- --selftest-video a.mp4
# 超分自测：取一帧放大到 2560×1440，打印耗时，并导出原帧、线性放大、MetalFX 放大三张 PNG 到 /tmp/sr
cargo run --release -- --selftest-superres a.mp4 2560 1440 /tmp/sr
# 图片超分自测：先缩小 3 倍再放大回来，打印线性插值和 MetalFX 相对原图的 PSNR，并导出中间一块的对比图
cargo run --release -- --selftest-superres-image a.jpg 3 /tmp/isr
# 启动后每 0.8 秒执行一个动作，并在终端打印当前状态，方便截图检查
cargo run --release -- ~/Pictures --debug-actions next,enter,zoom-actual,back
# 排序、筛选、多选：search:词 设置搜索，click: / cmd-click: / shift-click: 加格子序号模拟点击
cargo run --release -- ~/Pictures --debug-actions sort-taken,reverse,show-images,search:海边,clear,click:0,shift-click:3,cmd-click:1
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
- [x] M5：视频 MetalFX 超分（按显示尺寸自动放大，S 键开关，改窗口大小时自动跟上）
- [x] M6：图片 MetalFX 超分（放大查看时只处理看得见的区域，停下后自动变清晰）
- [x] M7：按拍摄时间排序、升降序切换、只看图片 / 视频、文件名搜索（支持输入法）、网格多选、批量移到废纸篓 / 撤销 / 拷贝 / 在 Finder 中显示
