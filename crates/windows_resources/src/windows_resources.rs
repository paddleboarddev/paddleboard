#![allow(
    clippy::disallowed_methods,
    reason = "build helper used only from build scripts"
)]
#![cfg(target_os = "windows")]

use std::process::Command;

fn git_sha() -> Option<String> {
    // PaddleBoard: the fork's build scripts export PADDLEBOARD_COMMIT_SHA.
    if let Ok(sha) = std::env::var("PADDLEBOARD_COMMIT_SHA") {
        return Some(sha);
    }

    Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn product_version() -> String {
    let commit_sha = git_sha();
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let channel = std::env::var("RELEASE_CHANNEL").unwrap_or_else(|_| "dev".into());
    let build_id = std::env::var("GITHUB_RUN_NUMBER").ok();

    let mut metadata = channel;
    if let Some(build_id) = &build_id {
        metadata.push('.');
        metadata.push_str(build_id);
    }
    if let Some(sha) = &commit_sha {
        metadata.push('.');
        metadata.push_str(sha);
    }

    format!("{pkg_version}+{metadata}")
}

// PaddleBoard: the main crate's directory was renamed in this fork. This path is
// only ever evaluated on Windows, which no CI job compiled until 2026-10-05, so
// the rename miss sat for months unseen (check-zed-isms matched the absolute
// form of the old path, not the relative one used here; it matches both now).
const ICON_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../paddleboard/resources/windows");
const MANIFEST_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/resources/manifest.xml");

pub enum Target {
    Zed,
    Cli,
    AutoUpdateHelper,
}

fn resource_path(path: &std::path::Path) -> String {
    println!("cargo:rerun-if-changed={}", path.display());
    path.to_string_lossy().replace('\\', "\\\\")
}

pub fn compile(target: Target) -> Result<(), Box<dyn std::error::Error>> {
    let channel = option_env!("RELEASE_CHANNEL").unwrap_or("dev");
    // PaddleBoard: app rename — Windows resource product names
    let (icon_filename, product_name) = match channel {
        "stable" => ("app-icon.ico", "PaddleBoard"),
        "preview" => ("app-icon-preview.ico", "PaddleBoard Preview"),
        "nightly" => ("app-icon-nightly.ico", "PaddleBoard Nightly"),
        _ => ("app-icon-dev.ico", "PaddleBoard Dev"),
    };
    let icon = resource_path(&std::path::Path::new(ICON_DIR).join(icon_filename));
    let extra_resource = match target {
        Target::Zed | Target::Cli => String::new(),
        Target::AutoUpdateHelper => format!(
            "1 24 \"{}\"\n{}",
            resource_path(MANIFEST_PATH.as_ref()),
            include_str!("../resources/update_dialog.rc")
        ),
    };

    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let product_version = product_version();
    let mut version_parts = pkg_version
        .split('.')
        .map(|part| part.parse::<u16>().unwrap_or(0))
        .chain(std::iter::repeat(0));
    let file_version = format!(
        "{},{},{},{}",
        version_parts.next().unwrap_or(0),
        version_parts.next().unwrap_or(0),
        version_parts.next().unwrap_or(0),
        version_parts.next().unwrap_or(0),
    );

    // The resource paths can contain non-ASCII characters (e.g. when the
    // repository lives under a path with such characters). Rust Strings are
    // encoded using UTF-8, but rc.exe decodes the .rc file using the ANSI code
    // page by default, which mangles those paths and makes it fail to find the
    // referenced files, so specify UTF-8 decoding.
    let rc_content = format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
{extra_resource}

1 VERSIONINFO
FILEVERSION {file_version}
PRODUCTVERSION {file_version}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "{product_name}\0"
            VALUE "FileVersion", "{pkg_version}\0"
            VALUE "ProductName", "{product_name}\0"
            VALUE "ProductVersion", "{product_version}\0"
            VALUE "CompanyName", "PaddleBoard (paddleboarddev)\0"
            // PaddleBoard: a literal sign, not an escape; this is a raw string and the
            // file is UTF-8 (code_page 65001), so rc.exe takes the character as is.
            VALUE "LegalCopyright", "Copyright 2022 - 2025 Zed Industries, Inc.; PaddleBoard additions © 2026 Jason Smith. GPL-3.0-or-later.\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR")?);
    // PaddleBoard: renamed for grep-ability; rc.exe does not care.
    let rc_path = out_dir.join("paddleboard_resources.rc");
    std::fs::write(&rc_path, rc_content)?;

    // PaddleBoard: same override crates/paddleboard/build.rs honours.
    if let Ok(toolkit_path) = std::env::var("PADDLEBOARD_RC_TOOLKIT_PATH") {
        let rc_exe = std::path::Path::new(&toolkit_path).join("rc.exe");
        unsafe {
            std::env::set_var("RC", rc_exe);
        }
    }

    // PaddleBoard: propagate instead of panicking, so a missing icon reads as a
    // build error with a path in it rather than a backtrace (what the first
    // Windows probe produced).
    embed_resource::compile(&rc_path, embed_resource::NONE).manifest_optional()?;

    Ok(())
}
