#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

SCRIPT_DIR=$(CDPATH= cd "$(dirname "$0")" && pwd)
REPO_ROOT=$(CDPATH= cd "$SCRIPT_DIR/.." && pwd)
LOCK_FILE="$REPO_ROOT/ffmpeg.lock"

die() {
  printf 'verify-ffmpeg: ERROR: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<'EOF'
Usage: scripts/verify-ffmpeg.sh [--target TARGET] [--binary PATH] [TARGET [FFMPEG]]

TARGET is one of:
  x86_64-pc-windows-msvc
  aarch64-apple-darwin
  x86_64-unknown-linux-gnu

FFMPEG defaults to engine/<TARGET>/ffmpeg or ffmpeg.exe.
EOF
}

show_error_file() {
  local f="$1"
  if [[ -s "$f" ]]; then
    printf '%s\n' '--- command stderr ---' >&2
    tail -n 40 "$f" >&2 || true
    printf '%s\n' '----------------------' >&2
  fi
}

cleanup() {
  if [[ -n "${TMP_WORK:-}" && -d "$TMP_WORK" ]]; then
    rm -rf "$TMP_WORK" 2>/dev/null || true
  fi
}

is_known_target() {
  case "${1:-}" in
    x86_64-pc-windows-msvc|aarch64-apple-darwin|x86_64-unknown-linux-gnu)
      return 0
      ;;
  esac
  return 1
}

detect_host_target() {
  local os arch
  os=$(uname -s 2>/dev/null) || return 1
  arch=$(uname -m 2>/dev/null) || return 1
  case "${os}:${arch}" in
    Darwin:arm64)
      printf '%s\n' 'aarch64-apple-darwin'
      ;;
    Linux:x86_64|Linux:amd64)
      printf '%s\n' 'x86_64-unknown-linux-gnu'
      ;;
    MINGW*:x86_64|MSYS*:x86_64|CYGWIN*:x86_64)
      printf '%s\n' 'x86_64-pc-windows-msvc'
      ;;
    *)
      return 1
      ;;
  esac
}

add_positional() {
  case "$POS_COUNT" in
    0)
      ARG1=$1
      ;;
    1)
      ARG2=$1
      ;;
    *)
      die "too many positional arguments"
      ;;
  esac
  POS_COUNT=$((POS_COUNT + 1))
}

windows_dll_is_system() {
  local dll
  dll=$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')
  case "$dll" in
    kernel32.dll|kernelbase.dll|ntdll.dll|advapi32.dll|user32.dll|gdi32.dll|\
    shell32.dll|shlwapi.dll|ole32.dll|oleaut32.dll|rpcrt4.dll|bcrypt.dll|\
    bcryptprimitives.dll|ncrypt.dll|crypt32.dll|secur32.dll|sspicli.dll|\
    ws2_32.dll|wsock32.dll|winmm.dll|psapi.dll|dbghelp.dll|version.dll|\
    comdlg32.dll|comctl32.dll|setupapi.dll|cfgmgr32.dll|userenv.dll|\
    wtsapi32.dll|winsta.dll|mpr.dll|netapi32.dll|iphlpapi.dll|dnsapi.dll|\
    winhttp.dll|wininet.dll|urlmon.dll|msimg32.dll|dwmapi.dll|uxtheme.dll|\
    imm32.dll|winspool.drv|wldap32.dll|normaliz.dll|oleacc.dll|propsys.dll|\
    hid.dll|powrprof.dll|shcore.dll|ucrtbase.dll|msvcrt.dll|avrt.dll|\
    d3d9.dll|d3d11.dll|d3d12.dll|dxgi.dll|dxva2.dll|evr.dll|\
    mfplat.dll|mf.dll|mfreadwrite.dll|\
    avicap32.dll|avifil32.dll|msvfw32.dll)
      return 0
      ;;
    api-ms-win-*.dll|ext-ms-win-*.dll)
      return 0
      ;;
  esac
  return 1
}

