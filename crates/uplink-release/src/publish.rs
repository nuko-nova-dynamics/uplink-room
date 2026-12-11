//! Publishes a packaged build to its update channel (docs/releases.md, "Cut a release").
//!
//! It reads the feeds in the folder, checks that each is for the app's version and that every file
//! it lists is there with that hash, signs every installer with every update signing key and checks
//! each signature the way the app will, then uploads the installers and their signatures, and the
//! feeds last, so an app never reads a feed whose files aren't there yet. It finishes by reading the
//! feeds back through https://uplinkroom.com/updates/<channel>/, the address apps use.
//!
//! A file with the version in its name never changes once published: the same bytes are skipped,
//! other bytes stop the release until the version is bumped. Only the feeds are replaced, and never
//! by an older version, unless `--rollback` says so.

use std::io::Read as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::blocking::Client;
use sha2::{Digest, Sha512};
use uplink_core::updates::{
    Channel, FEED_BASE, SignedUpdate, UPDATE_KEYS, channel_of, check_signature, signature_file,
};

use crate::blob::{BlobError, Put, Store};
use crate::feed::{self, Feed};
use crate::sign::{self, Key};

/// The update store's public host; a token for another store is refused.
const STORE_HOST: &str = "4slsl7bmrg2qn9i3.public.blob.vercel-storage.com";

pub struct Options {
    pub tag: Option<String>,
    pub dry_run: bool,
    pub rollback: bool,
}

/// The channel a release of `version` goes to, refusing a version on no channel and a tag that
/// isn't `v<version>`.
pub fn channel_for(version: &str, tag: Option<&str>) -> Result<Channel, String> {
    if let Some(tag) = tag
        && tag != format!("v{version}")
    {
        return Err(format!(
            "the tag {tag} doesn't match the app's version {version} (crates/uplink-app)."
        ));
    }
    channel_of(version).ok_or_else(|| feed::no_channel(version))
}

