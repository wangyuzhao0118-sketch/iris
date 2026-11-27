# Iris：本地看图看片

中文 | [English](README.en.md)

一个专注于浏览本地图片和视频的 macOS 小软件。打开文件夹后先看缩略图网格，回车进入单张查看，方向键切换，Esc 返回网格。基于 Rust + GPUI，图片用系统自带的 ImageIO 解码，视频用 AVPlayer 硬件解码、Metal 直接绘制。

## 下载

到 [Releases](https://github.com/wangyuzhao0118-sketch/iris/releases) 下载最新的 `Iris-x.y.z-macos-arm64.zip`，解压后把 `Iris.app` 拖进「应用程序」。需要 Apple 芯片的 Mac、macOS 13 或更新。没有经过 Apple 公证，第一次打开时在 Finder 里右键 →「打开」，或者到「系统设置 → 隐私与安全性」里点「仍要打开」。

## 名字

名字取自 iris：既是虹膜，也是相机的光圈；缩写 Ir 是铱，这个元素本身就因彩虹女神 Iris 得名（它的盐类颜色丰富）。图标和 prj22 的 Lithium 同一套样式：黑色圆角方块，白色粗体的元素符号。原来的照片样式图标留在 `assets/icon-options/lumen-photo.svg`。

以前叫 Lumen。第一次启动 Iris 时，会把 `~/Library/Caches/Lumen` 和 `~/Library/Application Support/Lumen` 自动搬到同位置的 `Iris` 目录，播放位置、设置和缩略图缓存都还在；`./bundle.sh` 也会顺手删掉旧的 `target/Lumen.app` 并从「打开方式」里注销。

视频会记住播放位置（存在 `~/Library/Application Support/Iris/positions.txt`），下次打开从那里继续。暂不支持 mkv / webm / avi 等 macOS 自带解码器不认的格式。

## 文件夹树

网格左边是文件夹树，根是打开的那个文件夹。点名字在网格里打开，点三角（或双击）展开 / 收起；子文件夹第一次展开时才读，每次展开顺带刷新，当前文件夹里新建、删除子文件夹会自动更新。「上一级」把树的根往上挪一层，⌘↑ 直接打开上一级文件夹（超出树的范围时树的根跟着上移）。打开的文件夹会自动展开它上面的每一层并滚到它那一行。照片图库、App 这类软件包和隐藏文件夹不显示，符号链接不跟进去。按 L 收起 / 展开，会记住；窗口窄于 760 时自动收起。

## 排序、筛选和多选

网格顶栏可以按名称、拍摄时间、修改时间、大小排序，再点一次当前的方式就反过来（箭头 ↑ 表示从小到大 / 从旧到新，↓ 相反）。拍摄时间读图片的 EXIF（只读文件头，几千张也就一两秒，在后台读完再重新排）；没有 EXIF 的图片和视频用文件的创建时间和修改时间里早的那个。旁边的「全部 / 图片 / 视频」只看某一类，右边的搜索框按文件名筛选（不分大小写，空格隔开的几个词都要包含），支持中文输入法。排序方式和类型筛选会记在 `~/Library/Application Support/Iris/prefs.txt`，下次打开还是一样；搜索词换文件夹时清空。

网格里 ⌘ + 点击加选或取消，⇧ + 点击或 ⇧ + 方向键选一段，⌘A 全选，Esc 取消。选了多个之后，⌘⌫ 一起移到废纸篓（⌘Z 一起放回）、⌘R 在 Finder 里一起选中、⌘C 把文件放到剪贴板，可以直接粘贴到 Finder 或聊天窗口。

缩略图缓存在 `~/Library/Caches/Iris/thumbs`，文件改动后自动失效，总量超过 512 MB 时启动后会删掉最久没用的。

## 看视频：列表和全屏

看视频时左边是当前文件夹的视频列表（和网格的排序、筛选、搜索一致）：缩略图、文件名、时长，正在播放的高亮，点一下就换。↑ ↓、PageUp / PageDown 和控制栏的 ⏮ ⏭ 只在视频之间跳，跳过图片；Home / End 是第一个 / 最后一个视频。按 L 或点「列表」收起 / 展开（会记住），窗口窄于 760 时自动收起。切换时先放大显示新视频的缩略图，第一帧出来再换成画面，不会黑屏。

双击画面、按 F 或点控制栏的「全屏」进入全屏（单击画面还是暂停 / 播放，会等 0.25 秒确认不是双击）。全屏时没有顶栏，控制栏半透明地浮在画面下面，播放中鼠标 2 秒不动就和指针一起隐藏，一动就出来；鼠标碰到屏幕左边缘滑出视频列表，离开后收回，按 L 打开的则一直留着。Esc 退出全屏。看图时全屏同样不显示顶栏。

## 设置（⌘,）

菜单 Iris → 设置…，或按 ⌘,。单独一个小窗口，左边分类、右边选项，改了马上在主窗口生效，自动记住（和排序方式等一起存在 `~/Library/Application Support/Iris/prefs.txt`）。

- **外观**
  - 主题：深色、浅色（和 Lithium 同一套）、跟随系统（在深色和浅色之间跟着系统切换），另有纸张（泛黄米色）、雾蓝（冷色浅灰）、石墨（中性深灰，看照片颜色最不受干扰）、午夜（深藏青）、森林（墨绿）。
  - 看图背景：跟随主题 / 纯黑 / 深灰 / 中性灰。单张看图、在窗口里播放视频时画面后面的颜色；全屏播放视频总是黑色。
- **文字**
  - 界面字体：系统里所有字体，每个名字用它自己的字体显示；缺字时中文自动用系统字体补上。
  - 字号：小 / 标准 / 大 / 特大，文字和间距、侧栏行高一起缩放；下面有预览。

每页右下角有「恢复默认」。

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

## 插帧（流畅模式）

24 / 25 / 30 帧的视频在相邻两帧正中间补一帧，播出来是 48 / 50 / 60 帧，镜头平移、运动画面更顺。默认开着，按 C 或点控制栏里的「插帧」开关，设置会记住；正在插帧时按钮显示「插帧 2×」。按画面尺寸用两种做法：

| 片源 | 做法 | 插一帧（M6 Mac mini） | 能插的帧率 |
|---|---|---|---|
| 1080p 及以下 | VideoToolbox 插帧（`VTFrameRateConversion`，macOS 15.4 起） | 12～27 ms | 30 帧左右及以下 |
| 1080p 以上到 4K | VideoToolbox 光流 + MetalFX 插帧（`MTLFXFrameInterpolator`，macOS 26 起） | 22～32 ms | 25 帧及以下 |

- 4K 用 VideoToolbox 插一帧要 45 ms 以上，连 24 帧的帧间隔（41.7 ms）都赶不上，所以换成 MetalFX。MetalFX 插帧是给游戏设计的，要每个像素的运动向量和深度：运动向量用 VideoToolbox 光流在缩小一半的画面上算出来（光流本来只输出 1/8 分辨率，缩小后画质几乎不变，快将近一倍），放大后喂进去；深度给常数。
- MetalFX 的画质比 VideoToolbox 差：用一段已知答案的测试视频比，4K 下和标准答案的 PSNR 是 32.0 dB 对 37.7 dB（不插帧是 19.7 dB）。差在运动物体露出背景的边缘会有残影，因为没有真实深度，分不清谁挡住谁。所以 1080p 及以下仍用 VideoToolbox。
- 50 / 60 帧的片源本来就流畅，不插；帧率 × 播放速度超过上限（1080p 及以下 40，4K 26，比如 24 帧开 2 倍速、4K 开 1.25 倍速）也不插；超过 4K 不插。不插的时候按 C 会说明原因。
- 插帧在单独的线程上做，不卡界面。播放器提前约 0.1 秒取帧（`AVPlayerItemVideoOutput` 可以取未来时刻的帧），插好的帧按时刻排队，到点再换上；插帧时每 4 ms 查一次该换哪一帧。
- 插帧只收半精度 RGBA（`RGhA`），所以每帧先用 `VTPixelTransferSession` 从 420f 转过去，插完再转回 420f，1080p 两次各约 0.6 ms，4K 各约 1.5 ms。转换前把原帧的色彩信息（YCbCr 矩阵、原色）抄过去，SD 视频也不偏色。
- 插出来的帧和原帧一样走超分。
- 运动很快、有遮挡的地方，插出来的帧边缘偶尔会有一点变形；不喜欢「肥皂剧效果」可以关掉。

## 运行

```bash
cargo run --release -- ~/Pictures
```

也可以不带参数启动，再把文件夹拖进窗口，或按 ⌘O 选择。

## 打包成 App

```bash
./bundle.sh
```

生成 `target/Iris.app`，可以拖进「应用程序」。装好后在 Finder 里对图片、视频或文件夹点右键 →「打开方式」就能看到 Iris，也可以直接拖到 Dock 图标上打开。图标源文件是 `assets/AppIcon.svg`，改完运行 `tools/make-icon.sh assets/AppIcon.svg` 重新生成 `AppIcon.icns`。

## 快捷键

| 位置 | 按键 | 作用 |
|---|---|---|
| 网格 | 方向键 | 移动选中 |
| 网格 | ⌘ + 点击 / ⇧ + 点击 | 加选或取消 / 选一段 |
| 网格 | ⇧ + 方向键 | 扩展选择 |
| 网格 | ⌘A / Esc | 全选 / 取消选择（没有多选时清空搜索） |
| 网格 | ⌘F 或 / | 搜索文件名（回车或 ↓ 回到网格，Esc 清空） |
| 网格 | 回车 / 双击 | 打开 |
| 网格 | L | 显示 / 收起文件夹树 |
| 网格 | ⌘= / ⌘- | 缩略图放大 / 缩小（5 档，会记住） |
| 任意 | ⌘↑ | 打开上一级文件夹 |
| 任意 | ⌘[ / ⌘] | 后退 / 前进到去过的文件夹（回去时选中当时选的文件） |
| 网格 | Home / End | 第一个 / 最后一个 |
| 网格 | PageUp / PageDown | 翻一屏 |
| 网格 | ⇧Home / ⇧End / ⇧PageUp / ⇧PageDown | 选择一直扩展到开头 / 结尾 / 一屏 |
| 网格 | Tab | 键盘切到文件夹树（树收起着会先打开） |
| 文件夹树 | ↑ ↓ / PageUp PageDown / Home End | 移动光标 |
| 文件夹树 | → / ← | 展开，再按进到子文件夹 / 收起，再按回到上一级（在根上再按，树往上一层） |
| 文件夹树 | 回车 / 空格 | 打开文件夹并回到网格 / 打开文件夹，留在树里 |
| 文件夹树 | Tab / Esc | 回到网格 |
| 单张 | ← → / 空格 | 上一张 / 下一张 |
| 单张 | Esc | 回到网格 |
| 单张 | = / - | 放大 / 缩小 |
| 单张 | 0 / 1 | 适应窗口 / 实际像素 |
| 单张 | 滚轮，或 ⌘ + 触控板滚动 | 以光标为中心缩放 |
| 单张 | 拖拽、触控板滚动，或 ⇧ + 方向键 | 放大后平移 |
| 单张 | 双击 | 在适应窗口和实际像素之间切换 |
| 单张 | S | 开关 MetalFX 超分（放大超过 115% 时生效） |
| 视频 | 空格 / K / 单击画面 | 播放 / 暂停 |
| 视频 | 双击画面 / F | 全屏 |
| 视频 | L | 显示 / 收起视频列表 |
| 视频 | ← → | 快退 / 快进 5 秒 |
| 视频 | ⇧← / ⇧→ | 快退 / 快进 30 秒 |
| 视频 | , / . | 上一帧 / 下一帧（正在播放会先暂停） |
| 视频 | 1 ~ 9 / 0 | 跳到片长的 10% ~ 90% / 回到开头 |
| 视频 | ↑ ↓ / PageUp PageDown | 上一个 / 下一个视频（跳过图片） |
| 视频 | [ / ] | 减速 / 加速（0.5× ~ 3×） |
| 视频 | M | 静音 |
| 视频 | S | 开关 MetalFX 超分 |
| 视频 | C | 开关插帧（帧率翻倍，最高到 4K） |
| 视频 | Esc | 回到网格 |
| 任意 | ? | 快捷键面板（列出当前位置能用的键；菜单 显示 → 键盘快捷键） |
| 任意 | I | 显示 / 隐藏信息面板 |
| 任意 | ⌘⌫ | 移到废纸篓（网格里多选时一起） |
| 任意 | ⌘Z | 撤销移到废纸篓（放回原处） |
| 任意 | ⌘R | 在 Finder 中显示 |
| 任意 | ⌘C | 拷贝文件，可粘贴到 Finder 或聊天窗口 |
| 任意 | ⌥1 / ⌥2 / ⌥3 | 显示全部 / 只看图片 / 只看视频 |
| 任意 | ⌘1 / ⌘2 / ⌘3 / ⌘4 | 按名称 / 拍摄时间 / 修改时间 / 大小排序（再按一次反过来） |
| 任意 | ⌘O | 打开文件或文件夹 |
| 任意 | F / ⌃⌘F | 全屏 |
| 任意 | ⌘, | 设置（设置窗口里 ⌘W / Esc 关闭） |

## 调试

```bash
# 只解码、打印尺寸和耗时，不开窗口
cargo run --release -- --selftest-decode a.jpg b.heic
# 取视频缩略图并播放 3 秒，打印帧数和画面尺寸
cargo run --release -- --selftest-video a.mp4
# 超分自测：取一帧放大到 2560×1440，打印耗时，并导出原帧、线性放大、MetalFX 放大三张 PNG 到 /tmp/sr
cargo run --release -- --selftest-superres a.mp4 2560 1440 /tmp/sr
# 插帧自测：不开窗口播放 3 秒，打印插了多少帧、每帧耗时、多少帧赶在显示之前，并导出前一帧、插出来的帧、后一帧三张 PNG
cargo run --release -- --selftest-interp a.mp4 /tmp/fi
# 图片超分自测：先缩小 3 倍再放大回来，打印线性插值和 MetalFX 相对原图的 PSNR，并导出中间一块的对比图
cargo run --release -- --selftest-superres-image a.jpg 3 /tmp/isr
# 启动后每 0.8 秒执行一个动作，并在终端打印当前状态，方便截图检查
cargo run --release -- ~/Pictures --debug-actions next,enter,zoom-actual,back
# 文件夹树：tree-open:行号 打开、tree-toggle:行号 展开 / 收起，parent 上一级
cargo run --release -- ~/Pictures --debug-actions parent,tree-toggle:1,tree-open:2
# 排序、筛选、多选：search:词 设置搜索，click: / cmd-click: / shift-click: 加格子序号模拟点击
cargo run --release -- ~/Pictures --debug-actions sort-taken,reverse,show-images,search:海边,clear,click:0,shift-click:3,cmd-click:1
# 设置：settings:look / settings:text 打开到某一页，look:项=值 直接改外观（theme=dark|light|system|paper|mist|graphite|midnight|forest，stage=theme|black|dark|gray，size=s|m|l|xl，font=字体名|system）
cargo run --release -- ~/Pictures --debug-actions settings:text,look:theme=light,look:size=l,settings:close
# 键盘：tab 切到文件夹树，space-tree 在树里打开不离开，help 快捷键面板，page-up/down、extend-first/last、pan-left/right/up/down
cargo run --release -- ~/Pictures --debug-actions tab,down,next,enter,help,back,page-down
# 第二批键盘：jump-0/1/5/9 跳到开头 / 10% / 50% / 90%，step-back/forward 逐帧，seek-back-long/forward-long 跳 30 秒，
# thumb-bigger/smaller 缩略图大小，go-back/forward 文件夹后退 / 前进
cargo run --release -- a.mp4 --debug-actions wait,jump-5,step-forward,step-back,seek-forward-long
# 视频：interp 开关插帧，状态里的「插帧=」显示每秒原帧数、插出的帧数、迟到的帧数和插一帧的耗时
cargo run --release -- a.mp4 --debug-actions wait,wait,interp,wait,speed-up,speed-up
# 动画放慢 8 倍，方便看中间帧；缩略图缓存换到别的目录
IRIS_SLOW_ANIM=8 IRIS_CACHE_DIR=/tmp/iris-cache cargo run --release -- ~/Pictures
# 打印启动、扫描和每次翻图的耗时；--debug-interval 调小动作间隔，模拟按住方向键
IRIS_TIMING=1 cargo run --release -- ~/Pictures --debug-interval 60 --debug-actions enter,next,next,next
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
- [x] M8：看视频时左侧视频列表、只在视频之间切换、切换时先显示缩略图；全屏按钮、双击全屏、沉浸式全屏（控制栏自动隐藏、左边缘滑出列表）
- [x] M9：网格左侧文件夹树（懒加载、自动展开到当前文件夹、监听子文件夹变化）、⌘↑ 上一级
- [x] 改名 Iris（Ir），图标改成和 Lithium 一样的元素符号样式，旧数据自动迁移
- [x] 设置窗口（⌘,）：深色 / 浅色 / 跟随系统主题、看图背景、界面字体、字号
- [x] 主题新增纸张、雾蓝、石墨、午夜、森林五套
- [x] 键盘操作：文件夹树（Tab 切换焦点）、? 快捷键面板、网格翻页、放大后 ⇧ + 方向键平移
- [x] 视频插帧（VideoToolbox）：1080p 及以下、30 帧左右的视频补成 2 倍帧率，C 键开关
- [x] 4K 插帧（VideoToolbox 光流 + MetalFX）：25 帧及以下的 4K 视频也能补成 2 倍帧率
- [x] 第二批键盘操作：视频数字键跳转、逐帧、⇧← → 跳 30 秒，⌥1/2/3 筛选，⌘= / ⌘- 缩略图大小，⌘[ / ⌘] 文件夹后退前进

## 许可

MIT，见 [LICENSE](LICENSE)。
