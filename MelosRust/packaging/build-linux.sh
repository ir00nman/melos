#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_DIR="$(cd "$RUST_DIR/.." && pwd)"

VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$RUST_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-1.0.14}"

UNAME_ARCH="$(uname -m)"
case "${TARGET_ARCH:-$UNAME_ARCH}" in
  x86_64|amd64)
    ARCH_LABEL="x86_64"
    DEB_ARCH="amd64"
    DEFAULT_TARGET="x86_64-unknown-linux-gnu"
    ;;
  aarch64|arm64)
    ARCH_LABEL="aarch64"
    DEB_ARCH="arm64"
    DEFAULT_TARGET="aarch64-unknown-linux-gnu"
    ;;
  *)
    echo "ERROR: Unsupported Linux architecture: ${TARGET_ARCH:-$UNAME_ARCH}" >&2
    exit 1
    ;;
esac

TARGET="${TARGET:-$DEFAULT_TARGET}"
DIST_DIR="$REPO_DIR/dist"
WORK_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/melos-build/linux-rust"
OUT_TAR="$DIST_DIR/Melos-linux-${ARCH_LABEL}.tar.gz"
OUT_DEB="$DIST_DIR/melos_${DEB_ARCH}.deb"
OUT_APPIMAGE="$DIST_DIR/Melos-linux-${ARCH_LABEL}.AppImage"
ICON_SRC="$RUST_DIR/assets/icon.png"
DESKTOP_SRC="$SCRIPT_DIR/linux/melos.desktop"
METAINFO_SRC="$SCRIPT_DIR/linux/app.melos.metainfo.xml"

export PATH="$HOME/.cargo/bin:$PATH"

if [[ "${SKIP_CARGO_BUILD:-0}" != "1" ]]; then
  if command -v pkg-config >/dev/null 2>&1; then
    if ! pkg-config --exists alsa; then
      echo "ERROR: ALSA development headers (alsa.pc) not found." >&2
      echo "  Ubuntu/Debian: sudo apt install pkg-config libasound2-dev" >&2
      echo "  Fedora:        sudo dnf install pkgconf-pkg-config alsa-lib-devel" >&2
      echo "  Arch:          sudo pacman -S pkgconf alsa-lib" >&2
      exit 1
    fi
  fi
  echo "==> Building Melos ${VERSION} for Linux (${TARGET})..."
  CARGO_EXTRA=()
  if [[ "${MELOS_GITHUB_RELEASE:-0}" == "1" ]]; then
    CARGO_EXTRA+=(--features github-release)
  fi
  (cd "$RUST_DIR" && cargo build --release --target "$TARGET" ${CARGO_EXTRA[@]+"${CARGO_EXTRA[@]}"})
fi

RAW_BIN="$RUST_DIR/target/${TARGET}/release/melos"
if [[ ! -f "$RAW_BIN" ]]; then
  RAW_BIN="$RUST_DIR/target/release/melos"
fi
if [[ ! -x "$RAW_BIN" ]]; then
  echo "ERROR: Linux release binary not found at $RAW_BIN" >&2
  exit 1
fi

echo "==> Verifying ELF64 binary architecture and dynamic imports..."
python3 - "$RAW_BIN" "$ARCH_LABEL" <<'PY'
import struct, sys

path, expected_arch = sys.argv[1], sys.argv[2]
with open(path, "rb") as f:
    data = f.read()

assert data[:4] == b"\x7fELF", "Missing ELF magic"
ei_class, ei_data = data[4], data[5]
assert ei_class == 2, f"Expected ELF64 (2), got {ei_class}"
assert ei_data == 1, f"Expected little-endian (1), got {ei_data}"

e_type, e_machine = struct.unpack_from("<HH", data, 16)
expected_machine = 0x3E if expected_arch == "x86_64" else 0xB7
assert e_machine == expected_machine, f"Expected machine 0x{expected_machine:x}, got 0x{e_machine:x}"

e_shoff = struct.unpack_from("<Q", data, 40)[0]
e_shentsize, e_shnum = struct.unpack_from("<HH", data, 58)

sections = []
for i in range(e_shnum):
    off = e_shoff + i * e_shentsize
    sh_name, sh_type, sh_flags, sh_addr, sh_offset, sh_size, sh_link = struct.unpack_from("<IIQQQQI", data, off)
    sections.append((sh_type, sh_offset, sh_size, sh_link))

