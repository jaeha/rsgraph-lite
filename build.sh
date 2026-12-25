#!/bin/sh
# Release build of everything into dist/.
#   ./build.sh             dist/: rsGraph.app, the rsgraph and rsgraph-mcp commands, and the
#                          C library (.dylib, .a) with include/rsgraph.h
#   ./build.sh --package   the same, plus dist/rsGraph-<version>.dmg
set -eu
cd "$(dirname "$0")"

package=0
for arg in "$@"; do
    case "$arg" in
        --package) package=1 ;;
        -h|--help) sed -n '2,6s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) echo "unknown option: $arg (try --help)" >&2; exit 2 ;;
    esac
done

if [ "$(uname)" != Darwin ]; then
    echo "build.sh builds the macOS app; on other systems run: cargo build --release" >&2
    exit 1
fi

cargo build --release --workspace

dist=dist
mkdir -p "$dist/include"

# rsGraph.app
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=$dist/rsGraph.app
work=$(mktemp -d)
stage=$(mktemp -d)
trap 'rm -r "$work" "$stage"' EXIT

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/rsgraph-app "$app/Contents/MacOS/rsGraph"

# Icon: every size iconutil expects, rendered by the app itself.
mkdir "$work/rsGraph.iconset"
for size in 16 32 128 256 512; do
    target/release/rsgraph-app --write-icon "$work/rsGraph.iconset/icon_${size}x${size}.png" "$size"
    target/release/rsgraph-app --write-icon "$work/rsGraph.iconset/icon_${size}x${size}@2x.png" $((size * 2))
done
iconutil -c icns "$work/rsGraph.iconset" -o "$app/Contents/Resources/rsGraph.icns"

cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>rsGraph</string>
    <key>CFBundleDisplayName</key><string>rsGraph</string>
    <key>CFBundleIdentifier</key><string>dev.rsgraph.app</string>
    <key>CFBundleExecutable</key><string>rsGraph</string>
    <key>CFBundleIconFile</key><string>rsGraph</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>NSHumanReadableCopyright</key><string>© 2026 Jaeha Lee</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key><true/>
</dict>
</plist>
PLIST

# Command-line tools and the C library.
cp target/release/rsgraph target/release/rsgraph-mcp "$dist/"
cp target/release/librsgraph_c.dylib target/release/librsgraph_c.a "$dist/"
cp tools/rsgraph-capi/include/rsgraph.h "$dist/include/"

# Ad-hoc signatures so Gatekeeper accepts these on this Mac.
for f in "$app" "$dist/rsgraph" "$dist/rsgraph-mcp" "$dist/librsgraph_c.dylib"; do
    codesign --force --sign - "$f" >/dev/null 2>&1 || true
done

if [ "$package" = 1 ]; then
    dmg="$dist/rsGraph-$version.dmg"

    # Disk image contents: the app and a shortcut to drag it onto.
    ditto "$app" "$stage/rsGraph.app"
    ln -s /Applications "$stage/Applications"

    rm -f "$dmg"
    hdiutil create -volname "rsGraph $version" -srcfolder "$stage" \
        -fs HFS+ -format UDZO -ov "$dmg" >/dev/null
    codesign --force --sign - "$dmg" >/dev/null 2>&1 || true
fi

echo "Built $dist:"
ls -lh "$dist" | sed 1d
