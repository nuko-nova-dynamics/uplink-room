//! Signing installers with the update signing keys (docs/releases.md, "Update signatures").

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::pkcs8::DecodePrivateKey as _;
use ed25519_dalek::{Signer as _, SigningKey};
use uplink_core::updates::{
    SIGNATURE_FORMAT, SignedUpdate, UpdateSignature, key_id, signed_message,
};

/// One update signing key, read from its pkcs8 DER form in base64 (as Node's
/// `crypto.generateKeyPairSync("ed25519")` exports it).
pub struct Key(SigningKey);

impl Key {
    pub fn parse(base64: &str) -> Result<Key, String> {
        let der = STANDARD
            .decode(base64)
            .map_err(|_| "an update signing key isn't base64".to_string())?;
        SigningKey::from_pkcs8_der(&der)
            .map(Key)
            .map_err(|_| "an update signing key isn't an Ed25519 pkcs8 key".to_string())
    }

    pub fn id(&self) -> String {
        key_id(self.0.verifying_key().as_bytes())
    }

    pub fn sign(&self, update: &SignedUpdate) -> UpdateSignature {
        UpdateSignature {
            format: SIGNATURE_FORMAT.into(),
            v: 2,
            key: self.id(),
            channel: update.channel.into(),
            version: update.version.into(),
            file: update.file.into(),
            sha512: update.sha512.into(),
            signature: STANDARD.encode(self.0.sign(&signed_message(update)).to_bytes()),
        }
    }
}

/// The keys in UPDATES_SIGNING_KEY: one, or two separated by a space while the key is rotated.
pub fn keys(text: &str) -> Result<Vec<Key>, String> {
    text.split(|c: char| c.is_whitespace() || c == ',')
        .filter(|k| !k.is_empty())
        .map(Key::parse)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ed25519_dalek::pkcs8::EncodePrivateKey as _;
    use uplink_core::updates::{check_signature, signature_file};

    const UPDATE: SignedUpdate = SignedUpdate {
        channel: "test",
        version: "0.3.0-test.1",
        file: "Uplink-Room-Setup-0.3.0-test.1-x64.exe",
        sha512: "q1MKE+RZFJgrefm34/uplM/R8/si9xzqGvvwK0YMbR0=",
    };

    /// A throwaway key, exported the way Node exports the real one.
    fn throwaway() -> (String, String) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let private = STANDARD.encode(key.to_pkcs8_der().unwrap().as_bytes());
        let public = URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes());
        (private, public)
    }

    /// The `.sig` line is the one apps/desktop/scripts/release.ts writes for the same key and
    /// update (`signUpdate` and `signatureFile` in src/main/updateSignature.ts, run under Node
    /// 22): the same fields in the same order, the same key id and the same signature, so an
    /// installed Electron app accepts it.
    #[test]
    fn signs_as_the_electron_release_script_does() {
        // The throwaway key's seed, as Node's `crypto` exports it (pkcs8 v1, as the real key in
        // UPDATES_SIGNING_KEY is).
        let seed = [7; 32];
        let from_node = "MC4CAQAwBQYDK2VwBCIEIAcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcH";
        let key = Key::parse(from_node).unwrap();
        assert_eq!(key.id(), Key(SigningKey::from_bytes(&seed)).id());
        assert_eq!(
            signature_file(&[key.sign(&UPDATE)]),
            concat!(
                r#"{"format":"uplink-room-update-signature","v":2,"key":"fe812c12f3ab4ce6","#,
                r#""channel":"test","version":"0.3.0-test.1","#,
                r#""file":"Uplink-Room-Setup-0.3.0-test.1-x64.exe","#,
                r#""sha512":"q1MKE+RZFJgrefm34/uplM/R8/si9xzqGvvwK0YMbR0=","#,
                r#""signature":"f0VWQiSEi2b5b5MYGcTbkujEG3EpW1y2HafVw6UAG1l2/EezO0oHcxp1pkLlg0jMudfy0LyKkNHUyQqPCkJ1Aw=="}"#,
                "\n"
            )
        );
    }

    /// A signature passes only for its own channel, version and file, and only with a trusted key;
    /// a file signed with an old and a new key passes with either.
    #[test]
    fn a_signature_vouches_only_for_its_own_update() {
        let (private, public) = throwaway();
        let key = Key::parse(&private).unwrap();
        let trusted = [(key.id(), public)];
        let trusted: Vec<(&str, &str)> = trusted
            .iter()
            .map(|(id, k)| (id.as_str(), k.as_str()))
            .collect();
        let file = signature_file(&[key.sign(&UPDATE)]);
        assert_eq!(check_signature(&file, &UPDATE, &trusted), Ok(()));

        let latest = SignedUpdate {
            channel: "latest",
            ..UPDATE
        };
        assert_eq!(
            check_signature(&file, &latest, &trusted),
            Err("the signature is for the test channel".into())
        );
        let other = SignedUpdate {
            sha512: "c29tZXRoaW5nIGVsc2U=",
            ..UPDATE
        };
        assert_eq!(
            check_signature(&file, &other, &trusted),
            Err("the signature is for another file or version".into())
        );
        assert_eq!(
            check_signature(&file, &UPDATE, uplink_core::updates::UPDATE_KEYS),
            Err("signed with a key the app doesn't trust".into())
        );

        let old = SigningKey::from_bytes(&[9; 32]);
        let old = Key::parse(&STANDARD.encode(old.to_pkcs8_der().unwrap().as_bytes())).unwrap();
        let both = signature_file(&[old.sign(&UPDATE), key.sign(&UPDATE)]);
        assert_eq!(check_signature(&both, &UPDATE, &trusted), Ok(()));
    }
}
