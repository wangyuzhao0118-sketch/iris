#!/usr/bin/env bash
# 编译 release 版并打包成 target/Iris.app。
# Info.plist 里声明能打开图片、视频和文件夹，Finder 的「打开方式」和拖到 Dock 图标都会用到。
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release
APP="target/Iris.app"
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
# 改名前打出来的 Lumen.app：从「打开方式」里注销并删掉，免得 Finder 里出现两个
if [ -d target/Lumen.app ]; then
  "$LSREGISTER" -u target/Lumen.app >/dev/null 2>&1 || true
  rm -rf target/Lumen.app
fi
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp target/release/iris "$APP/Contents/MacOS/iris"
cp assets/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)

doc_type() { # 名称 角色 类型…
  local name="$1" role="$2"; shift 2
  echo "<dict><key>CFBundleTypeName</key><string>$name</string><key>CFBundleTypeRole</key><string>$role</string>"
  echo "<key>LSHandlerRank</key><string>Alternate</string><key>LSItemContentTypes</key><array>"
  for t in "$@"; do echo "<string>$t</string>"; done
  echo "</array></dict>"
}

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Iris</string>
  <key>CFBundleDisplayName</key><string>Iris</string>
  <key>CFBundleIdentifier</key><string>local.iris</string>
  <key>CFBundleExecutable</key><string>iris</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleDocumentTypes</key><array>
    $(doc_type "图片" Viewer public.image)
    $(doc_type "视频" Viewer public.movie)
    $(doc_type "文件夹" Viewer public.folder)
  </array>
  <key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
</dict></plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null
codesign --force --sign - "$APP" >/dev/null 2>&1 || true
# 让 Finder 马上认出新的「打开方式」
"$LSREGISTER" -f "$APP" >/dev/null 2>&1 || true
echo "已生成：$(pwd)/$APP"
