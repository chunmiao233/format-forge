#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
LOCK_FILE="$ROOT_DIR/ffmpeg.lock"

die() {
    printf 'build-ffmpeg: %s\n' "$*" >&2
    exit 1
}

HOST_OS="$(uname -s)"
HOST_ARCH="$(uname -m)"

detect_host_target() {
    case "$HOST_OS:$HOST_ARCH" in
        Linux:x86_64)
            printf '%s' "x86_64-unknown-linux-gnu"
            ;;
        Darwin:arm64)
            printf '%s' "aarch64-apple-darwin"
            ;;
        MINGW64_NT*:x86_64|MSYS_NT*:x86_64)
            printf '%s' "x86_64-pc-windows-msvc"
            ;;
        *)
            return 1
            ;;
    esac
}

lock_value() {
    local want_name="$1"
    local want_key="$2"
    local lock_path="$3"

    awk -v want_name="$want_name" -v want_key="$want_key" '
        function trim(v) {
            sub(/^[[:space:]]+/, "", v)
            sub(/[[:space:]]+$/, "", v)
            return v
        }
        function unquote(v) {
            v = trim(v)
            if (v ~ /^".*"$/) {
                v = substr(v, 2, length(v) - 2)
            }
            return v
        }
        function emit() {
            if (!matched && in_source && name == want_name && val != "") {
                print val
                matched = 1
            }
        }
        BEGIN {
            in_source = 0
            name = ""
            val = ""
            matched = 0
        }
        /^[[:space:]]*\[\[sources\]\][[:space:]]*(#.*)?$/ {
            emit()
            in_source = 1
            name = ""
            val = ""
            next
        }
        /^[[:space:]]*\[/ {
            emit()
            in_source = 0
            next
        }
        in_source {
            line = $0
            sub(/[[:space:]]*#.*$/, "", line)
            if (line ~ /^[[:space:]]*[A-Za-z0-9_]+[[:space:]]*=/) {
                key = line
                sub(/=.*$/, "", key)
                gsub(/[[:space:]]/, "", key)

                value = line
                sub(/^[^=]*=/, "", value)
                value = unquote(value)

                if (key == "name") {
                    name = value
                } else if (key == want_key) {
                    val = value
                }
            }
        }
        END {
            emit()
            if (!matched) {
                exit 1
            }
        }
    ' "$lock_path"
}

sha256_file() {
    local file="$1"
    local output

    if [ "$HOST_OS" = "Darwin" ]; then
        output="$(shasum -a 256 "$file")" || return 1
    else
        output="$(sha256sum "$file")" || return 1
    fi

    output="${output%% *}"
    printf '%s' "$output" | tr 'A-F' 'a-f'
}

download_verified() {
    local name="$1"
    local url="$2"
    local expected="$3"
    local archive="$4"
    local actual=""
    local tmp=""

    if [ -e "$archive" ] || [ -L "$archive" ]; then
        if [ ! -f "$archive" ]; then
            die "source cache entry for $name is not a regular file: $archive"
        fi

        if ! actual="$(sha256_file "$archive")"; then
            die "failed to compute SHA-256 for $name ($archive)"
        fi

        if [ "$actual" != "$expected" ]; then
            rm -f "$archive" || true
            die "SHA-256 mismatch for $name: expected $expected, got $actual"
        fi
        return 0
    fi

    tmp="${archive}.part.$$"
    rm -f "$tmp" || true

    if command -v curl >/dev/null 2>&1; then
        if ! curl -fL --retry 3 --retry-delay 2 --connect-timeout 30 -sS -o "$tmp" "$url"; then
            rm -f "$tmp" || true
            die "download failed for $name ($url)"
        fi
    elif command -v wget >/dev/null 2>&1; then
        if ! wget -O "$tmp" "$url"; then
            rm -f "$tmp" || true
            die "download failed for $name ($url)"
        fi
    else
        die "neither curl nor wget is available to download $name"
    fi

    if ! actual="$(sha256_file "$tmp")"; then
        rm -f "$tmp" || true
        die "failed to compute SHA-256 for $name ($tmp)"
    fi

    if [ "$actual" != "$expected" ]; then
        rm -f "$tmp" || true
        die "SHA-256 mismatch for $name: expected $expected, got $actual"
    fi

    if ! mv -f "$tmp" "$archive"; then
        rm -f "$tmp" || true
        die "failed to store verified source archive for $name: $archive"
    fi
}

extract_source() {
    local name="$1"
    local archive="$2"
    local dest="$3"

    rm -rf "$dest" || die "failed to clear source directory for $name"
    mkdir -p "$dest" || die "failed to create source directory for $name"

    tar -xf "$archive" -C "$dest" --strip-components=1 \
        || die "failed to extract source archive for $name: $archive"

    if [ -z "$(ls -A "$dest")" ]; then
        die "source archive for $name extracted to an empty directory"
    fi
}

build_libogg() {
    (
        cd "$SRC_DIR/libogg"
        sh ./configure \
            "${AUTOTOOLS_HOST_ARGS[@]}" \
            --prefix="$PREFIX" \
            --enable-static \
            --disable-shared \
            --with-pic
        make -j"$JOBS"
        make install
    ) || die "failed to build libogg"
}

build_libvorbis() {
    (
        cd "$SRC_DIR/libvorbis"
        sh ./configure \
            "${AUTOTOOLS_HOST_ARGS[@]}" \
            --prefix="$PREFIX" \
            --enable-static \
            --disable-shared \
            --with-pic \
            --disable-examples
        if [ "$TARGET_KIND" = "macos" ]; then
            # libvorbis's configure hardcodes -force_cpusubtype_ALL into
            # the darwin CFLAGS, from where it flows into every generated
            # Makefile; modern macOS linkers (Xcode 15+) reject the
            # option (breaks linking test_sharedbook). Strip it from all
            # generated build files before running make.
            grep -rl 'force_cpusubtype_ALL' . | while IFS= read -r f; do
                sed -i '' 's/-force_cpusubtype_ALL//g' "$f"
            done || true
        fi
        make -j"$JOBS"
        make install
    ) || die "failed to build libvorbis"
}

build_lame() {
    (
        cd "$SRC_DIR/lame"
        sh ./configure \
            "${AUTOTOOLS_HOST_ARGS[@]}" \
            --prefix="$PREFIX" \
            --enable-static \
            --disable-shared \
            --disable-frontend \
            --with-pic
        make -j"$JOBS"
        make install
    ) || die "failed to build LAME"
}

build_opus() {
    (
        cd "$SRC_DIR/opus"
        sh ./configure \
            "${AUTOTOOLS_HOST_ARGS[@]}" \
            --prefix="$PREFIX" \
            --enable-static \
            --disable-shared \
            --with-pic \
            --disable-doc \
            --disable-extra-programs
        make -j"$JOBS"
        make install
    ) || die "failed to build Opus"
}

build_x264() {
    local opts
    opts=(
        --prefix="$PREFIX"
        --enable-static
        --disable-shared
        --disable-cli
        --disable-opencl
        --disable-git-version
    )

    if [ "$TARGET" = "x86_64-unknown-linux-gnu" ]; then
        opts+=(--enable-pic)
    fi

    (
        cd "$SRC_DIR/x264"
        sh ./configure "${opts[@]}"
        make -j"$JOBS"
        make install
    ) || die "failed to build x264"
}

build_libvpx() {
    local opts
    opts=(
        --prefix="$PREFIX"
        --target="$VPX_TARGET"
        --enable-static
        --disable-shared
        --enable-vp8
        --enable-vp9
        --disable-examples
        --disable-tools
        --disable-docs
        --disable-unit-tests
    )

    if [ "$NEED_NASM" -eq 1 ]; then
        opts+=(--as=nasm)
    fi

    if [ "$TARGET" = "x86_64-unknown-linux-gnu" ]; then
        opts+=(--enable-pic)
    fi

    (
        cd "$SRC_DIR/libvpx"
        sh ./configure "${opts[@]}"
        make -j"$JOBS"
        make install
    ) || die "failed to build libvpx"
}

build_ffmpeg() {
    local cflags="-I$PREFIX/include"
    local ldflags="-L$PREFIX/lib"
    local ffmpeg_args

    if [ "$TARGET_KIND" = "windows" ]; then
        ldflags="$ldflags -static"
    fi

    ffmpeg_args=(
        --prefix="$PREFIX"
        --cc="$CC"
        --enable-static
        --disable-shared
        --pkg-config-flags=--static
        --disable-autodetect
        --disable-network
        --disable-doc
        --disable-ffplay
        --disable-ffprobe
        --enable-gpl
        --enable-libmp3lame
        --enable-libvorbis
        --enable-libopus
        --enable-libx264
        --enable-libvpx
        "--extra-cflags=$cflags"
        "--extra-ldflags=$ldflags"
    )

    if [ "$TARGET_KIND" = "windows" ]; then
        ffmpeg_args+=(--target-os=mingw32 --arch=x86_64)
    fi

    (
        cd "$SRC_DIR/ffmpeg"
        if ! sh ./configure "${ffmpeg_args[@]}"; then
            # Surface the probe details: configure's own summary only
            # says which check failed, not why; config.log has the
            # actual compiler/linker errors.
            if [ -f ffbuild/config.log ]; then
                echo "----- ffbuild/config.log (last 120 lines) -----" >&2
                tail -n 120 ffbuild/config.log >&2
                echo "----- end ffbuild/config.log -----" >&2
            fi
            exit 1
        fi
        make -j"$JOBS"
        make install
    ) || die "failed to build FFmpeg"
}

if [ "$#" -gt 1 ]; then
    die "usage: scripts/build-ffmpeg.sh [TARGET]"
fi

if [ "$#" -eq 1 ]; then
    TARGET="$1"
else
    TARGET="$(detect_host_target)" \
        || die "unsupported native host: $HOST_OS/$HOST_ARCH"
fi

case "$TARGET" in
    x86_64-pc-windows-msvc)
        case "$HOST_OS" in
            MINGW64_NT*|MSYS_NT*) ;;
            *) die "target $TARGET must be built on a Windows x64 MSYS2 runner" ;;
        esac
        [ "$HOST_ARCH" = "x86_64" ] \
            || die "target $TARGET requires an x86_64 host"
        [ "${MSYSTEM:-}" = "UCRT64" ] \
            || die "Windows build requires the MSYS2 UCRT64 environment (MSYSTEM=UCRT64)"
        TARGET_KIND="windows"
        HOST_CONFIG_TRIPLET="x86_64-w64-mingw32"
        VPX_TARGET="x86_64-win64-gcc"
        NEED_NASM=1
        EXE_SUFFIX=".exe"
        ;;
    aarch64-apple-darwin)
        [ "$HOST_OS" = "Darwin" ] && [ "$HOST_ARCH" = "arm64" ] \
            || die "target $TARGET must be built on an Apple Silicon macOS runner"
        TARGET_KIND="macos"
        HOST_CONFIG_TRIPLET="aarch64-apple-darwin"
        # Not arm64-darwin-gcc: libvpx's configure maps the
        # unversioned arm*-darwin-* toolchain to iOS
        # (-miphoneos-version-min, iphoneos SDK), and the resulting
        # objects are rejected when linked into a macOS binary.
        # The versioned darwin20 target (macOS 11, the first release
        # with Apple Silicon support) takes the macOS path instead.
        VPX_TARGET="arm64-darwin20-gcc"
        NEED_NASM=0
        EXE_SUFFIX=""
        ;;
    x86_64-unknown-linux-gnu)
        [ "$HOST_OS" = "Linux" ] && [ "$HOST_ARCH" = "x86_64" ] \
            || die "target $TARGET must be built on a Linux x64 runner"
        TARGET_KIND="linux"
        HOST_CONFIG_TRIPLET="x86_64-unknown-linux-gnu"
        VPX_TARGET="x86_64-linux-gcc"
        NEED_NASM=1
        EXE_SUFFIX=""
        ;;
    *)
        die "unsupported target: $TARGET"
        ;;
