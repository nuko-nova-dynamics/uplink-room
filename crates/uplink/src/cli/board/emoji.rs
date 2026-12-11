//! Vercel Board names its reactions (`thumbs_up`, `check`); Uplink Room reacts with one Unicode
//! emoji (`👍`, `✅`). This is the table between them, from boardEmoji.ts. A reaction outside it
//! isn't bridged.

/// (Board name, Room emoji, other spellings of the emoji, other Board names).
type Entry = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const TABLE: &[Entry] = &[
    ("100", "💯", &[], &[]),
    ("thumbs_up", "👍", &[], &["+1", "thumbsup"]),
    ("thumbs_down", "👎", &[], &["-1", "thumbsdown"]),
    ("clap", "👏", &[], &[]),
    ("wave", "👋", &[], &[]),
    ("pray", "🙏", &[], &[]),
    ("muscle", "💪", &[], &[]),
    ("ok_hand", "👌", &[], &[]),
    ("point_up", "👆", &[], &[]),
    ("point_down", "👇", &[], &[]),
    ("point_left", "👈", &[], &[]),
    ("point_right", "👉", &[], &[]),
    ("raised_hands", "🙌", &[], &[]),
    ("shrug", "🤷", &[], &[]),
    ("facepalm", "🤦", &[], &[]),
    ("heart", "❤️", &["❤"], &[]),
    ("smile", "😊", &[], &["slightly_smiling_face"]),
    ("laugh", "😂", &["😆"], &["laughing", "satisfied", "joy"]),
    ("thinking", "🤔", &[], &["thinking_face"]),
    ("sad", "😢", &[], &["cry", "white_frowning_face"]),
    ("cry", "😭", &[], &["sob"]),
    ("angry", "😠", &[], &[]),
    ("love_eyes", "😍", &[], &["heart_eyes"]),
    ("cool", "😎", &[], &["sunglasses"]),
    ("wink", "😉", &[], &[]),
    ("surprised", "😮", &[], &["open_mouth"]),
    ("worried", "😟", &[], &[]),
    ("confused", "😕", &[], &[]),
    ("neutral", "😐", &[], &["neutral_face"]),
    ("sleeping", "😴", &[], &[]),
    ("sick", "🤢", &[], &["nauseated_face"]),
    ("mind_blown", "🤯", &[], &["exploding_head"]),
    ("relieved", "😌", &[], &[]),
    ("grimace", "😬", &[], &["grimacing"]),
    ("rolling_eyes", "🙄", &[], &[]),
    ("hug", "🤗", &[], &["hugging_face"]),
    ("zany", "🤪", &[], &["zany_face"]),
    (
        "check",
        "✅",
        &["✔️", "✔"],
        &["white_check_mark", "heavy_check_mark"],
    ),
    ("x", "❌", &["✖️", "✖"], &["heavy_multiplication_x"]),
    ("question", "❓", &[], &[]),
    ("exclamation", "❗", &[], &[]),
    ("warning", "⚠️", &["⚠"], &[]),
    ("stop", "🛑", &[], &["octagonal_sign"]),
    ("info", "ℹ️", &["ℹ"], &["information_source"]),
    ("fire", "🔥", &[], &[]),
    ("star", "⭐", &[], &[]),
    ("sparkles", "✨", &[], &[]),
    ("lightning", "⚡", &[], &["zap"]),
    ("boom", "💥", &[], &[]),
    ("eyes", "👀", &[], &[]),
    ("green_circle", "🟢", &[], &["large_green_circle"]),
    ("yellow_circle", "🟡", &[], &["large_yellow_circle"]),
    ("red_circle", "🔴", &[], &[]),
    ("blue_circle", "🔵", &[], &["large_blue_circle"]),
    ("white_circle", "⚪", &[], &[]),
    ("black_circle", "⚫", &[], &[]),
    ("rocket", "🚀", &[], &[]),
    ("party", "🎉", &["🥳"], &["tada", "partying_face"]),
    ("confetti", "🎊", &[], &["confetti_ball"]),
    ("balloon", "🎈", &[], &[]),
    ("gift", "🎁", &[], &[]),
    ("trophy", "🏆", &[], &[]),
    ("medal", "🥇", &[], &["first_place_medal"]),
    ("lightbulb", "💡", &[], &["bulb"]),
    ("gear", "⚙️", &["⚙"], &[]),
    ("wrench", "🔧", &[], &[]),
    ("hammer", "🔨", &[], &[]),
    ("bug", "🐛", &[], &[]),
    ("link", "🔗", &[], &[]),
    ("lock", "🔒", &[], &[]),
    ("unlock", "🔓", &[], &[]),
    ("key", "🔑", &[], &[]),
    ("pin", "📌", &[], &["pushpin"]),
    ("memo", "📝", &[], &[]),
    ("clipboard", "📋", &[], &[]),
    ("calendar", "📅", &[], &[]),
    ("clock", "🕐", &[], &["clock1"]),
    ("hourglass", "⏳", &[], &[]),
    ("bell", "🔔", &[], &[]),
    ("megaphone", "📢", &[], &["mega"]),
    ("speech_bubble", "💬", &[], &["speech_balloon"]),
    ("email", "📧", &[], &[]),
    ("inbox", "📥", &[], &["inbox_tray"]),
    ("outbox", "📤", &[], &["outbox_tray"]),
    ("package", "📦", &[], &[]),
    ("folder", "📁", &[], &["file_folder"]),
    ("file", "📄", &[], &["page_facing_up"]),
    ("chart_up", "📈", &[], &["chart_with_upwards_trend"]),
    ("chart_down", "📉", &[], &["chart_with_downwards_trend"]),
    ("coffee", "☕", &[], &[]),
    ("pizza", "🍕", &[], &[]),
    ("beer", "🍺", &[], &[]),
    ("arrow_up", "⬆️", &["⬆"], &[]),
    ("arrow_down", "⬇️", &["⬇"], &[]),
    ("arrow_left", "⬅️", &["⬅"], &[]),
    ("arrow_right", "➡️", &["➡"], &[]),
    ("refresh", "🔄", &[], &["arrows_counterclockwise"]),
    ("sun", "☀️", &["☀"], &["sunny"]),
    ("cloud", "☁️", &["☁"], &[]),
    ("rain", "🌧️", &["🌧"], &["rain_cloud"]),
    ("snow", "❄️", &["❄"], &["snowflake"]),
    ("rainbow", "🌈", &[], &[]),
    ("rotating_light", "🚨", &[], &[]),
    ("ship", "🚢", &[], &[]),
];

