//! The update feed's files, as electron-builder writes them and scripts/release.ts publishes them
//! (docs/releases.md): `latest-mac.yml`, `latest.yml` and `latest-linux.yml` in each channel's
//! folder (`test-mac.yml` and the rest for the test channel), each naming the version and its
//! files with their sha512 (base64) and size.
//!
//! The files are a small fixed shape of YAML, so only that shape is read: top-level `key: value`
//! lines, and the `files:` list of `- url:` entries with their indented keys.

use super::update::{Channel, Os};

#[derive(Debug, PartialEq, Eq)]
pub struct Feed {
    pub version: String,
    pub files: Vec<FeedFile>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedFile {
    /// A plain file name in the channel's folder.
    pub url: String,
    pub sha512: Option<String>,
    pub size: Option<u64>,
}

/// The feed file each platform reads in a channel's folder.
pub fn feed_file(channel: Channel, os: Os) -> String {
    let name = channel.name();
    match os {
        Os::Mac => format!("{name}-mac.yml"),
        Os::Windows => format!("{name}.yml"),
        Os::Linux => format!("{name}-linux.yml"),
    }
}

/// Reads a feed file, or None when it names no version. A file whose url isn't a plain file name
/// in the folder is left out, as the download page leaves it out (apps/site/lib/feed.ts).
pub fn parse(text: &str) -> Option<Feed> {
    let mut version = None;
    let mut files: Vec<FeedFile> = Vec::new();
    let mut in_files = false;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ');
        if !indented {
            in_files = false;
            let (key, value) = line.split_once(':')?;
            match key {
                "version" => version = Some(scalar(value)),
                "files" => in_files = true,
                _ => {}
            }
            continue;
        }
        if !in_files {
            continue;
        }
        let item = line.trim_start();
        let (item, starts) = match item.strip_prefix("- ") {
            Some(rest) => (rest, true),
            None => (item, false),
        };
        if starts {
            files.push(FeedFile { url: String::new(), sha512: None, size: None });
        }
        let (Some(file), Some((key, value))) = (files.last_mut(), item.split_once(':')) else { continue };
        let value = scalar(value);
        match key.trim() {
            "url" => file.url = value,
            "sha512" => file.sha512 = Some(value),
            "size" => file.size = value.parse().ok(),
            _ => {}
        }
    }
    let version = version.filter(|v| !v.is_empty())?;
    files.retain(|file| plain_name(&file.url));
    Some(Feed { version, files })
}

/// A YAML scalar as electron-builder writes one: plain, or in single or double quotes.
fn scalar(value: &str) -> String {
    let value = value.trim();
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        return inner.to_owned();
    }
    value.to_owned()
}

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// The installer this computer updates with: a zip on macOS (the new app inside), the Setup exe
/// on Windows, the AppImage on Linux, each for this computer's architecture. A feed can list
/// another platform's files, validly signed too, so only this kind is ever taken: on Linux a zip
/// in place of the AppImage would replace the app with something that doesn't run.
pub fn installer<'a>(feed: &'a Feed, os: Os, arch: &str) -> Option<&'a FeedFile> {
    // electron-builder's names for the architecture in an installer's name.
    let arch = match (os, arch) {
        (Os::Linux, "x86_64") => "x86_64",
        (_, "x86_64") => "x64",
        (_, "aarch64") => "arm64",
        _ => return None,
    };
    let suffix = match os {
        Os::Mac => ".zip",
        Os::Windows => ".exe",
        Os::Linux => ".AppImage",
    };
    let ending = format!("-{arch}{suffix}");
    feed.files.iter().find(|file| file.url.ends_with(&ending))
}