esac

ENGINE_DIR="$ROOT_DIR/engine/$TARGET"
ENGINE_PATH="$ENGINE_DIR/ffmpeg$EXE_SUFFIX"

OUTPUT_TMP=""
cleanup() {
    if [ -n "${OUTPUT_TMP:-}" ]; then
        rm -f "$OUTPUT_TMP" || true
    fi
}
trap cleanup EXIT

rm -f "$ENGINE_PATH" || die "cannot remove stale engine: $ENGINE_PATH"

case "$TARGET" in
    aarch64-apple-darwin)
        if [ -x /usr/bin/clang ]; then
            CC="/usr/bin/clang"
        else
            CC="clang"
        fi
        ;;
    *)
        CC="gcc"
        ;;
esac

AR="ar"
RANLIB="ranlib"
export CC AR RANLIB
unset CFLAGS CPPFLAGS CXX CXXFLAGS LDFLAGS LIBS
unset CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH LIBRARY_PATH

command -v "$CC" >/dev/null 2>&1 || die "required compiler not found: $CC"
command -v "$AR" >/dev/null 2>&1 || die "required tool not found: ar"
command -v "$RANLIB" >/dev/null 2>&1 || die "required tool not found: ranlib"

for tool in awk tar make pkg-config tr; do
    command -v "$tool" >/dev/null 2>&1 \
        || die "required tool not found: $tool"