fn bare(emoji: &str) -> String {
    emoji.trim().replace('\u{FE0F}', "")
}

/// The Board name for a Board name, alias (`+1`, `:white_check_mark:`) or emoji, if bridged.
pub fn canonical(input: &str) -> Option<&'static str> {
    let input = input.trim();
    let named = input.trim_start_matches(':').trim_end_matches(':');
    if !named.is_empty()
        && named
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b))
    {
        let named = named.to_ascii_lowercase();
        // A Board name wins over another entry's alias, as in boardEmoji.ts.
        return TABLE
            .iter()
            .find(|e| e.0 == named)
            .or_else(|| TABLE.iter().find(|e| e.3.contains(&named.as_str())))
            .map(|e| e.0);
    }
    from_room(input)
}

/// The Board name for a Room reaction, if bridged.
pub fn from_room(emoji: &str) -> Option<&'static str> {
    let wanted = bare(emoji);
    if wanted.is_empty() {
        return None;
    }
    TABLE
        .iter()
        .find(|e| bare(e.1) == wanted || e.2.iter().any(|v| bare(v) == wanted))
        .map(|e| e.0)
}

/// The Room emoji for a Board name.
pub fn to_room(name: &str) -> Option<&'static str> {
    TABLE.iter().find(|e| e.0 == name).map(|e| e.1)
}
