#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_DIR="$(cd "$RUST_DIR/.." && pwd)"

VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$RUST_DIR/Cargo.toml" | head -n 1)"
VERSION="${VERSION:-1.0.12}"
TARGET="x86_64-pc-windows-msvc"
DIST_DIR="$REPO_DIR/dist"
OUT_EXE="$DIST_DIR/Melos-windows-x64.exe"
OUT_ZIP="$DIST_DIR/Melos-windows-x64.zip"
RAW_EXE="$RUST_DIR/target/${TARGET}/release/melos.exe"
WORK_DIR="${HOME}/Library/Caches/melos-build/win-rust"

export PATH="$HOME/.cargo/bin:$PATH"

if [[ "${SKIP_CARGO_BUILD:-0}" != "1" ]]; then
  echo "==> Building Melos ${VERSION} for Windows (${TARGET}) with static CRT..."
  CRT_FLAGS="-C target-feature=+crt-static"
  CARGO_EXTRA=()
  if [[ "${MELOS_GITHUB_RELEASE:-0}" == "1" ]]; then
    CARGO_EXTRA+=(--features github-release)
  fi
  if ! (cd "$RUST_DIR" && RUSTFLAGS="${RUSTFLAGS:-} ${CRT_FLAGS}" cargo xwin build --release --target "$TARGET" ${CARGO_EXTRA[@]+"${CARGO_EXTRA[@]}"}); then
    echo "WARN: static CRT build failed, retrying with dynamic CRT..." >&2
    (cd "$RUST_DIR" && cargo xwin build --release --target "$TARGET" ${CARGO_EXTRA[@]+"${CARGO_EXTRA[@]}"})
  fi
fi

if [[ ! -f "$RAW_EXE" ]]; then
  echo "ERROR: Windows binary not found at $RAW_EXE" >&2
  exit 1
fi

echo "==> Verifying PE32+ binary, GUI subsystem, resources and DLL imports..."
python3 - "$RAW_EXE" <<'PY'
import struct, sys

path = sys.argv[1]
with open(path, 'rb') as f:
    data = f.read()

assert data[:2] == b'MZ', 'Missing MZ header'
pe_off = struct.unpack_from('<I', data, 0x3C)[0]
assert data[pe_off:pe_off + 4] == b'PE\x00\x00', 'Missing PE signature'

machine, num_sections, _, _, _, opt_hdr_size, _ = struct.unpack_from('<HHIIIHH', data, pe_off + 4)
assert machine == 0x8664, f'Expected AMD64 (0x8664), got 0x{machine:04x}'

opt_off = pe_off + 24
magic = struct.unpack_from('<H', data, opt_off)[0]
assert magic == 0x020B, f'Expected PE32+ (0x020B), got 0x{magic:04x}'

subsystem = struct.unpack_from('<H', data, opt_off + 68)[0]
assert subsystem == 2, f'Expected WINDOWS_GUI subsystem (2), got {subsystem}'

num_rva = struct.unpack_from('<I', data, opt_off + 108)[0]
assert num_rva >= 3, f'Missing data directories ({num_rva})'
# Import directory (index 1), Resource directory (index 2)
imp_rva, imp_sz = struct.unpack_from('<II', data, opt_off + 112 + 1 * 8)
rsrc_rva, rsrc_sz = struct.unpack_from('<II', data, opt_off + 112 + 2 * 8)
assert rsrc_rva != 0 and rsrc_sz != 0, 'Missing .rsrc resource directory'

sec_off = opt_off + opt_hdr_size
sections = []
for i in range(num_sections):
    s = sec_off + i * 40
    vsize, vrva, rsize, roff = struct.unpack_from('<IIII', data, s + 8)
    sections.append((vrva, max(vsize, rsize), roff))

def rva_to_off(rva):
    for vrva, span, roff in sections:
        if vrva <= rva < vrva + span:
            return roff + (rva - vrva)
    raise ValueError(f'RVA 0x{rva:x} not mapped in any section')

# Parse top-level resource types in .rsrc
rsrc_base = rva_to_off(rsrc_rva)
_, _, _, _, n_named, n_id = struct.unpack_from('<IIHHHH', data, rsrc_base)
found_types = set()
entry_base = rsrc_base + 16 + n_named * 8
for i in range(n_id):
    name_id, _ = struct.unpack_from('<II', data, entry_base + i * 8)
    found_types.add(name_id)

expected_types = {3: 'RT_ICON', 14: 'RT_GROUP_ICON', 16: 'RT_VERSION', 24: 'RT_MANIFEST'}
missing = [label for tid, label in expected_types.items() if tid not in found_types]
assert not missing, f'Missing PE resources: {missing} (found: {sorted(found_types)})'

# Inspect DLL imports
imports = []
if imp_rva != 0 and imp_sz != 0:
    ioff = rva_to_off(imp_rva)
    while ioff + 20 <= len(data):
        orig_thunk, ts, fwd, name_rva, first_thunk = struct.unpack_from('<IIIII', data, ioff)
        if orig_thunk == 0 and name_rva == 0 and first_thunk == 0:
            break
        noff = rva_to_off(name_rva)
        end = data.index(b'\x00', noff)
        imports.append(data[noff:end].decode('ascii', errors='replace'))
        ioff += 20

bad_dlls = [d for d in imports if any(x in d.lower() for x in ('vcruntime', 'msvcp', 'libvlc', 'openssl', 'jvm'))]
assert not bad_dlls, f'Unexpected non-system DLL imports: {bad_dlls}'

print(f'PE OK: AMD64, GUI subsystem, resources={[expected_types[k] for k in sorted(expected_types)]}')
print(f'Imports ({len(imports)}): {", ".join(imports)}')
PY

rm -rf "$WORK_DIR"
mkdir -p "$WORK_DIR/Melos" "$DIST_DIR"
cp "$RAW_EXE" "$OUT_EXE"
cp "$RAW_EXE" "$WORK_DIR/Melos/Melos.exe"
cat > "$WORK_DIR/Melos/ПРОЧТИ.txt" <<'TXT'
Melos для Windows x64 — портативный плеер.
Для вывода через VLC установите VLC 3 x64.

Запуск: откройте Melos.exe двойным кликом.
Настройки и кэш хранятся в %APPDATA%\Melos.
Музыка по умолчанию скачивается в Музыка\Melos (тексты — в подпапку lyrics).
Если Windows SmartScreen покажет предупреждение о неподписанном приложении:
нажмите «Подробнее» -> «Выполнить в любом случае».
TXT

rm -f "$OUT_ZIP"
(cd "$WORK_DIR" && zip -9 -r -q "$OUT_ZIP" Melos)

echo "Done:"
ls -lh "$OUT_EXE" "$OUT_ZIP"