pub fn run(dist: &Path, version: &str, options: &Options) -> Result<(), String> {
    let channel = channel_for(version, options.tag.as_deref())?;
    let channel_name = channel.as_str();
    // `<channel>.yml`, `<channel>-mac.yml`, `<channel>-linux.yml`: what electron-builder names them.
    let feed_pattern = |name: &str| {
        let part = |p: &str| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        };
        name.strip_prefix(channel_name)
            .and_then(|rest| rest.strip_suffix(".yml"))
            .is_some_and(|rest| {
                rest.is_empty() || rest.strip_prefix('-').is_some_and(|r| r.split('-').all(part))
            })
    };
    let entries = std::fs::read_dir(dist)
        .map_err(|e| format!("couldn't read {} ({e}). Package the app first.", dist.display()))?;
    let mut feed_names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| feed_pattern(name))
        .collect();
    feed_names.sort();
    if feed_names.is_empty() {
        return Err(format!(
            "no {channel_name}*.yml in {}. Write the feed with `uplink-release feed` first.",
            dist.display()
        ));
    }

    // Every feed is for this version, and every file it lists is there with that hash.
    let mut feeds: Vec<(String, Feed)> = Vec::new();
    for name in &feed_names {
        let text = std::fs::read_to_string(dist.join(name))
            .map_err(|e| format!("couldn't read {name}: {e}"))?;
        let feed = feed::parse(&text).map_err(|e| format!("{name}: {e}"))?;
        if feed.version != version {
            return Err(format!(
                "{name} is for {}, but the app is {version}. Package again.",
                feed.version
            ));
        }
        for file in &feed.files {
            let path = dist.join(&file.url);
            if !path.exists() {
                return Err(format!("{name} lists {}, which isn't in {}.", file.url, dist.display()));
            }
            if feed::sha512_of(&path)? != file.sha512 {
                return Err(format!("{} doesn't match its hash in {name}.", file.url));
            }
        }
        feeds.push((name.clone(), feed));
    }
    let installers: Vec<&feed::FeedFile> = feeds.iter().flat_map(|(_, f)| &f.files).collect();
    println!(
        "Version {version}, channel {channel_name}: {} installers, their signatures and {} feed{} ({}).",
        installers.len(),
        feeds.len(),
        if feeds.len() == 1 { "" } else { "s" },
        feed_names.join(", ")
    );
    if options.dry_run {
        for file in &installers {
            println!("  would upload {} and {}.sig", file.url, file.url);
        }
        for name in &feed_names {
            println!("  would upload {name} last");
        }
        return Ok(());
    }

    // Sign every installer with every key, and check each signature the way the app will, so a key
    // the app doesn't trust is caught before anything uploads.
    let keys = signing_keys()?;
    let mut uploads = Vec::new();
    for file in &installers {
        let update = SignedUpdate {
            channel: channel_name,
            version,
            file: &file.url,
            sha512: &file.sha512,
        };
        let signatures: Vec<_> = keys.iter().map(|key| key.sign(&update)).collect();
        for signature in &signatures {
            check_signature(&signature_file(std::slice::from_ref(signature)), &update, UPDATE_KEYS)
                .map_err(|problem| {
                    format!(
                        "the signature for {} by key {} wouldn't pass in the app ({problem}). Is the right key in use?",
                        file.url, signature.key
                    )
                })?;
        }
        let sig = format!("{}.sig", file.url);
        std::fs::write(dist.join(&sig), signature_file(&signatures))
            .map_err(|e| format!("couldn't write {sig}: {e}"))?;
        uploads.push(file.url.clone());
        uploads.push(sig);
    }
    let ids: Vec<String> = keys.iter().map(Key::id).collect();
    let unused: Vec<&str> = UPDATE_KEYS
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !ids.iter().any(|i| i == id))
        .collect();
    println!(
        "Signed {} installers with {} {}.{}",
        installers.len(),
        if ids.len() == 1 { "key" } else { "keys" },
        ids.join(", "),
        if unused.is_empty() {
            String::new()
        } else {
            format!(" (Not signed with {}, which the app also trusts.)", unused.join(", "))
        }
    );

    let token = ["BLOB_READ_WRITE_TOKEN", "UPDATES_BLOB_READ_WRITE_TOKEN"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|t| !t.trim().is_empty()))
        .ok_or("set UPDATES_BLOB_READ_WRITE_TOKEN (the uplink-room-updates store's read-write token).")?;
    // Uploads and downloads of installers can take longer than any default timeout.
    let http = Client::builder()
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())?;
    let store = Store::new(http.clone(), token);
    let release = Release {
        store,
        http,
        channel: channel_name,
        version,
        rollback: options.rollback,
    };

    // A rerun of an older tag, or two tags released at once, mustn't put an older version back in a
    // feed. Checked before anything uploads, and again as each feed is written, which succeeds only
    // if the feed is still the one read.
    for (name, _) in &feeds {
        release.stored_feed(name)?;
    }
    for name in &uploads {
        release.publish_once(dist, name)?;
    }
    // Feeds last, cached for a minute (the shortest Blob allows), since each release replaces them.
    for (name, _) in &feeds {
        let etag = release.stored_feed(name)?;
        let put = Put {
            overwrite: true,
            max_age: Some(60),
            if_match: etag.as_deref(),
        };
        match release.store.put(&release.pathname(name), &dist.join(name), &put) {
            Ok(stored) => check_host(&stored.url)?,
            Err(BlobError::PreconditionFailed) => {
                return Err(format!(
                    "{name} changed while this release ran (another release?). Run it again."
                ));
            }
            Err(error) => return Err(format!("uploading {name}: {error}")),
        }
        println!("Uploaded {name}.");
    }
    for (name, feed) in &feeds {
        release.check_served_feed(name, feed)?;
    }
    for (_, feed) in &feeds {
        release.check_ranges(feed)?;
    }
    println!("Ranged and whole downloads both answer correctly through uplinkroom.com.");
    Ok(())
}