lock_source_version() {
  tr -d '\r' < "$LOCK_FILE" | awk '
    function first_quote(s) {
      if (match(s, /"[^"]*"/)) {
        return substr(s, RSTART + 1, RLENGTH - 2)
      }
      return ""
    }
    function flush() {
      if (in_src && name == "ffmpeg" && version != "") {
        print version
      }
    }
    BEGIN {
      in_src = 0
      name = ""
      version = ""
    }
    /^[[:space:]]*\[\[sources\]\][[:space:]]*$/ {
      if (in_src) flush()
      in_src = 1
      name = ""
      version = ""
      next
    }
    /^[[:space:]]*\[/ {
      if (in_src) {
        flush()
        in_src = 0
      }
      next
    }
    in_src && /^[[:space:]]*name[[:space:]]*=/ {
      name = first_quote($0)
    }
    in_src && /^[[:space:]]*version[[:space:]]*=/ {
      version = first_quote($0)
    }
    END {
      if (in_src) flush()
    }
  '
}

lock_array() {
  local section="$1"
  local key="$2"
  tr -d '\r' < "$LOCK_FILE" | awk -v sec="$section" -v key="$key" '
    function print_quoted(s) {
      while (match(s, /"[^"]*"/)) {
        print substr(s, RSTART + 1, RLENGTH - 2)
        s = substr(s, RSTART + RLENGTH)
      }
    }
    BEGIN {
      in_sec = 0
      collecting = 0
    }
    /^[[:space:]]*\[/ {
      hdr = $0
      sub(/^[[:space:]]*\[+/, "", hdr)
      sub(/\].*$/, "", hdr)
      in_sec = (hdr == sec)
      collecting = 0
      next
    }
    in_sec {
      line = $0
      if (!collecting) {
        pat = "^[[:space:]]*" key "[[:space:]]*="
        if (line ~ pat) {
          sub(/^[^=]*=/, "", line)
          print_quoted(line)
          if (index(line, "[") > 0 && index(line, "]") == 0) {
            collecting = 1
          } else {
            collecting = 0
          }
        }
      } else {
        print_quoted(line)
        if (index(line, "]") > 0) collecting = 0
      }
    }
  '
}

clean_cr() {
  tr -d '\r' < "$1" > "$2"
}

parse_codec_list() {
  local raw="$1"
  local out="$2"
  awk '
    /^[[:space:]]*-+[[:space:]]*$/ {
      body = 1
      next
    }
    body && NF >= 2 {
      print $2
    }
  ' "$raw" > "$out"
}

parse_container_list() {
  local raw="$1"
  local out="$2"
  local kind="$3"
  awk -v kind="$kind" '
    function emit(name, n, a, i) {
      n = split(name, a, ",")
      for (i = 1; i <= n; i++) {
        if (a[i] != "") print a[i]
      }
    }
    /^[[:space:]]*-+[[:space:]]*$/ {
      body = 1
      next
    }
    body && NF >= 1 {
      name = ""
      if (kind == "muxer") {
        if ($1 ~ /^[A-Z]+$/ && NF >= 2) {
          name = $2
        } else {
          name = $1
        }
      } else {
        if (NF >= 2 && ($1 == "D" || $1 == "d")) {
          name = $2
        } else {
          name = $1
        }
      }
      if (name != "") emit(name)
    }
  ' "$raw" > "$out"
}

parse_filter_list() {
  local raw="$1"
  local out="$2"
  awk '
    /^[[:space:]]*-+[[:space:]]*$/ {
      body = 1
      next
    }
    body && NF >= 2 {
      for (i = 2; i <= NF; i++) {
        if (index($i, "->") > 0) {
          print $(i - 1)
          break
        }
      }
    }
  ' "$raw" > "$out"
}

parse_protocol_list() {
  local raw="$1"
  local out="$2"
  local side="$3"
  awk -v want="$side" '
    function emit(name, n, a, i) {
      n = split(name, a, ",")
      for (i = 1; i <= n; i++) {
        if (a[i] != "") print a[i]
      }
    }
    /^[[:space:]]*Input:[[:space:]]*$/ {
      sect = "input"
      next
    }
    /^[[:space:]]*Output:[[:space:]]*$/ {
      sect = "output"
      next
    }
    sect == want && NF >= 1 {
      emit($1)
    }
  ' "$raw" > "$out"
}

verify_component_list() {
  local label="$1"
  local required_file="$2"
  local available_file="$3"
  local name=""
  local missing=""

  if [[ ! -s "$required_file" ]]; then
    die "ffmpeg.lock contains no $label entries"
  fi
  if [[ ! -s "$available_file" ]]; then
    die "FFmpeg reports no $label"
  fi

  while IFS= read -r name || [[ -n "$name" ]]; do
    [[ -z "$name" ]] && continue
    if ! grep -Fqx -e "$name" "$available_file"; then
      missing="${missing}${missing:+ }$name"
    fi
  done < "$required_file"

  if [[ -n "$missing" ]]; then
    die "FFmpeg is missing required $label: $missing"
  fi
}

run_ffmpeg() {
  (
    unset LD_LIBRARY_PATH \
          DYLD_LIBRARY_PATH \
          DYLD_FALLBACK_LIBRARY_PATH \
          DYLD_FALLBACK_FRAMEWORK_PATH \
          DYLD_FRAMEWORK_PATH \
          DYLD_ROOT_PATH 2>/dev/null || true
    exec "$BIN" "$@"
  )
}

capture_query() {
  local out="$1"
  local err="$2"
  shift 2
  if ! run_ffmpeg -nostdin -hide_banner "$@" >"$out" 2>"$err"; then
    show_error_file "$err"
    die "FFmpeg query failed: $*"
  fi
  if [[ ! -s "$out" ]]; then
    die "FFmpeg query produced no output: $*"
  fi
}

run_and_require_output() {
  local out="$1"
  local err="$2"
  shift 2
  if ! run_ffmpeg "$@" >"$TMP_WORK/ffmpeg.stdout" 2>"$err"; then
    show_error_file "$err"
    die "FFmpeg command failed: $*"
  fi
  if [[ ! -s "$out" ]]; then
    die "FFmpeg produced an empty or missing output: $out"
  fi
}

decode_audio_file() {
  local file="$1"
  local err="$2"
  if ! run_ffmpeg -nostdin -hide_banner -loglevel error -xerror \
      -i "$file" \
      -map 0:a:0 -vn -sn -dn \
      -f null - \
      >"$TMP_WORK/decode.stdout" 2>"$err"; then
    show_error_file "$err"
    die "failed to decode audio output with the same engine: $file"
  fi
}

decode_video_file() {
  local file="$1"
  local err="$2"
  if ! run_ffmpeg -nostdin -hide_banner -loglevel error -xerror \
      -i "$file" \
      -map 0:V:0 -map "0:a:0?" -sn -dn \
      -f null - \
      >"$TMP_WORK/decode.stdout" 2>"$err"; then
    show_error_file "$err"
    die "failed to decode video output with the same engine: $file"
  fi
}

check_linux_portability() {
  local hdr="$TMP_WORK/readelf-header.txt"
  local dyn_raw="$TMP_WORK/readelf-dynamic.raw"
  local dyn="$TMP_WORK/readelf-dynamic.txt"
  local needed="$TMP_WORK/readelf-needed.txt"
  local err="$TMP_WORK/readelf.err"
  local dep=""

  command -v readelf >/dev/null 2>&1 ||
    die "readelf is required to verify the Linux engine"

  if ! readelf -h "$BIN" >"$hdr" 2>"$err"; then
    show_error_file "$err"
    die "failed to read ELF header: $BIN"
  fi

  if ! awk '
    /^[[:space:]]*Class:/ {
      seen_class = 1
      if ($0 !~ /ELF64/) bad = 1
    }
    /^[[:space:]]*Type:/ {
      seen_type = 1
      if ($0 !~ /EXEC/ && $0 !~ /DYN/) bad = 1
    }
    /^[[:space:]]*Machine:/ {
      seen_machine = 1
      if ($0 !~ /X86-64/) bad = 1
    }
    END {
      if (!seen_class || !seen_type || !seen_machine || bad) exit 1
    }
  ' "$hdr"; then
    die "engine is not an x86-64 ELF executable: $BIN"
  fi

  if ! readelf -d "$BIN" >"$dyn_raw" 2>"$err"; then
    show_error_file "$err"
    die "failed to read ELF dynamic section: $BIN"
  fi

  clean_cr "$dyn_raw" "$dyn"

  if grep -Eq '\((RPATH|RUNPATH)\)' "$dyn"; then
    die "Linux engine contains an RPATH or RUNPATH entry"
  fi

  awk '
    /\(NEEDED\)/ {
      left = index($0, "[")
      if (left > 0) {
        s = substr($0, left + 1)
        right = index(s, "]")
        if (right > 0) print substr(s, 1, right - 1)
      }
    }
  ' "$dyn" > "$needed"

  while IFS= read -r dep || [[ -n "$dep" ]]; do
    [[ -z "$dep" ]] && continue
    case "$dep" in
      libc.so.6|libm.so.6|libmvec.so.1|libpthread.so.0|libdl.so.2|\
      librt.so.1|libresolv.so.2|libutil.so.1|libanl.so.1|\
      ld-linux-x86-64.so.2|linux-vdso.so.1)
        ;;
      *)
        die "Linux engine depends on a non-system library: $dep"
        ;;
    esac
  done < "$needed"
}

