use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const FFMPEG_VERSION: &str = "8.1.2";

fn link_or_copy(src: &Path, dest: &Path) -> io::Result<()> {
    match fs::remove_file(dest) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    match fs::hard_link(src, dest) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(src, dest).map(|_| ()),
    }
}

fn looks_like_version(value: &str) -> bool {
    let mut components = 0usize;
    for component in value.split('.') {
        if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        components += 1;
    }
    components >= 2
}

fn parse_scalar(raw: &str) -> String {
    let raw = raw.trim();

    for quote in ['"', '\''] {
        if let Some(rest) = raw.strip_prefix(quote) {
            if let Some(end) = rest.find(quote) {
                return rest[..end].to_owned();
            }
            return rest.to_owned();
        }
    }

    raw.split(|character: char| {
        character.is_whitespace() || matches!(character, ',' | ';' | '#')
    })
    .next()
    .unwrap_or("")
    .to_owned()
}

fn find_explicit_ffmpeg_version(contents: &str) -> Result<Option<String>, String> {
    let mut found: Option<String> = None;
    let mut section_is_ffmpeg = false;

    for raw_line in contents.lines() {
        let mut line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                let section = line[1..end].trim().to_ascii_lowercase();
                section_is_ffmpeg = section.contains("ffmpeg");
                continue;
            }
        }

        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim_start();
        }

        let Some(separator) = line.find(|character| character == '=' || character == ':') else {
            continue;
        };

        let raw_key = line[..separator]
            .trim()
            .trim_matches(|character| character == '"' || character == '\'');
        if raw_key.is_empty() {
            continue;
        }

        let normalized_key: String = raw_key
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .map(|character| character.to_ascii_lowercase())
            .collect();

        let is_explicit = normalized_key == "ffmpegversion"
            || normalized_key == "ffmpegver"
            || normalized_key == "ffmpegversionstring"
            || normalized_key == "versionffmpeg"
            || (normalized_key.contains("ffmpeg") && normalized_key.ends_with("version"))
            || (section_is_ffmpeg && normalized_key == "version");
        let is_bare_ffmpeg = normalized_key == "ffmpeg";

        if !is_explicit && !is_bare_ffmpeg {
            continue;
        }

        let value = parse_scalar(line[separator + 1..].trim());
        if value.is_empty() {
            if is_explicit {
                return Err(format!(
                    "FFmpeg version entry has no value: `{}`",
                    raw_line.trim()
                ));
            }
            continue;
        }

        if !is_explicit && !looks_like_version(&value) {
            continue;
        }

        if let Some(existing) = &found {
            if existing != &value {
                return Err(format!(
                    "conflicting FFmpeg versions in ffmpeg.lock: `{existing}` and `{value}`"
                ));
            }
        } else {
            found = Some(value);
        }
    }

    Ok(found)
}

fn find_archive_ffmpeg_version(contents: &str) -> Result<Option<String>, String> {
    const PREFIX: &str = "ffmpeg-";

    let mut found: Option<String> = None;
    let mut remaining = contents;

    while let Some(position) = remaining.find(PREFIX) {
        let after = &remaining[position + PREFIX.len()..];
        let mut end = 0usize;

        for (index, character) in after.char_indices() {
            if character.is_ascii_digit() || character == '.' {
                end = index + character.len_utf8();
            } else {
                break;
            }
        }

        let candidate = after[..end].trim_end_matches('.');
        if looks_like_version(candidate) {
            if let Some(existing) = &found {
                if existing.as_str() != candidate {
                    return Err(format!(
                        "conflicting FFmpeg archive versions in ffmpeg.lock: `{existing}` and `{candidate}`"
                    ));
                }
            } else {
                found = Some(candidate.to_owned());
            }
        }

        remaining = after;
    }

    Ok(found)
}

fn locked_ffmpeg_version(contents: &str) -> Result<String, String> {
    let explicit = find_explicit_ffmpeg_version(contents)?;
    let archive = find_archive_ffmpeg_version(contents)?;

    match (explicit, archive) {
        (Some(explicit), Some(archive)) => {
            if explicit != archive {
                return Err(format!(
                    "FFmpeg version `{explicit}` does not match archive version `{archive}`"
                ));
            }
            Ok(explicit)
        }
        (Some(explicit), None) => Ok(explicit),
        (None, Some(archive)) => Ok(archive),
        (None, None) => Err("no FFmpeg version was found in ffmpeg.lock".to_owned()),
    }
}