/// The update signing keys: UPDATES_SIGNING_KEY, or on a Mac the login keychain item the
/// release Mac keeps them in. A release isn't published unsigned.
fn signing_keys() -> Result<Vec<Key>, String> {
    if let Ok(text) = std::env::var("UPDATES_SIGNING_KEY")
        && !text.trim().is_empty()
    {
        return sign::keys(&text);
    }
    if cfg!(target_os = "macos") {
        let read = std::process::Command::new("security")
            .args(["find-generic-password", "-a", "uplink-room-updates"])
            .args(["-s", "Uplink Room update signing key", "-w"])
            .output()
            .map_err(|e| format!("couldn't run security to read the signing key: {e}"))?;
        let text = String::from_utf8_lossy(&read.stdout);
        if read.status.success() && !text.trim().is_empty() {
            println!("Signing with the keys in the login keychain (\"Uplink Room update signing key\").");
            return sign::keys(&text);
        }
    }
    Err("set UPDATES_SIGNING_KEY, or on a Mac keep the key in the login keychain as \"Uplink Room update signing key\" (docs/releases.md). Releases aren't published unsigned.".into())
}

fn check_host(url: &str) -> Result<(), String> {
    let host = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    if host == STORE_HOST {
        Ok(())
    } else {
        Err(format!(
            "the token belongs to another store ({host}), not uplink-room-updates."
        ))
    }
}

struct Release<'a> {
    store: Store,
    http: Client,
    channel: &'a str,
    version: &'a str,
    rollback: bool,
}

