//! Who is signed in, as far as the shell needs it: the teams they're in.

use uplink_core::room::RoomClient;
use uplink_core::sign_in::room_credentials;

/// The room URL a desktop build ships with, as the `uplink` CLI takes it.
const BUILT_IN_URL: Option<&str> = option_env!("UPLINK_BUILT_IN_URL");

/// The names of the teams the person on this computer's sign-in is in (`people.me`).
pub async fn teams() -> Result<Vec<String>, String> {
    let credentials = room_credentials(BUILT_IN_URL).map_err(|e| e.to_string())?;
    let (Some(url), Some(key)) = (credentials.url, credentials.key) else {
        return Err("Not signed in. Run `uplink login` to sign in as yourself.".into());
    };
    let client = RoomClient::new(&url, &key).map_err(|e| e.to_string())?;
    let me = client
        .call("people.me", Default::default())
        .await
        .map_err(|e| e.to_string())?;
    Ok(me["teams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|team| team["name"].as_str().map(str::to_owned))
        .collect())
}