check_macos_portability() {
  local lipo_err="$TMP_WORK/lipo.err"
  local arch_raw=""
  local arch=""
  local hdr="$TMP_WORK/otool-header.txt"
  local deps_raw="$TMP_WORK/otool-deps.raw"
  local deps="$TMP_WORK/otool-deps.txt"
  local loads="$TMP_WORK/otool-loads.txt"
  local err="$TMP_WORK/otool.err"
  local dep=""

  command -v lipo >/dev/null 2>&1 ||
    die "lipo is required to verify the macOS engine"
  command -v otool >/dev/null 2>&1 ||
    die "otool is required to verify the macOS engine"

  if ! arch_raw=$(lipo -archs "$BIN" 2>"$lipo_err"); then
    show_error_file "$lipo_err"
    die "failed to read Mach-O architectures: $BIN"
  fi
  arch=$(printf '%s' "$arch_raw" | tr -d '[:space:]')
  if [[ "$arch" != "arm64" ]]; then
    die "macOS engine must contain only arm64, found: $arch"
  fi

  if ! otool -h "$BIN" >"$hdr" 2>"$err"; then
    show_error_file "$err"
    die "failed to read Mach-O header: $BIN"
  fi

  if ! awk '
    {
      first = tolower($1)
      if (first == "0xfeedfacf") {
        cpu = tolower($2)
        filetype = tolower($5)
        if (cpu != "16777228" &&
            cpu != "0x100000c" &&
            cpu != "0x0100000c" &&
            cpu != "cpu_type_arm64") {
          bad = 1
        }
        if (filetype != "2" &&
            filetype != "0x2" &&
            filetype != "0x00000002") {
          bad = 1
        }
        found = 1
      }
    }
    END {
      if (!found || bad) exit 1
    }
  ' "$hdr"; then
    die "engine is not an arm64 Mach-O executable: $BIN"
  fi

  if ! otool -L "$BIN" >"$deps_raw" 2>"$err"; then
    show_error_file "$err"
    die "failed to inspect macOS dynamic dependencies: $BIN"
  fi
  clean_cr "$deps_raw" "$deps"

  awk 'NR > 1 && NF >= 1 { print $1 }' "$deps" > "$TMP_WORK/macos-needed.txt"

  while IFS= read -r dep || [[ -n "$dep" ]]; do
    [[ -z "$dep" ]] && continue
    case "$dep" in
      /usr/lib/libSystem.B.dylib|\
      /usr/lib/libobjc.A.dylib|\
      /usr/lib/libc++.1.dylib|\
      /usr/lib/libc++abi.dylib|\
      /usr/lib/libiconv.2.dylib|\
      /usr/lib/libcharset.1.dylib|\
      /usr/lib/libz.1.dylib|\
      /usr/lib/libresolv.9.dylib|\
      /usr/lib/libcompression.dylib)
        ;;
      /System/Library/Frameworks/*.framework/*)
        # Frameworks under /System/Library ship with macOS itself
        # (CoreFoundation, CoreAudio, CoreVideo, ...); FFmpeg links
        # several of them on darwin. Anything outside the system
        # paths (Homebrew, /usr/local, @rpath) still fails below.
        ;;
      *)
        die "macOS engine depends on a non-system library: $dep"
        ;;
    esac
  done < "$TMP_WORK/macos-needed.txt"

  if ! otool -l "$BIN" >"$loads" 2>"$err"; then
    show_error_file "$err"
    die "failed to inspect macOS load commands: $BIN"
  fi
  if grep -q 'cmd LC_RPATH' "$loads"; then
    die "macOS engine contains an LC_RPATH entry"
  fi
}

check_windows_portability() {
  local fmt_raw="$TMP_WORK/objdump-format.raw"
  local fmt="$TMP_WORK/objdump-format.txt"
  local imports_raw="$TMP_WORK/objdump-imports.raw"
  local imports_full="$TMP_WORK/objdump-imports.txt"
  local imports="$TMP_WORK/objdump-dll-names.txt"
  local err="$TMP_WORK/objdump.err"
  local dll=""

  command -v objdump >/dev/null 2>&1 ||
    die "objdump is required to verify the Windows engine"

  if ! objdump -f "$BIN" >"$fmt_raw" 2>"$err"; then
    show_error_file "$err"
    die "failed to inspect PE format: $BIN"
  fi
  clean_cr "$fmt_raw" "$fmt"

  if ! grep -Fq 'file format pei-x86-64' "$fmt"; then
    die "engine is not a PE32+ x86-64 executable: $BIN"
  fi
  if ! grep -Eq '^[[:space:]]*architecture:[[:space:]]+i386:x86-64' "$fmt"; then
    die "engine architecture is not x86-64: $BIN"
  fi

  if ! objdump -p "$BIN" >"$imports_raw" 2>"$err"; then
    show_error_file "$err"
    die "failed to inspect PE imports: $BIN"
  fi
  clean_cr "$imports_raw" "$imports_full"

  if ! grep -Eq '^[[:space:]]*executable[[:space:]]*$' "$imports_full"; then
    die "PE image is not marked as an executable: $BIN"
  fi
  if grep -Eq '^[[:space:]]*dll[[:space:]]*$' "$imports_full"; then
    die "PE image is marked as a DLL: $BIN"
  fi

  awk '
    /DLL Name:/ {
      for (i = 1; i <= NF; i++) {
        if ($i == "Name:") {
          print $(i + 1)
          break
        }
      }
    }
  ' "$imports_full" > "$imports"

  if [[ ! -s "$imports" ]]; then
    die "unable to read PE import DLL names: $BIN"
  fi

  while IFS= read -r dll || [[ -n "$dll" ]]; do
    [[ -z "$dll" ]] && continue
    if ! windows_dll_is_system "$dll"; then
      die "Windows engine depends on a non-system DLL: $dll"
    fi
  done < "$imports"
}

check_portability() {
  case "$PLATFORM" in
    linux)
      check_linux_portability
      ;;
    macos)
      check_macos_portability
      ;;
    windows)
      check_windows_portability
      ;;
    *)
      die "unsupported verification platform: $PLATFORM"
      ;;
  esac
}

verify_audio_formats() {
  local work="$TMP_WORK/media"
  local target=""
  local muxer=""
  local out=""
  local err=""
  local -a codec_args

  mkdir -p "$work"

  for target in mp3 wav flac ogg m4a aac opus; do
    case "$target" in
      mp3)
        muxer=mp3
        codec_args=(-c:a libmp3lame -b:a 128k)
        ;;
      wav)
        muxer=wav
        codec_args=(-c:a pcm_s16le)
        ;;
      flac)
        muxer=flac
        codec_args=(-c:a flac)
        ;;
      ogg)
        muxer=ogg
        codec_args=(-c:a libvorbis -b:a 128k)
        ;;
      m4a)
        muxer=ipod
        codec_args=(-c:a aac -profile:a aac_low -b:a 128k)
        ;;
      aac)
        muxer=adts
        codec_args=(-c:a aac -profile:a aac_low -b:a 128k)
        ;;
      opus)
        muxer=opus
        codec_args=(-c:a libopus -b:a 128k)
        ;;
      *)
        die "internal error: unknown audio target $target"
        ;;
    esac

    out="$work/audio-$target.$target"
    err="$work/audio-$target.err"

    run_and_require_output "$out" "$err" \
      -nostdin -hide_banner -loglevel error -xerror \
      -abort_on empty_output+empty_output_stream \
      -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.5" \
      -map 0:a:0 -vn -sn -dn -map_metadata -1 -map_chapters -1 \
      -ar 48000 -ac 2 \
      "${codec_args[@]}" \
      -y -f "$muxer" "$out"

    decode_audio_file "$out" "$work/decode-audio-$target.err"
  done
}

verify_video_formats() {
  local work="$TMP_WORK/media"
  local src="$work/video-source.mkv"
  local target=""
  local muxer=""
  local out=""
  local err=""
  local -a vargs
  local -a aargs

  mkdir -p "$work"

  run_and_require_output "$src" "$work/video-source.err" \
    -nostdin -hide_banner -loglevel error -xerror \
    -abort_on empty_output+empty_output_stream \
    -f lavfi -i "testsrc2=size=64x48:rate=25:duration=0.4" \
    -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=0.4" \
    -map 0:V:0 -map 1:a:0 \
    -vf 'pad=ceil(iw/2)*2:ceil(ih/2)*2' -pix_fmt yuv420p \
    -c:v libx264 -preset medium -crf 23 \
    -c:a aac -profile:a aac_low -b:a 128k \
    -ar 48000 -ac 2 \
    -sn -dn -map_metadata -1 -map_chapters -1 \
    -y -f matroska "$src"

  for target in mp4 mkv webm mov avi; do
    case "$target" in
      mp4)
        muxer=mp4
        vargs=(-c:v libx264 -preset medium -crf 23)
        aargs=(-c:a aac -profile:a aac_low -b:a 128k)
        ;;
      mkv)
        muxer=matroska
        vargs=(-c:v libx264 -preset medium -crf 23)
        aargs=(-c:a aac -profile:a aac_low -b:a 128k)
        ;;
      webm)
        muxer=webm
        vargs=(-c:v libvpx-vp9 -crf 32 -b:v 0)
        aargs=(-c:a libopus -b:a 128k)
        ;;
      mov)
        muxer=mov
        vargs=(-c:v libx264 -preset medium -crf 23)
        aargs=(-c:a aac -profile:a aac_low -b:a 128k)
        ;;
      avi)
        muxer=avi
        vargs=(-c:v mpeg4 -q:v 4)
        aargs=(-c:a libmp3lame -b:a 128k)
        ;;
      *)
        die "internal error: unknown video target $target"
        ;;
    esac

    out="$work/video-$target.$target"
    err="$work/video-$target.err"

    run_and_require_output "$out" "$err" \
      -nostdin -hide_banner -loglevel error -xerror \
      -abort_on empty_output+empty_output_stream \
      -protocol_whitelist file -f matroska -i "$src" \
      -map 0:V:0 -map "0:a:0?" \
      -vf 'pad=ceil(iw/2)*2:ceil(ih/2)*2' -pix_fmt yuv420p \
      -sn -dn -map_metadata -1 -map_chapters -1 \
      -ar 48000 -ac 2 \
      "${vargs[@]}" "${aargs[@]}" \
      -y -f "$muxer" "$out"

    decode_video_file "$out" "$work/decode-video-$target.err"
  done
}

TARGET_NAME="${TARGET:-}"
BIN="${FFMPEG_BIN:-}"
ARG1=""
ARG2=""
POS_COUNT=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    -h|--help)
      usage
      exit 0
      ;;
    --target)
      [[ $# -ge 2 ]] || die "--target requires a value"
      TARGET_NAME=$2
      shift 2
      ;;
    --target=*)
      TARGET_NAME=${1#*=}
      shift
      ;;
    --binary|--ffmpeg)
      [[ $# -ge 2 ]] || die "$1 requires a value"
      BIN=$2
      shift 2
      ;;
    --binary=*|--ffmpeg=*)
      BIN=${1#*=}
      shift
      ;;
    --)
      shift
      while [[ $# -gt 0 ]]; do
        add_positional "$1"
        shift
      done
      ;;
    -*)
      die "unknown option: $1"
      ;;
    *)
      add_positional "$1"
      shift
      ;;
  esac
done

if [[ $POS_COUNT -eq 1 ]]; then
  [[ -n "$ARG1" ]] || die "empty positional argument"
  if is_known_target "$ARG1"; then
    TARGET_NAME=$ARG1
  else
    BIN=$ARG1
  fi
elif [[ $POS_COUNT -eq 2 ]]; then
  [[ -n "$ARG1" && -n "$ARG2" ]] || die "empty positional argument"
  if is_known_target "$ARG1"; then
    TARGET_NAME=$ARG1
    BIN=$ARG2
  elif is_known_target "$ARG2"; then
    BIN=$ARG1
    TARGET_NAME=$ARG2
  else
    die "two positional arguments must include a supported target"
  fi
fi

if [[ -z "$TARGET_NAME" && -n "$BIN" ]]; then
  case "$BIN" in
    */engine/x86_64-pc-windows-msvc/*|engine/x86_64-pc-windows-msvc/*)
      TARGET_NAME=x86_64-pc-windows-msvc
      ;;
    */engine/aarch64-apple-darwin/*|engine/aarch64-apple-darwin/*)
      TARGET_NAME=aarch64-apple-darwin
      ;;
    */engine/x86_64-unknown-linux-gnu/*|engine/x86_64-unknown-linux-gnu/*)
      TARGET_NAME=x86_64-unknown-linux-gnu
      ;;
  esac
fi

if [[ -z "$TARGET_NAME" ]]; then
  if ! TARGET_NAME=$(detect_host_target); then
    die "cannot determine target; pass --target or set TARGET"
  fi
fi

if ! is_known_target "$TARGET_NAME"; then
  die "unsupported target: $TARGET_NAME"
fi

case "$TARGET_NAME" in
  x86_64-pc-windows-msvc)
    PLATFORM=windows
    DEFAULT_BIN="$REPO_ROOT/engine/x86_64-pc-windows-msvc/ffmpeg.exe"
    ;;
  aarch64-apple-darwin)
    PLATFORM=macos
    DEFAULT_BIN="$REPO_ROOT/engine/aarch64-apple-darwin/ffmpeg"
    ;;
  x86_64-unknown-linux-gnu)
    PLATFORM=linux
    DEFAULT_BIN="$REPO_ROOT/engine/x86_64-unknown-linux-gnu/ffmpeg"
    ;;
esac

if [[ -z "$BIN" ]]; then
  BIN=$DEFAULT_BIN
fi

bin_dir=$(dirname "$BIN")
bin_name=$(basename "$BIN")
if [[ -d "$bin_dir" ]]; then
  BIN="$(CDPATH= cd "$bin_dir" && pwd)/$bin_name"
fi

[[ -f "$BIN" ]] || die "FFmpeg engine file not found: $BIN"
[[ -s "$BIN" ]] || die "FFmpeg engine file is empty: $BIN"
if [[ "$PLATFORM" != "windows" && ! -x "$BIN" ]]; then
  die "FFmpeg engine file is not executable: $BIN"
fi

[[ -f "$LOCK_FILE" && -r "$LOCK_FILE" ]] ||
  die "ffmpeg.lock not found or unreadable: $LOCK_FILE"

if ! FFMPEG_VERSION=$(lock_source_version); then
  die "failed to read the FFmpeg version from $LOCK_FILE"
fi

case "$FFMPEG_VERSION" in
  ""|*[!0-9A-Za-z._-]*)
    die "invalid or missing FFmpeg version in $LOCK_FILE"
    ;;
esac

if ! TMP_WORK=$(mktemp -d "${TMPDIR:-/tmp}/format-forge-verify.XXXXXX"); then
  die "failed to create temporary verification directory"
fi

trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

check_portability

version_out="$TMP_WORK/version.out"
version_err="$TMP_WORK/version.err"

if ! run_ffmpeg -version >"$version_out" 2>"$version_err"; then
  show_error_file "$version_err"
  die "failed to run FFmpeg engine: $BIN"
fi

[[ -s "$version_out" ]] || die "FFmpeg -version produced no output"

IFS= read -r first_line < "$version_out" || true
first_line=${first_line%$'\r'}
expected_version_line="ffmpeg version $FFMPEG_VERSION"

case "$first_line" in
  "$expected_version_line"|"$expected_version_line"[[:space:]]*)
    ;;
  *)
    die "unexpected FFmpeg first line '$first_line'; expected 'ffmpeg version $FFMPEG_VERSION' followed by whitespace or end of line"
    ;;
esac

lock_array components.encoders required > "$TMP_WORK/encoders.lock"
lock_array components.encoders test_extra >> "$TMP_WORK/encoders.lock"
lock_array components.decoders required > "$TMP_WORK/decoders.lock"
lock_array components.decoders test_extra >> "$TMP_WORK/decoders.lock"
lock_array components.demuxers required > "$TMP_WORK/demuxers.lock"
lock_array components.demuxers test_extra >> "$TMP_WORK/demuxers.lock"
lock_array components.muxers required > "$TMP_WORK/muxers.lock"
lock_array components.muxers test_extra >> "$TMP_WORK/muxers.lock"
lock_array components.filters required > "$TMP_WORK/filters.lock"
lock_array components.filters test_extra >> "$TMP_WORK/filters.lock"
lock_array components.devices required > "$TMP_WORK/devices.lock"
lock_array components.devices test_extra >> "$TMP_WORK/devices.lock"
lock_array components.protocols input > "$TMP_WORK/protocols-input.lock"
lock_array components.protocols output > "$TMP_WORK/protocols-output.lock"

capture_query "$TMP_WORK/encoders.raw" "$TMP_WORK/encoders.err" -encoders
capture_query "$TMP_WORK/decoders.raw" "$TMP_WORK/decoders.err" -decoders
capture_query "$TMP_WORK/muxers.raw" "$TMP_WORK/muxers.err" -muxers
capture_query "$TMP_WORK/demuxers.raw" "$TMP_WORK/demuxers.err" -demuxers
capture_query "$TMP_WORK/protocols.raw" "$TMP_WORK/protocols.err" -protocols
capture_query "$TMP_WORK/filters.raw" "$TMP_WORK/filters.err" -filters
capture_query "$TMP_WORK/devices.raw" "$TMP_WORK/devices.err" -devices

for name in encoders decoders muxers demuxers protocols filters devices; do
  clean_cr "$TMP_WORK/$name.raw" "$TMP_WORK/$name.txt"
done

parse_codec_list "$TMP_WORK/encoders.txt" "$TMP_WORK/encoders.avail"
parse_codec_list "$TMP_WORK/decoders.txt" "$TMP_WORK/decoders.avail"
parse_container_list "$TMP_WORK/muxers.txt" "$TMP_WORK/muxers.avail" muxer
parse_container_list "$TMP_WORK/demuxers.txt" "$TMP_WORK/demuxers.avail" demuxer
parse_filter_list "$TMP_WORK/filters.txt" "$TMP_WORK/filters.avail"
parse_container_list "$TMP_WORK/devices.txt" "$TMP_WORK/devices.avail" device
parse_protocol_list "$TMP_WORK/protocols.txt" "$TMP_WORK/protocols-input.avail" input
parse_protocol_list "$TMP_WORK/protocols.txt" "$TMP_WORK/protocols-output.avail" output

verify_component_list "encoders" "$TMP_WORK/encoders.lock" "$TMP_WORK/encoders.avail"
verify_component_list "decoders" "$TMP_WORK/decoders.lock" "$TMP_WORK/decoders.avail"
verify_component_list "muxers" "$TMP_WORK/muxers.lock" "$TMP_WORK/muxers.avail"
verify_component_list "demuxers" "$TMP_WORK/demuxers.lock" "$TMP_WORK/demuxers.avail"
verify_component_list "filters" "$TMP_WORK/filters.lock" "$TMP_WORK/filters.avail"
verify_component_list "devices" "$TMP_WORK/devices.lock" "$TMP_WORK/devices.avail"
verify_component_list "input protocols" "$TMP_WORK/protocols-input.lock" "$TMP_WORK/protocols-input.avail"
verify_component_list "output protocols" "$TMP_WORK/protocols-output.lock" "$TMP_WORK/protocols-output.avail"

verify_audio_formats
verify_video_formats

printf 'verify-ffmpeg: OK: %s (%s)\n' "$TARGET_NAME" "$FFMPEG_VERSION"