impl Release<'_> {
    fn pathname(&self, name: &str) -> String {
        format!("updates/{}/{name}", self.channel)
    }

    /// The ETag of the feed now stored as `name`, or None when there's none. Fails when it
    /// already serves a newer version, unless this is a rollback.
    fn stored_feed(&self, name: &str) -> Result<Option<String>, String> {
        let Some(stored) = self
            .store
            .head(&self.pathname(name))
            .map_err(|e| format!("looking up the stored {name}: {e}"))?
        else {
            return Ok(None);
        };
        let response = self
            .http
            .get(fresh(&stored.url))
            .send()
            .map_err(|e| format!("reading the stored {name}: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("reading the stored {name} answered {}.", response.status()));
        }
        let text = response
            .text()
            .map_err(|e| format!("reading the stored {name}: {e}"))?;
        if let Ok(served) = feed::parse(&text)
            && compare_versions(&served.version, self.version).is_gt()
            && !self.rollback
        {
            return Err(format!(
                "{name} already serves {}, newer than {}. Run with --rollback to go back on purpose.",
                served.version, self.version
            ));
        }
        Ok(Some(stored.etag))
    }

    /// Publishes a file whose name carries the version, once: skipped when the store already has
    /// these bytes, refused when it has other bytes, and read back after a new upload.
    fn publish_once(&self, dist: &Path, name: &str) -> Result<(), String> {
        let path = dist.join(name);
        let local = feed::sha512_of(&path)?;
        let pathname = self.pathname(name);
        let lookup = |what: &str| {
            self.store
                .head(&pathname)
                .map_err(|e| format!("{what} {name}: {e}"))
        };
        if let Some(existing) = lookup("looking up")? {
            if self.stored_sha512(&existing.url, None)? == Some(local) {
                println!("Already published with the same bytes: {name}.");
                return Ok(());
            }
            return Err(format!(
                "{name} is already published with different bytes. Published files never change: bump the version and package again."
            ));
        }
        let put = Put {
            overwrite: false,
            max_age: None,
            if_match: None,
        };
        // A long upload can be cut off (v0.2.2's Linux publish died after two files). Try again
        // (release.ts: 4 tries, 5 seconds more each time), and if a cut-off try in fact stored the
        // file, take it when its bytes match.
        let mut attempt = 1;
        let url = loop {
            match self.store.put(&pathname, &path, &put) {
                Ok(stored) => break stored.url,
                Err(error) => {
                    if let Some(stored) = lookup("looking up")? {
                        break stored.url;
                    }
                    if attempt >= 4 {
                        return Err(format!("uploading {name}: {error}"));
                    }
                    println!("Uploading {name} failed ({error}); trying again ({} of 4).", attempt + 1);
                    std::thread::sleep(Duration::from_secs(5 * attempt));
                    attempt += 1;
                }
            }
        };
        check_host(&url)?;
        let stored = self.stored_sha512(&url, Some((name, &local)))?;
        if stored.as_deref() != Some(local.as_str()) {
            return Err(format!(
                "{name} reads back with sha512 {}, not {local}.",
                stored.unwrap_or_else(|| "nothing".into())
            ));
        }
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or_default();
        println!(
            "Uploaded {name} ({} MB), read back and checked.",
            size.div_ceil(1024 * 1024)
        );
        Ok(())
    }

    /// The sha512 of the bytes the store serves at `url`, or None when it serves none. Interrupted
    /// reads are tried again; only a fresh upload (`expected`) also waits for the store to show it
    /// and for the right bytes (apps/desktop/scripts/releaseReadback.ts).
    fn stored_sha512(
        &self,
        url: &str,
        expected: Option<(&str, &str)>,
    ) -> Result<Option<String>, String> {
        let mut failures = 0;
        let mut missing = 0;
        loop {
            let stored = match self.read_sha512(url) {
                Ok(stored) => stored,
                Err(Read::Final(message)) => return Err(message),
                Err(Read::Interrupted(error)) => {
                    failures += 1;
                    if failures >= 4 {
                        return Err(format!("reading {url} back: {error}"));
                    }
                    println!("Reading {url} back failed ({error}); trying again ({} of 4).", failures + 1);
                    std::thread::sleep(Duration::from_secs(5 * failures));
                    continue;
                }
            };
            let Some((name, sha512)) = expected else {
                return Ok(stored);
            };
            match stored {
                Some(stored) if stored == sha512 => return Ok(Some(stored)),
                // A new path can still answer 404 from the CDN while the upload becomes visible.
                None => {
                    missing += 1;
                    if missing > 8 {
                        return Ok(None);
                    }
                    println!("{name} doesn't read back yet; checking again in 15 seconds ({missing} of 8).");
                    std::thread::sleep(Duration::from_secs(15));
                }
                Some(stored) => {
                    // Interrupted reads and wrong bodies share one budget.
                    failures += 1;
                    if failures >= 4 {
                        return Ok(Some(stored));
                    }
                    println!(
                        "{name} reads back with sha512 {stored}, not {sha512}; checking again ({} of 4).",
                        failures + 1
                    );
                    std::thread::sleep(Duration::from_secs(5 * failures));
                }
            }
        }
    }

    fn read_sha512(&self, url: &str) -> Result<Option<String>, Read> {
        let mut response = self
            .http
            .get(fresh(url))
            .send()
            .map_err(|e| Read::Interrupted(e.to_string()))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(Read::Final(format!("downloading {url} answered {}.", response.status())));
        }
        let mut hash = Sha512::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            let read = response
                .read(&mut buffer)
                .map_err(|e| Read::Interrupted(e.to_string()))?;
            if read == 0 {
                return Ok(Some(STANDARD.encode(hash.finalize())));
            }
            hash.update(&buffer[..read]);
        }
    }

    /// Reads a feed back the way installed apps do and checks every hash in it against the bytes
    /// uploaded. The CDN can hold an older feed for up to a minute, so this waits for it.
    fn check_served_feed(&self, name: &str, feed: &Feed) -> Result<(), String> {
        let url = format!("{FEED_BASE}/{}/{name}", self.channel);
        let mut problem = String::new();
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(10));
            }
            let served = match self.http.get(fresh(&url)).send() {
                Ok(response) if response.status().is_success() => {
                    response.text().ok().and_then(|t| feed::parse(&t).ok())
                }
                Ok(response) => {
                    problem = format!("answered {}", response.status());
                    continue;
                }
                Err(error) => {
                    problem = format!("failed ({error})");
                    continue;
                }
            };
            let Some(served) = served else {
                problem = "isn't a feed".into();
                continue;
            };
            let wrong: Vec<&str> = feed
                .files
                .iter()
                .filter(|f| {
                    served
                        .files
                        .iter()
                        .find(|s| s.url == f.url)
                        .map(|s| &s.sha512)
                        != Some(&f.sha512)
                })
                .map(|f| f.url.as_str())
                .collect();
            problem = if served.version != self.version {
                format!("serves version {}", served.version)
            } else if !wrong.is_empty() {
                format!("has other hashes for {}", wrong.join(", "))
            } else {
                String::new()
            };
            if problem.is_empty() {
                println!("{url} serves {}, with the hashes of the uploaded files.", self.version);
                return Ok(());
            }
        }
        Err(format!("{url} {problem}, after waiting 90 seconds for the CDN."))
    }

    /// Differential updates ask for byte ranges, and full downloads for whole files, at the same
    /// address. A cache in front of the store that kept a 206 under the plain address would serve a
    /// few KB to every later full download (apps/site/vercel.json turns that caching off), so this
    /// checks both answers, for up to 90 seconds while a fresh file travels through the CDN.
    fn check_ranges(&self, feed: &Feed) -> Result<(), String> {
        let Some(file) = feed.files.first() else {
            return Ok(());
        };
        let Some(size) = file.size else {
            return Ok(());
        };
        let url = format!("{FEED_BASE}/{}/{}", self.channel, file.url);
        let mut problem = String::new();
        for attempt in 0..7 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(15));
            }
            let ranged = self.http.get(&url).header("range", "bytes=0-1023").send();
            let whole = self.http.get(&url).send();
            let (Ok(ranged), Ok(whole)) = (ranged, whole) else {
                problem = "couldn't be downloaded".into();
                continue;
            };
            let total = ranged
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit_once('/'))
                .and_then(|(_, total)| total.parse::<u64>().ok());
            // A file still on its way through the CDN can come back streamed, without a length
            // (v0.2.0's Linux publish), so the range answer's total stands in for it.
            let length = whole.content_length().or(total);
            if ranged.status() == 206
                && whole.status() == 200
                && length == Some(size)
                && total == Some(size)
            {
                return Ok(());
            }
            problem = format!(
                "answers a range with {} (of {total:?} bytes) and a plain request with {} ({length:?} bytes), expected {size} bytes",
                ranged.status(),
                whole.status()
            );
        }
        Err(format!(
            "{url} {problem}, after waiting 90 seconds for the CDN. A cache in front of the store is serving the wrong response."
        ))
    }
}

