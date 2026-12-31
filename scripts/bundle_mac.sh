#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP_DIR="$ROOT/Cuerdas.app"
BIN="${CUERDAS_BIN:-$ROOT/target/release/cuerdas}"
OUT_DIR="$ROOT/dist"

DO_BUILD=1
DO_BUNDLE=1
MAKE_ZIP=0
MAKE_DMG=0

usage() {
  cat <<'EOF'
Uso: ./scripts/bundle_mac.sh [opciones]

Opciones:
  --no-build       Usa el binario release existente sin ejecutar cargo build
  --package-only   Empaqueta el Cuerdas.app existente (.zip + .dmg + SHA256SUMS.txt) sin reconstruir el bundle
  --zip            Empaqueta Cuerdas.app en un archivo .zip listo para distribución
  --dmg            Empaqueta Cuerdas.app en una imagen de disco .dmg con enlace a /Applications
  --package        Genera tanto .zip como .dmg junto con SHA256SUMS.txt
  --out-dir DIR    Directorio de salida para .zip/.dmg/SHA256SUMS.txt (por defecto: ./dist)
  -h, --help       Muestra esta ayuda

Variables de entorno opcionales:
  CUERDAS_BIN        Ruta personalizada al binario compilado
  BUILD_NUMBER       Número de compilación para CFBundleVersion
  CODESIGN_IDENTITY  Identidad de firma (por defecto: "-" ad-hoc; usa "Developer ID Application: ..." para Hardened Runtime)
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --no-build)
      DO_BUILD=0
      shift
      ;;
    --package-only)
      DO_BUILD=0
      DO_BUNDLE=0
      MAKE_ZIP=1
      MAKE_DMG=1
      shift
      ;;
    --zip)
      MAKE_ZIP=1
      shift
      ;;
    --dmg)
      MAKE_DMG=1
      shift
      ;;
    --package)
      MAKE_ZIP=1
      MAKE_DMG=1
      shift
      ;;
    --out-dir)
      if [[ $# -lt 2 ]]; then
        echo "ERROR: --out-dir requiere una ruta." >&2
        exit 2
      fi
      OUT_DIR="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "ERROR: opción desconocida '$1'. Consulta --help." >&2
      exit 2
      ;;
  esac
done

if [[ "$DO_BUILD" -eq 1 ]]; then
  echo "Compilando binario release..."
  cargo build --locked --release --manifest-path "$ROOT/Cargo.toml"
elif [[ "$DO_BUNDLE" -eq 1 && ! -x "$BIN" ]]; then
  echo "ERROR: $BIN no existe; ejecuta sin --no-build." >&2
  exit 1
elif [[ "$DO_BUNDLE" -eq 0 && ! -d "$APP_DIR" ]]; then
  echo "ERROR: $APP_DIR no existe; construye el bundle primero." >&2
  exit 1
fi

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-0.1.0}"
BUILD_VERSION="${BUILD_NUMBER:-${GITHUB_RUN_NUMBER:-${VERSION}}}"
LICENSE_FILES=(LICENSE THIRD_PARTY_NOTICES.md licenses/THIRD-PARTY-LICENSES.txt)
LICENSE_DIR="$APP_DIR/Contents/Resources/Licenses"

RAW_ARCH="$(uname -m)"
case "$RAW_ARCH" in
  arm64|aarch64) ARCH="arm64" ;;
  x86_64) ARCH="x86_64" ;;
  *) ARCH="$RAW_ARCH" ;;
esac
CHECK_BIN="$BIN"
if [[ "$DO_BUNDLE" -eq 0 ]]; then
  CHECK_BIN="$APP_DIR/Contents/MacOS/cuerdas"
fi
if command -v lipo >/dev/null 2>&1 && [[ -f "$CHECK_BIN" ]]; then
  BIN_ARCHS="$(lipo -archs "$CHECK_BIN" 2>/dev/null || echo "$ARCH")"
  if [[ "$BIN_ARCHS" == *"arm64"* && "$BIN_ARCHS" == *"x86_64"* ]]; then
    ARCH="universal"
  fi
fi

if [[ "$DO_BUNDLE" -eq 1 ]]; then
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$ROOT/shots"
cp "$BIN" "$APP_DIR/Contents/MacOS/cuerdas"
chmod 755 "$APP_DIR/Contents/MacOS/cuerdas"

mkdir -p "$LICENSE_DIR"
for license_file in "${LICENSE_FILES[@]}"; do
  cp "$ROOT/$license_file" "$LICENSE_DIR/"
done

for helper in transcribe_audio.py setup_transcriber.sh mcp_http_bridge.py; do
  if [[ -f "$ROOT/scripts/$helper" ]]; then
    cp "$ROOT/scripts/$helper" "$APP_DIR/Contents/Resources/$helper"
    chmod 755 "$APP_DIR/Contents/Resources/$helper"
  fi