done

if [ "$HOST_OS" = "Darwin" ]; then
    command -v shasum >/dev/null 2>&1 \
        || die "required SHA-256 tool not found: shasum"
else
    command -v sha256sum >/dev/null 2>&1 \
        || die "required SHA-256 tool not found: sha256sum"
fi

if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
    die "curl or wget is required to download source archives"
fi

if [ "$NEED_NASM" -eq 1 ]; then
    command -v nasm >/dev/null 2>&1 \
        || die "NASM is required for x86_64 assembly builds"
fi

CC_MACHINE="$("$CC" -dumpmachine 2>/dev/null)" \
    || die "failed to query compiler target: $CC"
case "$TARGET" in
    x86_64-pc-windows-msvc)
        case "$CC_MACHINE" in
            x86_64*-mingw*) ;;
            *) die "compiler $CC targets '$CC_MACHINE', expected x86_64 MinGW" ;;
        esac
        ;;
    aarch64-apple-darwin)
        case "$CC_MACHINE" in
            arm64*|aarch64*) ;;
            *) die "compiler $CC targets '$CC_MACHINE', expected arm64" ;;
        esac
        ;;
    x86_64-unknown-linux-gnu)
        case "$CC_MACHINE" in
            x86_64*) ;;
            *) die "compiler $CC targets '$CC_MACHINE', expected x86_64" ;;
        esac
        ;;