needed = []
for sh_type, sh_offset, sh_size, sh_link in sections:
    if sh_type == 6:  # SHT_DYNAMIC
        _, str_off, str_sz, _ = sections[sh_link]
        dynstr = data[str_off : str_off + str_sz]
        pos = sh_offset
        while pos + 16 <= sh_offset + sh_size:
            d_tag, d_val = struct.unpack_from("<qQ", data, pos)
            pos += 16
            if d_tag == 0:
                break
            if d_tag == 1:  # DT_NEEDED
                end = dynstr.index(b"\x00", d_val)
                needed.append(dynstr[d_val:end].decode("utf-8", errors="replace"))

forbidden = ("libdbus-1", "libgtk-3", "libssl", "libcrypto", "libvlc", "libwayland-client")
bad = [lib for lib in needed if any(f in lib.lower() for f in forbidden)]
assert not bad, f"Unexpected hard dynamic dependencies: {bad} (all: {needed})"

print(f"ELF OK: ELF64 {expected_arch}, dynamic libs ({len(needed)}): {', '.join(needed)}")
PY

rm -rf "$WORK_DIR"
mkdir -p "$WORK_DIR/stage/melos" "$DIST_DIR"

# 1) Portable tar.gz with one-command user installer
STAGE="$WORK_DIR/stage/melos"
cp "$RAW_BIN" "$STAGE/melos"
chmod 0755 "$STAGE/melos"
cp "$DESKTOP_SRC" "$STAGE/melos.desktop"
cp "$ICON_SRC" "$STAGE/melos.png"
cp "$METAINFO_SRC" "$STAGE/app.melos.metainfo.xml"

cat > "$STAGE/install.sh" <<'SH'
#!/usr/bin/env bash
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
APP_DIR="$DATA_DIR/applications"
ICON_DIR="$DATA_DIR/icons/hicolor/512x512/apps"

if [[ "${1:-}" == "--uninstall" ]]; then
  rm -f "$BIN_DIR/melos" "$APP_DIR/melos.desktop" "$ICON_DIR/melos.png"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
  echo "Melos удалён из $BIN_DIR и меню приложений."
  exit 0
fi

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR"
install -m 0755 "$DIR/melos" "$BIN_DIR/melos"
install -m 0644 "$DIR/melos.png" "$ICON_DIR/melos.png"
ESC_BIN_DIR="$(printf '%s\n' "$BIN_DIR" | sed 's/[&|\\]/\\&/g')"
sed "s|^Exec=melos|Exec=${ESC_BIN_DIR}/melos|" "$DIR/melos.desktop" > "$APP_DIR/melos.desktop"
chmod 0644 "$APP_DIR/melos.desktop"

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APP_DIR" >/dev/null 2>&1 || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -f -t "$DATA_DIR/icons/hicolor" >/dev/null 2>&1 || true

echo "Установлено:"
echo "  Бинарник: $BIN_DIR/melos"
echo "  Ярлык:    $APP_DIR/melos.desktop"
echo "  Иконка:   $ICON_DIR/melos.png"
if [[ ":$PATH:" != *":$BIN_DIR:"* ]]; then
  echo "Подсказка: добавьте $BIN_DIR в PATH или запускайте Melos из меню приложений."
fi
SH
chmod 0755 "$STAGE/install.sh"

cat > "$STAGE/ПРОЧТИ.txt" <<'TXT'
Melos для Linux — нативный музыкальный плеер (Wayland + X11, PipeWire / PulseAudio / ALSA).

Быстрая установка в меню приложений:
  ./install.sh
Удаление:
  ./install.sh --uninstall

Портативный запуск без установки:
  ./melos

Рекомендуемые системные пакеты:
  Для вывода через libVLC 3 (Opus/WebM, плавный эквалайзер, стабильный стриминг):
    Ubuntu / Debian:  sudo apt install vlc libvlc5
    Fedora:           sudo dnf install vlc vlc-libs
    Arch / Manjaro:   sudo pacman -S vlc

  Для нативного выбора папки сохранения (если не стоит в DE):
    xdg-desktop-portal

  Для копирования в буфер (опционально, резервный путь):
    Wayland: wl-clipboard
    X11:     xclip или xsel