fn verify_engine_version(engine_path: &Path) -> Result<(), String> {
    let output = Command::new(engine_path)
        .arg("-version")
        .output()
        .map_err(|err| {
            format!(
                "failed to execute {} -version: {err}",
                engine_path.display()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        return Err(format!(
            "{} -version exited with {}: {}",
            engine_path.display(),
            output.status,
            stderr
        ));
    }

    let first_line_end = output
        .stdout
        .iter()
        .position(|byte| *byte == b'\n')
        .unwrap_or(output.stdout.len());
    let mut first_line = &output.stdout[..first_line_end];
    if first_line.last() == Some(&b'\r') {
        first_line = &first_line[..first_line.len() - 1];
    }

    let expected_prefix = format!("ffmpeg version {FFMPEG_VERSION}");
    let prefix_matches = first_line.starts_with(expected_prefix.as_bytes());
    let suffix_is_valid = match first_line.get(expected_prefix.len()) {
        None => true,
        Some(byte) => byte.is_ascii_whitespace(),
    };

    if !prefix_matches || !suffix_is_valid {
        return Err(format!(
            "unexpected `-version` first line `{}`; expected it to start with `{expected_prefix}` followed by whitespace or end of line",
            String::from_utf8_lossy(first_line)
        ));
    }

    Ok(())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=TARGET");
    println!("cargo:rerun-if-changed=ffmpeg.lock");

    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"),
    );
    let target = env::var("TARGET").expect("TARGET is not set");

    let relative = match target.as_str() {
        "x86_64-pc-windows-msvc" => {
            Path::new("engine/x86_64-pc-windows-msvc/ffmpeg.exe")
        }
        "aarch64-apple-darwin" => Path::new("engine/aarch64-apple-darwin/ffmpeg"),
        "x86_64-unknown-linux-gnu" => {
            Path::new("engine/x86_64-unknown-linux-gnu/ffmpeg")
        }
        _ => panic!(
            "format-forge build.rs: unsupported Cargo TARGET `{target}`; supported targets are \
             x86_64-pc-windows-msvc, aarch64-apple-darwin and x86_64-unknown-linux-gnu"
        ),
    };
    println!("cargo:rerun-if-changed={}", relative.display());

    let lock_path = manifest_dir.join("ffmpeg.lock");
    let lock_contents = fs::read_to_string(&lock_path).unwrap_or_else(|err| {
        panic!(
            "format-forge build.rs: cannot read FFmpeg lock file {}: {err}",
            lock_path.display()
        )
    });
    let locked_version = locked_ffmpeg_version(&lock_contents).unwrap_or_else(|err| {
        panic!(
            "format-forge build.rs: invalid FFmpeg lock file {}: {err}",
            lock_path.display()
        )
    });

    if locked_version != FFMPEG_VERSION {
        panic!(
            "format-forge build.rs: ffmpeg.lock pins FFmpeg `{}` but this crate requires `{}`",
            locked_version, FFMPEG_VERSION
        );
    }

    let engine_path = manifest_dir.join(relative);
    if !engine_path.is_absolute() {
        panic!(
            "format-forge build.rs: FFmpeg engine path is not absolute: {}",
            engine_path.display()
        );
    }

    let metadata = fs::metadata(&engine_path).unwrap_or_else(|err| {
        panic!(
            "format-forge build.rs: FFmpeg engine for target `{target}` is missing at {}: {err}",
            engine_path.display()
        )
    });
    if !metadata.is_file() {
        panic!(
            "format-forge build.rs: FFmpeg engine for target `{target}` is not a regular file: {}",
            engine_path.display()
        );
    }
    if metadata.len() == 0 {
        panic!(
            "format-forge build.rs: FFmpeg engine for target `{target}` is empty: {}",
            engine_path.display()
        );
    }

    verify_engine_version(&engine_path).unwrap_or_else(|err| {
        panic!(
            "format-forge build.rs: FFmpeg engine for target `{target}` at {} failed version check: {err}",
            engine_path.display()
        )
    });

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    fs::create_dir_all(&out_dir).unwrap_or_else(|err| {
        panic!(
            "format-forge build.rs: cannot create OUT_DIR {}: {err}",
            out_dir.display()
        )
    });

    for name in ["ffmpeg", "ffmpeg.bin", "ffmpeg.exe", "engine"] {
        let dest = out_dir.join(name);
        link_or_copy(&engine_path, &dest).unwrap_or_else(|err| {
            panic!(
                "format-forge build.rs: cannot prepare embedded engine {} from {}: {err}",
                dest.display(),
                engine_path.display()
            )
        });
    }

    let engine_string = engine_path
        .to_str()
        .unwrap_or_else(|| {
            panic!(
                "format-forge build.rs: FFmpeg engine path is not valid UTF-8: {}",
                engine_path.display()
            )
        })
        .to_owned();
    let engine_string = if cfg!(windows) {
        engine_string.replace('\\', "/")
    } else {
        engine_string
    };

    println!("cargo:rustc-env=TARGET={target}");
    println!("cargo:rustc-env=BUILD_TARGET={target}");
    println!("cargo:rustc-env=FORMAT_FORGE_TARGET={target}");

    println!("cargo:rustc-env=FORMAT_FORGE_FFMPEG_VERSION={locked_version}");
    println!("cargo:rustc-env=FFMPEG_VERSION={locked_version}");
    println!("cargo:rustc-env=EMBEDDED_FFMPEG_VERSION={locked_version}");

    for key in [
        "FORMAT_FORGE_FFMPEG_PATH",
        "FORMAT_FORGE_FFMPEG_ENGINE",
        "FORMAT_FORGE_FFMPEG_BIN",
        "FORMAT_FORGE_FFMPEG_BINARY",
        "FORMAT_FORGE_FFMPEG_FILE",
        "FORMAT_FORGE_FFMPEG",
        "FFMPEG_PATH",
        "FFMPEG_ENGINE",
        "FFMPEG_BIN",
        "FFMPEG_BINARY",
        "FFMPEG_FILE",
        "FFMPEG_EXE",
        "FFMPEG",
        "EMBEDDED_FFMPEG_PATH",
        "EMBEDDED_FFMPEG",
    ] {
        println!("cargo:rustc-env={key}={engine_string}");
    }
}