done
for lockfile in requirements-demucs.lock requirements-basic-pitch.lock; do
  if [[ -f "$ROOT/scripts/$lockfile" ]]; then
    cp "$ROOT/scripts/$lockfile" "$APP_DIR/Contents/Resources/$lockfile"
  fi
done

# Generate 1024x1024 obsidian & crimson metal guitar pick icon and pack valid macOS .icns
python3 - "$APP_DIR/Contents/Resources/Cuerdas.icns" "$ROOT/shots/icon.png" <<'PY'
import math, struct, sys, zlib

icns_path, preview_path = sys.argv[1], sys.argv[2]

def clamp(v, lo=0.0, hi=255.0):
    return int(max(lo, min(hi, v)))

def point_in_poly(x, y, poly):
    inside = False
    n = len(poly)
    for i in range(n):
        x1, y1 = poly[i]
        x2, y2 = poly[(i + 1) % n]
        if ((y1 > y) != (y2 > y)) and (x < (x2 - x1) * (y - y1) / (y2 - y1 + 1e-12) + x1):
            inside = not inside
    return inside

def dist_seg(px, py, ax, ay, bx, by):
    dx, dy = bx - ax, by - ay
    t = max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / (dx * dx + dy * dy + 1e-12)))
    cx, cy = ax + t * dx, ay + t * dy
    return math.hypot(px - cx, py - cy)

pick = [
    (-0.56, -0.44),
    (0.0, -0.66),
    (0.56, -0.44),
    (0.42, 0.14),
    (0.0, 0.68),
    (-0.42, 0.14),
]

bolt_segs = [
    (0.10, -0.36, -0.20, 0.04),
    (-0.20, 0.04, 0.06, 0.04),
    (0.06, 0.04, -0.10, 0.42),
]