esac

if [ -n "${BUILD_JOBS:-}" ]; then
    JOBS="$BUILD_JOBS"
else
    JOBS=""
    if command -v getconf >/dev/null 2>&1; then
        JOBS="$(getconf _NPROCESSORS_ONLN 2>/dev/null || true)"
    fi
    if [ -z "$JOBS" ] && command -v nproc >/dev/null 2>&1; then
        JOBS="$(nproc 2>/dev/null || true)"
    fi
    if [ -z "$JOBS" ]; then
        JOBS=2
    fi
fi

case "$JOBS" in
    ''|*[!0-9]*) die "invalid BUILD_JOBS value: $JOBS" ;;
esac
[ "$JOBS" -ge 1 ] || die "BUILD_JOBS must be at least 1"

[ -f "$LOCK_FILE" ] || die "missing lock file: $LOCK_FILE"
[ -r "$LOCK_FILE" ] || die "lock file is not readable: $LOCK_FILE"

AUTOTOOLS_HOST_ARGS=(
    "--build=$HOST_CONFIG_TRIPLET"
    "--host=$HOST_CONFIG_TRIPLET"
)

CACHE_DIR="$ROOT_DIR/.cache/ffmpeg-sources"
WORK_DIR="$ROOT_DIR/.build/ffmpeg/$TARGET"
PREFIX="$WORK_DIR/prefix"
SRC_DIR="$WORK_DIR/src"

mkdir -p "$CACHE_DIR" || die "failed to create source cache: $CACHE_DIR"

SOURCE_NAMES=(ffmpeg lame libogg libvorbis opus x264 libvpx)
ARCHIVE_PATHS=()
idx=0

