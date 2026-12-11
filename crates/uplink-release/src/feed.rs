//! The update feeds (docs/releases.md): one file per platform and channel, in electron-builder's
//! format, which installed Electron apps (electron-updater), the Rust app's updater and the
//! download page (apps/site/lib/feed.ts) all read.

use std::io::Read as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha512};
use uplink_core::updates::{Channel, channel_of};
use yaml_rust2::{Yaml, YamlLoader};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    pub fn parse(name: &str) -> Option<Platform> {
        match name {
            "mac" => Some(Platform::Mac),
            "windows" => Some(Platform::Windows),
            "linux" => Some(Platform::Linux),
            _ => None,
        }
    }

    /// The feed's file name, as electron-builder names it: `latest-mac.yml`, `latest.yml`,
    /// `latest-linux.yml`, and `test*` for the test channel.
    pub fn feed_name(self, channel: Channel) -> String {
        let suffix = match self {
            Platform::Mac => "-mac",
            Platform::Windows => "",
            Platform::Linux => "-linux",
        };
        format!("{}{suffix}.yml", channel.as_str())
    }

    /// The files a feed lists, the one updates download first. Their names are the Electron app's
    /// (electron-builder.yml `artifactName`), so the download page and installed Electron apps find
    /// them: an Electron app takes only a zip on macOS, an exe on Windows and an AppImage on Linux,
    /// and on an Apple silicon Mac only a file named for arm64.
    pub fn installers(self, version: &str) -> Vec<String> {
        match self {
            Platform::Mac => vec![
                format!("Uplink-Room-{version}-mac-arm64.zip"),
                format!("Uplink-Room-{version}-mac-arm64.dmg"),
            ],
            Platform::Windows => vec![format!("Uplink-Room-Setup-{version}-x64.exe")],
            Platform::Linux => vec![
                format!("Uplink-Room-{version}-linux-x86_64.AppImage"),
                format!("Uplink-Room-{version}-linux-amd64.deb"),
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedFile {
    pub url: String,
    /// sha512, base64.
    pub sha512: String,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feed {
    pub version: String,
    pub files: Vec<FeedFile>,
}

/// A feed's text, as electron-builder writes it. `path` and the top-level `sha512` repeat the first
/// file: older electron-updater releases read only those.
pub fn text(feed: &Feed, release_date: &str) -> String {
    let mut out = format!("version: {}\nfiles:\n", feed.version);
    for file in &feed.files {
        out += &format!("  - url: {}\n    sha512: {}\n", file.url, file.sha512);
        if let Some(size) = file.size {
            out += &format!("    size: {size}\n");
        }
    }
    if let Some(first) = feed.files.first() {
        out += &format!("path: {}\nsha512: {}\n", first.url, first.sha512);
    }
    out + &format!("releaseDate: '{release_date}'\n")
}

/// Reads a feed: its version and the files it lists. A file's name must be a plain file name, as
/// the download page requires.
pub fn parse(text: &str) -> Result<Feed, String> {
    let docs = YamlLoader::load_from_str(text).map_err(|e| format!("not YAML: {e}"))?;
    let doc = docs.first().ok_or("empty")?;
    let version = match &doc["version"] {
        Yaml::String(v) => v.clone(),
        // An unquoted version such as `1.0` reads as a number.
        Yaml::Real(v) => v.clone(),
        _ => return Err("no version".into()),
    };
    let Yaml::Array(listed) = &doc["files"] else {
        return Err("no files".into());
    };
    let mut files = Vec::new();
    for file in listed {
        let (Some(url), Some(sha512)) = (file["url"].as_str(), file["sha512"].as_str()) else {
            return Err("a file without its url or sha512".into());
        };
        if url.is_empty()
            || !url
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(format!("{url:?} isn't a plain file name"));
        }
        files.push(FeedFile {
            url: url.to_string(),
            sha512: sha512.to_string(),
            size: file["size"].as_i64().and_then(|s| u64::try_from(s).ok()),
        });
    }
    Ok(Feed { version, files })
}

/// electron-builder's hash of a file: sha512, base64.
pub fn sha512_of(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
        if read == 0 {
            return Ok(STANDARD.encode(hash.finalize()));
        }
        hash.update(&buffer[..read]);
    }
}

/// Writes a platform's feed into `dist`, listing the installers the packaging script made there.
pub fn write(dist: &Path, platform: Platform, version: &str) -> Result<(), String> {
    let channel = channel_of(version).ok_or_else(|| no_channel(version))?;
    let mut files = Vec::new();
    for url in platform.installers(version) {
        let path = dist.join(&url);
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("{} isn't there ({e}). Package the app first.", path.display()))?
            .len();
        files.push(FeedFile {
            sha512: sha512_of(&path)?,
            size: Some(size),
            url,
        });
    }
    let now = jiff::Timestamp::now();
    let release_date = now.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string();
    let name = platform.feed_name(channel);
    let feed = Feed {
        version: version.to_string(),
        files,
    };
    std::fs::write(dist.join(&name), text(&feed, &release_date))
        .map_err(|e| format!("couldn't write {name}: {e}"))?;
    println!(
        "Wrote {name} for {version}: {}.",
        feed.files
            .iter()
            .map(|f| f.url.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

pub fn no_channel(version: &str) -> String {
    format!(
        "version {version} belongs to no channel; use x.y.z for latest or x.y.z-test.n for test (latest, test)."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fields electron-builder writes and electron-updater reads, in its layout: an installed
    /// Electron app reads this feed when it updates into the Rust app.
    #[test]
    fn a_feed_reads_like_electron_builders() {
        let feed = Feed {
            version: "0.3.0".into(),
            files: vec![
                FeedFile {
                    url: "Uplink-Room-0.3.0-mac-arm64.zip".into(),
                    sha512: "q1MKE+RZFJgrefm34/uplM/R8/si9xzqGvvwK0YMbR0=".into(),
                    size: Some(81_234_567),
                },
                FeedFile {
                    url: "Uplink-Room-0.3.0-mac-arm64.dmg".into(),
                    sha512: "ZGlmZmVyZW50Lw==".into(),
                    size: Some(82_000_000),
                },
            ],
        };
        let written = text(&feed, "2026-12-11T09:30:00.123Z");
        assert_eq!(
            written,
            "version: 0.3.0
files:
  - url: Uplink-Room-0.3.0-mac-arm64.zip
    sha512: q1MKE+RZFJgrefm34/uplM/R8/si9xzqGvvwK0YMbR0=
    size: 81234567
  - url: Uplink-Room-0.3.0-mac-arm64.dmg
    sha512: ZGlmZmVyZW50Lw==
    size: 82000000
path: Uplink-Room-0.3.0-mac-arm64.zip
sha512: q1MKE+RZFJgrefm34/uplM/R8/si9xzqGvvwK0YMbR0=
releaseDate: '2026-12-11T09:30:00.123Z'
"
        );
        assert_eq!(parse(&written), Ok(feed));
        let doc = &YamlLoader::load_from_str(&written).unwrap()[0];
        assert_eq!(doc["releaseDate"].as_str(), Some("2026-12-11T09:30:00.123Z"));
    }

    /// The files each platform's feed names are the Electron app's, which the download page and an
    /// updating Electron app look for.
    #[test]
    fn feeds_and_installers_keep_the_electron_names() {
        let names = |p: Platform, c| (p.feed_name(c), p.installers("0.3.0-test.1"));
        assert_eq!(
            names(Platform::Mac, Channel::Test),
            (
                "test-mac.yml".into(),
                vec![
                    "Uplink-Room-0.3.0-test.1-mac-arm64.zip".into(),
                    "Uplink-Room-0.3.0-test.1-mac-arm64.dmg".into()
                ]
            )
        );
        assert_eq!(
            names(Platform::Windows, Channel::Latest),
            (
                "latest.yml".into(),
                vec!["Uplink-Room-Setup-0.3.0-test.1-x64.exe".into()]
            )
        );
        assert_eq!(
            names(Platform::Linux, Channel::Latest).0,
            "latest-linux.yml"
        );
    }

    #[test]
    fn a_feed_naming_a_path_is_refused() {
        let text = "version: 0.3.0\nfiles:\n  - url: ../secret\n    sha512: abc\n";
        assert!(parse(text).is_err());
    }
}