def render_png(size):
    W = H = size
    rows = []
    for py in range(H):
        y = (py + 0.5) / H * 2.0 - 1.0
        row = bytearray([0])
        for px in range(W):
            x = (px + 0.5) / W * 2.0 - 1.0
            d_sq = (abs(x) ** 4.4 + abs(y) ** 4.4) ** (1.0 / 4.4)
            if d_sq > 0.94:
                row.extend((0, 0, 0, 0))
                continue

            rad = math.hypot(x, y)
            sheen = 10.0 * math.sin((x + y) * 6.0)
            r = 16.0 + 18.0 * (1.0 - min(1.0, rad)) + sheen * 0.4
            g = 18.0 + 18.0 * (1.0 - min(1.0, rad)) + sheen * 0.4
            b = 24.0 + 26.0 * (1.0 - min(1.0, rad)) + sheen * 0.6

            if d_sq > 0.87:
                edge = (d_sq - 0.87) / 0.07
                r = r * (1 - edge) + 232 * edge
                g = g * (1 - edge) + 28 * edge
                b = b * (1 - edge) + 60 * edge

            for sy in (-0.52, -0.32, -0.12, 0.08, 0.28, 0.48):
                ds = abs(y - sy)
                if ds < 0.014:
                    k = (1.0 - ds / 0.014) * 0.45
                    r = r * (1 - k) + 170 * k
                    g = g * (1 - k) + 180 * k
                    b = b * (1 - k) + 200 * k

            glow = math.exp(-((x * 1.4) ** 2 + (y * 1.3) ** 2) * 2.4)
            r += glow * 95.0
            g += glow * 8.0
            b += glow * 22.0

            if point_in_poly(x, y, pick):
                grad = 0.65 + 0.35 * (1.0 - (y + 0.66) / 1.34)
                r = 220.0 * grad + 25.0 * (1.0 - abs(x))
                g = 22.0 * grad
                b = 52.0 * grad + 10.0
                min_ed = min(dist_seg(x, y, pick[i][0], pick[i][1], pick[(i+1)%len(pick)][0], pick[(i+1)%len(pick)][1]) for i in range(len(pick)))
                if min_ed < 0.032:
                    k = (1.0 - min_ed / 0.032) * 0.85
                    r = r * (1 - k) + 255 * k
                    g = g * (1 - k) + 110 * k
                    b = b * (1 - k) + 135 * k

            bd = min(dist_seg(x, y, *seg) for seg in bolt_segs)
            if bd < 0.068:
                if bd < 0.042:
                    r, g, b = 255.0, 248.0, 240.0
                else:
                    k = 1.0 - (bd - 0.042) / 0.026
                    r = r * (1 - k) + 255 * k
                    g = g * (1 - k) + 190 * k
                    b = b * (1 - k) + 90 * k

            alpha = 255 if d_sq <= 0.925 else clamp((0.94 - d_sq) / 0.015 * 255.0)
            row.extend((clamp(r), clamp(g), clamp(b), alpha))
        rows.append(bytes(row))

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff)

    raw = b"".join(rows)
    ihdr = struct.pack(">IIBBBBB", W, H, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")

chunks = []
for tag, sz in [(b"ic07", 128), (b"ic08", 256), (b"ic09", 512), (b"ic10", 1024)]:
    png_bytes = render_png(sz)
    if sz == 512:
        with open(preview_path, "wb") as pf:
            pf.write(png_bytes)
    chunks.append(tag + struct.pack(">I", len(png_bytes) + 8) + png_bytes)

body = b"".join(chunks)
with open(icns_path, "wb") as f:
    f.write(b"icns" + struct.pack(">I", len(body) + 8) + body)
PY

cat > "$APP_DIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>es</string>
  <key>CFBundleDisplayName</key>
  <string>Cuerdas</string>
  <key>CFBundleExecutable</key>
  <string>cuerdas</string>
  <key>CFBundleIconFile</key>
  <string>Cuerdas</string>
  <key>CFBundleIdentifier</key>
  <string>com.cuerdas.editor</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Cuerdas</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${BUILD_VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>12.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>CFBundleDocumentTypes</key>
  <array>
    <dict>
      <key>CFBundleTypeExtensions</key>
      <array>
        <string>gp3</string>
        <string>gp4</string>
        <string>gp5</string>
        <string>gpx</string>
        <string>gp</string>
      </array>
      <key>CFBundleTypeName</key>
      <string>Tablatura Guitar Pro</string>
      <key>CFBundleTypeRole</key>
      <string>Editor</string>
    </dict>
  </array>
</dict>
</plist>
PLIST

SIGN_ID="${CODESIGN_IDENTITY:--}"
if [[ "$SIGN_ID" == "-" ]]; then
  # Ad-hoc sign so macOS preserves stable identity & TCC folder permissions on Apple Silicon
  codesign --force --sign - "$APP_DIR"
else
  # Developer ID signing with Hardened Runtime & secure timestamp (ready for notarization)
  codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP_DIR/Contents/MacOS/cuerdas"
  codesign --force --options runtime --timestamp --sign "$SIGN_ID" "$APP_DIR"
fi
codesign --verify --strict "$APP_DIR"

touch "$APP_DIR"
echo "Bundle creado: $APP_DIR (v${VERSION}, build ${BUILD_VERSION}, arch ${ARCH})"
fi

if [[ "$MAKE_ZIP" -eq 1 || "$MAKE_DMG" -eq 1 ]]; then
  for license_file in "${LICENSE_FILES[@]}"; do
    if ! cmp -s "$ROOT/$license_file" "$LICENSE_DIR/${license_file##*/}"; then
      echo "ERROR: el bundle necesita una copia actualizada de $license_file. Reconstruye Cuerdas.app." >&2
      exit 1
    fi
  done
  mkdir -p "$OUT_DIR"
  BASE_NAME="Cuerdas-${VERSION}-macos-${ARCH}"
  ARTIFACTS=()

  if [[ "$MAKE_ZIP" -eq 1 ]]; then
    ZIP_PATH="$OUT_DIR/${BASE_NAME}.zip"
    rm -f "$ZIP_PATH"
    ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$ZIP_PATH"
    ARTIFACTS+=("${BASE_NAME}.zip")
    echo "ZIP generado: $ZIP_PATH"
  fi

  if [[ "$MAKE_DMG" -eq 1 ]]; then
    DMG_PATH="$OUT_DIR/${BASE_NAME}.dmg"
    rm -f "$DMG_PATH"
    STAGE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/cuerdas_dmg.XXXXXX")"
    trap 'rm -rf "$STAGE_DIR"' EXIT
    ditto "$APP_DIR" "$STAGE_DIR/Cuerdas.app"
    ln -s /Applications "$STAGE_DIR/Applications"

    dmg_ok=0
    for attempt in 1 2 3; do
      if hdiutil create \
        -volname "Cuerdas ${VERSION}" \
        -srcfolder "$STAGE_DIR" \
        -fs HFS+ \
        -ov \
        -format UDZO \
        "$DMG_PATH" >/dev/null; then
        dmg_ok=1
        break
      fi
      sleep 2
    done
    rm -rf "$STAGE_DIR"
    trap - EXIT

    if [[ "$dmg_ok" -ne 1 ]]; then
      echo "ERROR: falló la creación del DMG tras 3 intentos." >&2
      exit 1
    fi
    ARTIFACTS+=("${BASE_NAME}.dmg")
    echo "DMG generado: $DMG_PATH"
  fi

  if [[ "${#ARTIFACTS[@]}" -gt 0 ]]; then
    (
      cd "$OUT_DIR"
      shasum -a 256 "${ARTIFACTS[@]}" > SHA256SUMS.txt
    )
    echo "Checksums generados: $OUT_DIR/SHA256SUMS.txt"
  fi
fi