for name in "${SOURCE_NAMES[@]}"; do
    if ! version="$(lock_value "$name" version "$LOCK_FILE")"; then
        die "ffmpeg.lock is missing version for source '$name'"
    fi
    case "$version" in
        ''|*[!0-9A-Za-z._-]*)
            die "ffmpeg.lock has invalid version for source '$name': $version"
            ;;
    esac

    if ! url="$(lock_value "$name" url "$LOCK_FILE")"; then
        die "ffmpeg.lock is missing URL for source '$name'"
    fi
    case "$url" in
        ''|*[[:space:]]*)
            die "ffmpeg.lock has invalid URL for source '$name': $url"
            ;;
    esac

    if ! sha_value="$(lock_value "$name" sha256 "$LOCK_FILE")"; then
        die "ffmpeg.lock is missing SHA-256 for source '$name'"
    fi
    sha_value="$(printf '%s' "$sha_value" | tr 'A-F' 'a-f')"
    case "$sha_value" in
        ''|*[!0-9a-f]*)
            die "ffmpeg.lock has invalid SHA-256 for source '$name': $sha_value"
            ;;
    esac
    [ "${#sha_value}" -eq 64 ] \
        || die "ffmpeg.lock SHA-256 for source '$name' must be 64 hex digits"

    archive_key="$version"
    if [ "$name" = "x264" ]; then
        if ! commit="$(lock_value "$name" commit "$LOCK_FILE")"; then
            die "ffmpeg.lock is missing commit for source 'x264'"
        fi
        commit="$(printf '%s' "$commit" | tr 'A-F' 'a-f')"
        case "$commit" in
            ''|*[!0-9a-f]*)
                die "ffmpeg.lock has invalid x264 commit: $commit"
                ;;
        esac
        [ "${#commit}" -eq 40 ] \
            || die "ffmpeg.lock x264 commit must be 40 hex digits"
        archive_key="$commit"
    fi

    case "$name" in
        ffmpeg)    archive_file="ffmpeg-${version}.tar.xz" ;;
        lame)      archive_file="lame-${version}.tar.gz" ;;
        libogg)    archive_file="libogg-${version}.tar.xz" ;;
        libvorbis) archive_file="libvorbis-${version}.tar.xz" ;;
        opus)      archive_file="opus-${version}.tar.gz" ;;
        x264)      archive_file="x264-${archive_key}.tar.gz" ;;
        libvpx)    archive_file="libvpx-${version}.tar.gz" ;;
        *)         die "internal error: unknown source name '$name'" ;;
    esac

    archive_path="$CACHE_DIR/$archive_file"
    download_verified "$name" "$url" "$sha_value" "$archive_path"
    ARCHIVE_PATHS[$idx]="$archive_path"
    idx=$((idx + 1))
done

rm -rf "$WORK_DIR" || die "failed to remove work directory: $WORK_DIR"
mkdir -p "$SRC_DIR" "$PREFIX" \
    || die "failed to create clean build prefix: $PREFIX"

for index in "${!SOURCE_NAMES[@]}"; do
    name="${SOURCE_NAMES[$index]}"
    extract_source "$name" "${ARCHIVE_PATHS[$index]}" "$SRC_DIR/$name"
done

export PKG_CONFIG="pkg-config"
export PKG_CONFIG_PATH=""
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig:$PREFIX/lib64/pkgconfig:$PREFIX/share/pkgconfig"
unset PKG_CONFIG_SYSROOT_DIR

build_libogg
build_libvorbis
build_lame
build_opus
build_x264
build_libvpx

for lib_name in libogg.a libvorbis.a libmp3lame.a libopus.a libx264.a libvpx.a; do
    if [ ! -s "$PREFIX/lib/$lib_name" ] && [ ! -s "$PREFIX/lib64/$lib_name" ]; then
        die "required static library was not installed: $lib_name"
    fi
done

build_ffmpeg

BUILT_FFMPEG="$PREFIX/bin/ffmpeg$EXE_SUFFIX"
[ -f "$BUILT_FFMPEG" ] || die "FFmpeg build did not produce: $BUILT_FFMPEG"
[ -s "$BUILT_FFMPEG" ] || die "FFmpeg build produced an empty file: $BUILT_FFMPEG"

mkdir -p "$ENGINE_DIR" || die "failed to create engine directory: $ENGINE_DIR"
OUTPUT_TMP="$ENGINE_DIR/.format-forge-ffmpeg.tmp.$$$EXE_SUFFIX"
cp "$BUILT_FFMPEG" "$OUTPUT_TMP" \
    || die "failed to copy built FFmpeg to temporary output"
chmod 0755 "$OUTPUT_TMP" \
    || die "failed to mark built FFmpeg executable"
mv -f "$OUTPUT_TMP" "$ENGINE_PATH" \
    || die "failed to publish FFmpeg engine: $ENGINE_PATH"
OUTPUT_TMP=""

printf 'built engine: %s\n' "$ENGINE_PATH"
