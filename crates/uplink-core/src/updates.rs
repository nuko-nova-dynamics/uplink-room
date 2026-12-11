//! Release channels and update signatures (docs/releases.md, "Update signatures"). Shared by the
//! app, which refuses an update whose signature doesn't check out, and the release tool
//! (`crates/uplink-release`), which checks every signature it makes the same way before it
//! uploads anything, so a key the app doesn't trust is caught there.
//!
//! The format is the Electron app's (`apps/desktop/src/main/updateSignature.ts`), byte for byte:
//! installed Electron apps check the signatures of the Rust app's installers when they update into
//! it.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where each channel's feed lives (`<FEED_BASE>/<channel>/`). uplinkroom.com rewrites it to the
/// Blob store, so the store can move without breaking installed apps.
pub const FEED_BASE: &str = "https://uplinkroom.com/updates";

/// Keys the app accepts, by id. To rotate, add the new key here first and ship that
/// (docs/releases.md, "Rotating the key").
pub const UPDATE_KEYS: &[(&str, &str)] = &[
    // Created 2026-11-03. Private half: GitHub secret UPDATES_SIGNING_KEY and the release Mac's
    // login keychain.
    (
        "40fad3ee746fa476",
        "uWWs5lcYnI2RO5VqKomstq-HfvKHcQoKG-dyvE2XIuU",
    ),
];

/// A release channel: a folder of the update feed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Latest,
    Test,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Latest => "latest",
            Channel::Test => "test",
        }
    }
}

/// The channel a version belongs to: `0.3.0` is on latest, `0.3.0-test.1` on test, and any other
/// prerelease tag (`0.3.0-beta.1`) on none, so it is never published and never updates.
pub fn channel_of(version: &str) -> Option<Channel> {
    let (rest, build) = match version.split_once('+') {
        Some((rest, build)) => (rest, Some(build)),
        None => (version, None),
    };
    let (release, pre) = match rest.split_once('-') {
        Some((release, pre)) => (release, Some(pre)),
        None => (rest, None),
    };
    let numbers: Vec<&str> = release.split('.').collect();
    let numeric = |n: &&str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    if numbers.len() != 3
        || !numbers.iter().all(numeric)
        || [pre, build].into_iter().flatten().any(|p| !p.split('.').all(identifier))
    {
        return None;
    }
    match pre.map(|p| p.split('.').next().unwrap_or_default()) {
        None => Some(Channel::Latest),
        Some("test") => Some(Channel::Test),
        Some(_) => None,
    }
}

fn identifier(part: &str) -> bool {
    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The update a signature vouches for. `channel` is the feed folder it was released to.
#[derive(Clone, Copy, Debug)]
pub struct SignedUpdate<'a> {
    pub channel: &'a str,
    pub version: &'a str,
    pub file: &'a str,
    /// The file's sha512, base64, as the feed lists it.
    pub sha512: &'a str,
}

/// One line of a `.sig` file. The field order is the JSON's.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateSignature {
    pub format: String,
    pub v: u32,
    pub key: String,
    pub channel: String,
    pub version: String,
    pub file: String,
    pub sha512: String,
    pub signature: String,
}

pub const SIGNATURE_FORMAT: &str = "uplink-room-update-signature";

/// What's signed: the channel, the version, the file's name and its sha512, so a signature can't
/// be moved to another file, version or channel.
pub fn signed_message(update: &SignedUpdate) -> Vec<u8> {
    format!(
        "uplink-room-update-signature/v2\n{}\n{}\n{}\n{}\n",
        update.channel, update.version, update.file, update.sha512
    )
    .into_bytes()
}

/// A key's id: the first 8 bytes of the sha256 of its raw public key, in hex.
pub fn key_id(public_key: &[u8; 32]) -> String {
    Sha256::digest(public_key)[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A `.sig` file's text: one signature per line.
pub fn signature_file(signatures: &[UpdateSignature]) -> String {
    signatures
        .iter()
        .map(|s| format!("{}\n", serde_json::to_string(s).expect("a signature is JSON")))
        .collect()
}

/// A `.sig` file larger than this isn't read: a real one is a few hundred bytes per key
/// (`MAX_SIG_BYTES` in updateSignature.ts).
const MAX_SIG_BYTES: usize = 64 * 1024;

/// Why a `.sig` file doesn't vouch for this update, or `Ok` when one of its lines does. `keys` are
/// the trusted public keys by id (`UPDATE_KEYS`), each the raw key in base64url.
pub fn check_signature(
    text: &str,
    expected: &SignedUpdate,
    keys: &[(&str, &str)],
) -> Result<(), String> {
    if text.len() > MAX_SIG_BYTES {
        return Err("the signature file is too large".into());
    }
    // The most telling reason wins: a higher rank says more about what went wrong.
    let mut worst: Option<(u8, String)> = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (rank, reason) = match check_line(line, expected, keys) {
            Ok(()) => return Ok(()),
            Err(problem) => problem,
        };
        if worst.as_ref().is_none_or(|(r, _)| rank > *r) {
            worst = Some((rank, reason));
        }
    }
    Err(worst.map_or_else(|| "no signature published".into(), |(_, reason)| reason))
}

fn check_line(
    line: &str,
    expected: &SignedUpdate,
    keys: &[(&str, &str)],
) -> Result<(), (u8, String)> {
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|_| (0, "the signature file isn't one signature per line".to_string()))?;
    let field = |name: &str| value.get(name).and_then(serde_json::Value::as_str);
    if field("format") != Some(SIGNATURE_FORMAT)
        || value.get("v").and_then(serde_json::Value::as_u64) != Some(2)
    {
        return Err((1, "not an update signature".into()));
    }
    if field("channel") != Some(expected.channel) {
        let channel = field("channel").unwrap_or("undefined");
        return Err((3, format!("the signature is for the {channel} channel")));
    }
    if field("version") != Some(expected.version)
        || field("file") != Some(expected.file)
        || field("sha512") != Some(expected.sha512)
    {
        return Err((3, "the signature is for another file or version".into()));
    }
    let trusted = field("key").and_then(|id| keys.iter().find(|(k, _)| *k == id));
    let Some((_, public_key)) = trusted else {
        return Err((2, "signed with a key the app doesn't trust".into()));
    };
    let Some(signature) = field("signature") else {
        return Err((4, "no signature value".into()));
    };
    let mismatch = || (4, "the signature doesn't match".to_string());
    let key = URL_SAFE_NO_PAD
        .decode(public_key)
        .ok()
        .and_then(|raw| <[u8; 32]>::try_from(raw).ok())
        .and_then(|raw| VerifyingKey::from_bytes(&raw).ok())
        .ok_or_else(mismatch)?;
    let signature = STANDARD
        .decode(signature)
        .ok()
        .and_then(|raw| Signature::from_slice(&raw).ok())
        .ok_or_else(mismatch)?;
    key.verify_strict(&signed_message(expected), &signature)
        .map_err(|_| mismatch())
}