Данные и кэш (XDG Base Directory):
  Настройки: ~/.config/melos
  Кэш:       ~/.cache/melos
  Данные:    ~/.local/share/melos
  Логи:      ~/.local/state/melos/logs
  Музыка:    ~/Музыка/Melos (или ~/Music/Melos)
TXT

rm -f "$OUT_TAR"
tar -C "$WORK_DIR/stage" -czf "$OUT_TAR" melos
echo "Built tar.gz: $OUT_TAR ($(du -h "$OUT_TAR" | awk '{print $1}'))"

# 2) Debian / Ubuntu .deb package (when dpkg-deb is available)
if command -v dpkg-deb >/dev/null 2>&1; then
  DEB_ROOT="$WORK_DIR/deb"
  mkdir -p \
    "$DEB_ROOT/DEBIAN" \
    "$DEB_ROOT/usr/bin" \
    "$DEB_ROOT/usr/share/applications" \
    "$DEB_ROOT/usr/share/icons/hicolor/512x512/apps" \
    "$DEB_ROOT/usr/share/metainfo"

  install -m 0755 "$RAW_BIN" "$DEB_ROOT/usr/bin/melos"
  install -m 0644 "$DESKTOP_SRC" "$DEB_ROOT/usr/share/applications/melos.desktop"
  install -m 0644 "$ICON_SRC" "$DEB_ROOT/usr/share/icons/hicolor/512x512/apps/melos.png"
  install -m 0644 "$METAINFO_SRC" "$DEB_ROOT/usr/share/metainfo/app.melos.metainfo.xml"

  INSTALLED_KB="$(du -sk "$DEB_ROOT/usr" | awk '{print $1}')"
  cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: melos
Version: ${VERSION}
Section: sound
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: libc6, libasound2t64 | libasound2
Recommends: vlc | libvlc5, xdg-desktop-portal, libxkbcommon0
Maintainer: Melos <noreply@github.com>
Description: Native Rust music player
 Desktop music player for Yandex Music, VK Music, SoundCloud,
 YouTube Music and local audio libraries with PipeWire/PulseAudio,
 libVLC 3 and MPRIS2 integration.
EOF
  chmod 0644 "$DEB_ROOT/DEBIAN/control"

  rm -f "$OUT_DEB"
  dpkg-deb --root-owner-group --build "$DEB_ROOT" "$OUT_DEB" >/dev/null
  echo "Built deb:    $OUT_DEB ($(du -h "$OUT_DEB" | awk '{print $1}'))"
fi

# 3) AppImage (when appimagetool is available)
if command -v appimagetool >/dev/null 2>&1; then
  APPDIR="$WORK_DIR/Melos.AppDir"
  mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/512x512/apps" \
    "$APPDIR/usr/share/metainfo"

  install -m 0755 "$RAW_BIN" "$APPDIR/usr/bin/melos"
  install -m 0644 "$DESKTOP_SRC" "$APPDIR/melos.desktop"
  install -m 0644 "$DESKTOP_SRC" "$APPDIR/usr/share/applications/melos.desktop"
  install -m 0644 "$ICON_SRC" "$APPDIR/melos.png"
  install -m 0644 "$ICON_SRC" "$APPDIR/.DirIcon"
  install -m 0644 "$ICON_SRC" "$APPDIR/usr/share/icons/hicolor/512x512/apps/melos.png"
  install -m 0644 "$METAINFO_SRC" "$APPDIR/usr/share/metainfo/app.melos.metainfo.xml"

  # Не трогаем LD_LIBRARY_PATH, чтобы xdg-open и системный Chromium запускались без конфликта библиотек
  cat > "$APPDIR/AppRun" <<'RUN'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "${0}")")"
exec "$HERE/usr/bin/melos" "$@"
RUN
  chmod 0755 "$APPDIR/AppRun"

  rm -f "$OUT_APPIMAGE"
  ARCH="$ARCH_LABEL" appimagetool --no-appstream "$APPDIR" "$OUT_APPIMAGE" >/dev/null
  echo "Built AppImg: $OUT_APPIMAGE ($(du -h "$OUT_APPIMAGE" | awk '{print $1}'))"
fi
