//! Update signatures (docs/releases.md, "Update signatures"). Every installer the release script
//! publishes gets a detached `<file>.sig` beside it, signed with the Ed25519 release key, and the
//! app installs nothing whose signature doesn't check out against a key below. The key is kept
//! apart from the feed's store, so write access to the store alone can't ship code.
//!
//! A `.sig` file holds one signature per line (JSON), one per release key, so a release can be
//! signed with an old and a new key while the key is rotated. It vouches for an update when any
//! line is a valid signature, by a key the app trusts, for this channel, version, file and sha512.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde_json::Value;

/// The keys the app trusts, by id, as `UPDATE_KEYS` in apps/desktop/src/main/updateSignature.ts
/// lists them (public halves only). To rotate, add the new key here first and ship that.
pub const UPDATE_KEYS: &[(&str, &str)] = &[
    // Created 2026-11-03. Private half: GitHub secret UPDATES_SIGNING_KEY and the release Mac's login keychain.
    ("40fad3ee746fa476", "uWWs5lcYnI2RO5VqKomstq-HfvKHcQoKG-dyvE2XIuU"),
];

/// A `.sig` file larger than this isn't read: a real one is a few hundred bytes per key.
const MAX_SIG_BYTES: usize = 64 * 1024;

/// The update a signature vouches for. `channel` is the feed folder it was released to.
pub struct Signed<'a> {
    pub channel: &'a str,
    pub version: &'a str,
    pub file: &'a str,
    /// base64, as in the feed.
    pub sha512: &'a str,
}

/// What's signed: the channel, the version, the file's name and its sha512, so a signature can't
/// be moved to another file, version or channel.
pub fn signed_message(update: &Signed) -> String {
    let Signed { channel, version, file, sha512 } = update;
    format!("uplink-room-update-signature/v2\n{channel}\n{version}\n{file}\n{sha512}\n")
}

/// Why a `.sig` file's text doesn't vouch for this update, or None when one of its lines does.
pub fn check(text: Option<&str>, expected: &Signed, keys: &[(&str, &str)]) -> Option<String> {
    let Some(text) = text else { return Some("no signature published".into()) };
    if text.len() > MAX_SIG_BYTES {
        return Some("the signature file is too large".into());
    }
    let mut worst: Option<(u8, String)> = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let Err(problem) = check_line(line, expected, keys) else { return None };
        if worst.as_ref().is_none_or(|(rank, _)| problem.0 > *rank) {
            worst = Some(problem);
        }
    }
    Some(worst.map_or_else(|| "no signature published".into(), |(_, reason)| reason))
}

/// Why one line doesn't vouch for the update, ranked: the file's reason is its most telling line's.
fn check_line(line: &str, expected: &Signed, keys: &[(&str, &str)]) -> Result<(), (u8, String)> {
    let sig: Value =
        serde_json::from_str(line).map_err(|_| (0, "the signature file isn't one signature per line".to_owned()))?;
    let field = |name: &str| sig[name].as_str();
    if field("format") != Some("uplink-room-update-signature") || sig["v"].as_u64() != Some(2) {
        return Err((1, "not an update signature".into()));
    }
    if field("channel") != Some(expected.channel) {
        let theirs = field("channel").unwrap_or("undefined");
        return Err((3, format!("the signature is for the {theirs} channel")));
    }
    if field("version") != Some(expected.version)
        || field("file") != Some(expected.file)
        || field("sha512") != Some(expected.sha512)
    {
        return Err((3, "the signature is for another file or version".into()));
    }
    let key = field("key").and_then(|id| keys.iter().find(|(known, _)| *known == id));
    let Some((_, public_key)) = key else { return Err((2, "signed with a key the app doesn't trust".into())) };
    let Some(signature) = field("signature") else { return Err((4, "no signature value".into())) };
    let matches = match (URL_SAFE_NO_PAD.decode(public_key), STANDARD.decode(signature)) {
        (Ok(raw), Ok(signature)) => {
            UnparsedPublicKey::new(&ED25519, raw).verify(signed_message(expected).as_bytes(), &signature).is_ok()
        }
        _ => false,
    };
    if matches { Ok(()) } else { Err((4, "the signature doesn't match".into())) }
}
