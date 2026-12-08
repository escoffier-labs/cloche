//! Handlers for each `cloche` command family. `cli.rs` owns the clap types and
//! dispatch; one module per family lives here, with its unit tests.

use std::path::Path;

use crate::contract::ImageDetail;
use crate::contract::ImageInfo;
use crate::util;

mod capture;
mod config;
mod doctor;
mod gallery;
mod polish;
mod preview;
mod schema;

pub(crate) use capture::capture;
pub(crate) use config::config;
pub(crate) use doctor::doctor;
pub(crate) use doctor::list_windows;
pub(crate) use gallery::gallery;
pub(crate) use gallery::latest;
pub(crate) use polish::polish;
pub(crate) use preview::preview;
pub(crate) use schema::schema;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Extensions the preview command may hand to the desktop opener.
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];
/// Extensions the gallery export may hand to the desktop opener.
const HTML_EXTENSIONS: &[&str] = &["html", "htm"];

/// Check that `path` is a regular file with one of `extensions` before it goes
/// to an opener, and return it as an absolute path. Anything else (a missing
/// file, a directory, an executable, a script, a URL-shaped string, or a name
/// with shell punctuation after the dot) is refused instead of being launched.
fn checked_open_target(
    path: &Path,
    extensions: &[&str],
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    if !extension
        .as_deref()
        .is_some_and(|extension| extensions.contains(&extension))
    {
        return Err(format!(
            "refusing to open {}: expected a {} file",
            path.display(),
            extensions.join("/")
        )
        .into());
    }
    if !path.is_file() {
        return Err(format!("refusing to open {}: not an existing file", path.display()).into());
    }
    // An absolute path never starts with `-`, so an opener cannot read it as a flag.
    Ok(std::path::absolute(path)?)
}

fn open_path(path: &Path, extensions: &[&str]) -> Result<(), Box<dyn std::error::Error>> {
    let path = checked_open_target(path, extensions)?;
    #[cfg(target_os = "windows")]
    {
        // The path is one argv entry for explorer.exe; it never goes through cmd.
        std::process::Command::new("explorer.exe")
            .arg(&path)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        if util::has_command("xdg-open") {
            util::desktop_command("xdg-open").arg(&path).spawn()?;
        } else if util::has_command("gio") {
            util::desktop_command("gio")
                .arg("open")
                .arg(&path)
                .spawn()?;
        } else {
            return Err("no opener found: install xdg-open or gio".into());
        }
        Ok(())
    }
}

fn image_info(path: &std::path::Path, detail: ImageDetail) -> Result<ImageInfo, util::AppError> {
    let bytes = util::file_size(path)?;
    let (width, height) = util::png_dimensions(path)
        .map(|(width, height)| (Some(width), Some(height)))
        .unwrap_or((None, None));
    Ok(ImageInfo {
        path: util::canonical_or_original(path),
        width,
        height,
        bytes,
        mime: "image/png".to_string(),
        detail,
    })
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), serde_json::Error> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// Fixtures shared by the per-command test modules.
#[cfg(test)]
fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("cloche-polish-test-{}-{label}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[cfg(test)]
fn write_test_image(path: &Path, width: u32, height: u32) {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([180, 180, 180, 255]));
    image.save(path).expect("write test image");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(dir: &Path, name: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").expect("write fixture");
        path
    }

    #[test]
    fn open_target_accepts_existing_images_case_insensitively() {
        let dir = temp_dir("open-ok");
        for name in ["a.png", "b.JPG", "c.jpeg", "d.webp"] {
            let path = touch(&dir, name);
            let checked = checked_open_target(&path, IMAGE_EXTENSIONS).expect(name);
            assert!(checked.is_absolute());
        }
        let page = touch(&dir, "gallery.html");
        checked_open_target(&page, HTML_EXTENSIONS).expect("html");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_target_refuses_shell_punctuation_after_the_extension() {
        let dir = temp_dir("open-meta");
        // A name that exists on disk and still must not be opened.
        let planted = touch(&dir, "x.png&calc");
        assert!(checked_open_target(&planted, IMAGE_EXTENSIONS).is_err());
        // The same shape when no such file exists.
        assert!(checked_open_target(Path::new("x.png&calc"), IMAGE_EXTENSIONS).is_err());
        assert!(checked_open_target(Path::new("x.png|calc"), IMAGE_EXTENSIONS).is_err());
        assert!(checked_open_target(Path::new("x.png^calc"), IMAGE_EXTENSIONS).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_target_refuses_executables_and_scripts() {
        let dir = temp_dir("open-exe");
        for name in [
            "run.exe", "run.bat", "run.cmd", "run.lnk", "run.url", "run.sh",
        ] {
            let path = touch(&dir, name);
            assert!(
                checked_open_target(&path, IMAGE_EXTENSIONS).is_err(),
                "{name}"
            );
            assert!(
                checked_open_target(&path, HTML_EXTENSIONS).is_err(),
                "{name}"
            );
        }
        // No extension at all.
        let bare = touch(&dir, "shot");
        assert!(checked_open_target(&bare, IMAGE_EXTENSIONS).is_err());
        // An image is not an acceptable gallery page, and the reverse.
        let image = touch(&dir, "a.png");
        assert!(checked_open_target(&image, HTML_EXTENSIONS).is_err());
        let page = touch(&dir, "a.html");
        assert!(checked_open_target(&page, IMAGE_EXTENSIONS).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_target_refuses_url_shaped_paths() {
        for target in [
            "https://example.com/shot.png",
            "http://example.com/shot.png",
            "file:///etc/passwd.png",
            "\\\\host\\share\\p.exe",
            "ms-settings:",
        ] {
            assert!(
                checked_open_target(Path::new(target), IMAGE_EXTENSIONS).is_err(),
                "{target}"
            );
        }
    }

    #[test]
    fn open_target_refuses_missing_files_and_directories() {
        let dir = temp_dir("open-missing");
        assert!(checked_open_target(&dir.join("gone.png"), IMAGE_EXTENSIONS).is_err());
        let folder = dir.join("folder.png");
        std::fs::create_dir_all(&folder).expect("dir named like an image");
        assert!(checked_open_target(&folder, IMAGE_EXTENSIONS).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