enum Read {
    Interrupted(String),
    Final(String),
}

/// The address with a query no cache has seen, so the answer is the store's own.
fn fresh(url: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}release-check={now}")
}

/// Orders release versions (`0.3.0`, `0.3.0-test.4`, `0.3.0+build.1`). Build metadata doesn't
/// order versions, and a prerelease comes before its release.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |v: &str| {
        let core = v.split('+').next().unwrap_or_default();
        let (main, pre) = match core.split_once('-') {
            Some((main, pre)) => (main, Some(pre)),
            None => (core, None),
        };
        let main: Vec<u64> = main.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        // A prerelease is ordered by the number it ends with (test.2 before test.10).
        let pre = pre.map(|p| {
            let digits = p.len() - p.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            p[p.len() - digits..].parse::<u64>().unwrap_or(0)
        });
        (main, pre)
    };
    let (main_a, pre_a) = parts(a);
    let (main_b, pre_b) = parts(b);
    main_a.cmp(&main_b).then(match (pre_a, pre_b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(x), Some(y)) => x.cmp(&y),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_goes_only_to_its_versions_channel_under_its_own_tag() {
        assert_eq!(channel_for("0.3.0", Some("v0.3.0")), Ok(Channel::Latest));
        assert_eq!(channel_for("0.3.0-test.2", None), Ok(Channel::Test));
        assert!(channel_for("0.3.0-beta.1", Some("v0.3.0-beta.1")).is_err());
        assert!(channel_for("0.3.0", Some("v0.3.1")).is_err());
    }

    #[test]
    fn a_feed_never_goes_back_to_an_older_version() {
        let newer = |a, b| compare_versions(a, b).is_gt();
        assert!(newer("0.3.0", "0.2.33"));
        assert!(newer("0.3.0", "0.3.0-test.9"));
        assert!(newer("0.3.0-test.10", "0.3.0-test.9"));
        assert!(!newer("0.3.0+build.2", "0.3.0"));
    }
}
