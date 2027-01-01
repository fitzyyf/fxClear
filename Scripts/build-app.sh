#!/usr/bin/env bash
# 构建 fxClear 的 Rust 核心、CLI 与 CPUI 桌面端，打包为原生 macOS .app 并进行本地 ad-hoc 签名。
# 用法：
#   ./Scripts/build-app.sh             # 构建并打包到 dist/fxClear.app（以及独立 CLI: dist/fxclear）
#   ./Scripts/build-app.sh --install   # 额外安装到 /Applications/fxClear.app（若可写）与 CLI 到 PATH
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

echo "==> 1/5 生成应用图标 (AppIcon.icns)"
python3 Scripts/make_icon.py build/icon/icon_1024x1024.png
ICONSET="build/icon/AppIcon.iconset"
rm -rf "$ICONSET"
mkdir -p "$ICONSET"
for spec in "16:icon_16x16.png" "32:icon_16x16@2x.png" "32:icon_32x32.png" "64:icon_32x32@2x.png" \
            "128:icon_128x128.png" "256:icon_128x128@2x.png" "256:icon_256x256.png" "512:icon_256x256@2x.png" \
            "512:icon_512x512.png" "1024:icon_512x512@2x.png"; do
  sz="${spec%%:*}"
  name="${spec#*:}"
  sips -z "$sz" "$sz" build/icon/icon_1024x1024.png --out "$ICONSET/$name" >/dev/null
done
iconutil -c icns "$ICONSET" -o build/icon/AppIcon.icns

if [[ ! -f crates/fxapp/assets/fonts/SourceHanSansSC-Regular.ttf ]]; then
  echo "字体文件缺失，请先用 fonttools 运行 Scripts/subset_font.py 生成" >&2
  exit 1
fi

echo "==> 2/5 编译 release 二进制（CPUI GUI: fxapp, CLI: fxclear）"
cargo build --release -p fxapp -p fxcli

echo "==> 3/5 组装 dist/澄净.app"
APP_DIR="dist/澄净.app"
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp target/release/fxapp "$APP_DIR/Contents/MacOS/fxClear"
cp target/release/fxclear "$APP_DIR/Contents/Resources/fxclear"
cp build/icon/AppIcon.icns "$APP_DIR/Contents/Resources/AppIcon.icns"
chmod +x "$APP_DIR/Contents/MacOS/fxClear" "$APP_DIR/Contents/Resources/fxclear"

cat > "$APP_DIR/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>zh_CN</string>
    <key>CFBundleDisplayName</key>
    <string>澄净</string>
    <key>CFBundleExecutable</key>
    <string>fxClear</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIconName</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>com.fxclear.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>澄净</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>__APP_VERSION__</string>
    <key>CFBundleVersion</key>
    <string>__APP_VERSION__</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
PLIST
APP_VER=$(grep -m1 '^version =' Cargo.toml | sed 's/.*= *"\([^"]*\)".*/\1/')
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $APP_VER" "$APP_DIR/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $APP_VER" "$APP_DIR/Contents/Info.plist"
printf 'APPL????' > "$APP_DIR/Contents/PkgInfo"
cp target/release/fxclear dist/fxclear
chmod +x dist/fxclear

echo "==> 4/5 本地 ad-hoc 签名与校验"
xattr -dr com.apple.quarantine "$APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - --requirements '=designated => identifier "com.fxclear.app"' "$APP_DIR"
codesign --verify --deep --strict "$APP_DIR"

if [[ "${1:-}" == "--install" ]]; then
  echo "==> 5/5 安装到系统位置"
  # 清理本工具早期英文名的安装目录，避免重复图标（仅清理 com.fxclear.app 自己）
  if [[ -d "/Applications/fxClear.app" ]]; then
    OLD_ID=$(/usr/libexec/PlistBuddy -c "Print CFBundleIdentifier" "/Applications/fxClear.app/Contents/Info.plist" 2>/dev/null || true)
    if [[ "$OLD_ID" == "com.fxclear.app" ]]; then
      rm -rf "/Applications/fxClear.app"
    fi
  fi
  if [[ -w "/Applications" ]]; then
    rm -rf "/Applications/澄净.app"
    cp -R "$APP_DIR" "/Applications/澄净.app"
    codesign --verify --deep --strict "/Applications/澄净.app"
    echo "已安装 App: /Applications/澄净.app"
  else
    mkdir -p "$HOME/Applications"
    rm -rf "$HOME/Applications/澄净.app"
    cp -R "$APP_DIR" "$HOME/Applications/澄净.app"
    echo "已安装 App: $HOME/Applications/澄净.app"
  fi

  if [[ -w "/usr/local/bin" ]]; then
    cp target/release/fxclear /usr/local/bin/fxclear
    echo "已安装 CLI: /usr/local/bin/fxclear"
  else
    mkdir -p "$HOME/.local/bin"
    cp target/release/fxclear "$HOME/.local/bin/fxclear"
    echo "已安装 CLI: $HOME/.local/bin/fxclear（请确认 ~/.local/bin 在 PATH 中）"
  fi
else
  echo "==> 5/5 跳过 --install（可加 --install 安装到 /Applications）"
fi

echo "完成：$ROOT/$APP_DIR"
