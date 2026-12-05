/**
 * Bidirectional emoji mapping between Vercel Board's canonical Chat SDK short names
 * (`thumbs_up`, `check`, `eyes`, ...) and Uplink Room's single-Unicode-emoji reactions
 * (`👍`, `✅`, `👀`, ...).
 *
 * Vercel Board strictly validates reaction names against `/^[a-z0-9_+-]+$/`, whereas Uplink Room
 * strictly validates reactions as a single Unicode emoji (`isSingleEmoji`).
 */

type EmojiEntry = {
  unicode: string;
  variants?: readonly string[];
  aliases?: readonly string[];
};

/** Canonical Vercel Board / Chat SDK emoji names mapped to Uplink Room Unicode characters. */
export const BOARD_EMOJI_MAP: Readonly<Record<string, EmojiEntry>> = {
  "100": { unicode: "💯" },
  thumbs_up: { unicode: "👍", aliases: ["+1", "thumbsup"] },
  thumbs_down: { unicode: "👎", aliases: ["-1", "thumbsdown"] },
  clap: { unicode: "👏" },
  wave: { unicode: "👋" },
  pray: { unicode: "🙏" },
  muscle: { unicode: "💪" },
  ok_hand: { unicode: "👌" },
  point_up: { unicode: "👆" },
  point_down: { unicode: "👇" },
  point_left: { unicode: "👈" },
  point_right: { unicode: "👉" },
  raised_hands: { unicode: "🙌" },
  shrug: { unicode: "🤷" },
  facepalm: { unicode: "🤦" },
  heart: { unicode: "❤️", variants: ["❤"] },
  smile: { unicode: "😊", aliases: ["slightly_smiling_face"] },
  laugh: { unicode: "😂", variants: ["😆"], aliases: ["laughing", "satisfied", "joy"] },
  thinking: { unicode: "🤔", aliases: ["thinking_face"] },
  sad: { unicode: "😢", aliases: ["cry", "white_frowning_face"] },
  cry: { unicode: "😭", aliases: ["sob"] },
  angry: { unicode: "😠" },
  love_eyes: { unicode: "😍", aliases: ["heart_eyes"] },
  cool: { unicode: "😎", aliases: ["sunglasses"] },
  wink: { unicode: "😉" },
  surprised: { unicode: "😮", aliases: ["open_mouth"] },
  worried: { unicode: "😟" },
  confused: { unicode: "😕" },
  neutral: { unicode: "😐", aliases: ["neutral_face"] },
  sleeping: { unicode: "😴" },
  sick: { unicode: "🤢", aliases: ["nauseated_face"] },
  mind_blown: { unicode: "🤯", aliases: ["exploding_head"] },
  relieved: { unicode: "😌" },
  grimace: { unicode: "😬", aliases: ["grimacing"] },
  rolling_eyes: { unicode: "🙄" },
  hug: { unicode: "🤗", aliases: ["hugging_face"] },
  zany: { unicode: "🤪", aliases: ["zany_face"] },
  check: { unicode: "✅", variants: ["✔️", "✔"], aliases: ["white_check_mark", "heavy_check_mark"] },
  x: { unicode: "❌", variants: ["✖️", "✖"], aliases: ["heavy_multiplication_x"] },
  question: { unicode: "❓" },
  exclamation: { unicode: "❗" },
  warning: { unicode: "⚠️", variants: ["⚠"] },
  stop: { unicode: "🛑", aliases: ["octagonal_sign"] },
  info: { unicode: "ℹ️", variants: ["ℹ"], aliases: ["information_source"] },
  fire: { unicode: "🔥" },
  star: { unicode: "⭐" },
  sparkles: { unicode: "✨" },
  lightning: { unicode: "⚡", aliases: ["zap"] },
  boom: { unicode: "💥" },
  eyes: { unicode: "👀" },
  green_circle: { unicode: "🟢", aliases: ["large_green_circle"] },
  yellow_circle: { unicode: "🟡", aliases: ["large_yellow_circle"] },
  red_circle: { unicode: "🔴" },
  blue_circle: { unicode: "🔵", aliases: ["large_blue_circle"] },
  white_circle: { unicode: "⚪" },
  black_circle: { unicode: "⚫" },
  rocket: { unicode: "🚀" },
  party: { unicode: "🎉", variants: ["🥳"], aliases: ["tada", "partying_face"] },
  confetti: { unicode: "🎊", aliases: ["confetti_ball"] },
  balloon: { unicode: "🎈" },
  gift: { unicode: "🎁" },
  trophy: { unicode: "🏆" },
  medal: { unicode: "🥇", aliases: ["first_place_medal"] },
  lightbulb: { unicode: "💡", aliases: ["bulb"] },
  gear: { unicode: "⚙️", variants: ["⚙"] },
  wrench: { unicode: "🔧" },
  hammer: { unicode: "🔨" },
  bug: { unicode: "🐛" },
  link: { unicode: "🔗" },
  lock: { unicode: "🔒" },
  unlock: { unicode: "🔓" },
  key: { unicode: "🔑" },
  pin: { unicode: "📌", aliases: ["pushpin"] },
  memo: { unicode: "📝" },
  clipboard: { unicode: "📋" },
  calendar: { unicode: "📅" },
  clock: { unicode: "🕐", aliases: ["clock1"] },
  hourglass: { unicode: "⏳" },
  bell: { unicode: "🔔" },
  megaphone: { unicode: "📢", aliases: ["mega"] },
  speech_bubble: { unicode: "💬", aliases: ["speech_balloon"] },
  email: { unicode: "📧" },
  inbox: { unicode: "📥", aliases: ["inbox_tray"] },
  outbox: { unicode: "📤", aliases: ["outbox_tray"] },
  package: { unicode: "📦" },
  folder: { unicode: "📁", aliases: ["file_folder"] },
  file: { unicode: "📄", aliases: ["page_facing_up"] },
  chart_up: { unicode: "📈", aliases: ["chart_with_upwards_trend"] },
  chart_down: { unicode: "📉", aliases: ["chart_with_downwards_trend"] },
  coffee: { unicode: "☕" },
  pizza: { unicode: "🍕" },
  beer: { unicode: "🍺" },
  arrow_up: { unicode: "⬆️", variants: ["⬆"] },
  arrow_down: { unicode: "⬇️", variants: ["⬇"] },
  arrow_left: { unicode: "⬅️", variants: ["⬅"] },
  arrow_right: { unicode: "➡️", variants: ["➡"] },
  refresh: { unicode: "🔄", aliases: ["arrows_counterclockwise"] },
  sun: { unicode: "☀️", variants: ["☀"], aliases: ["sunny"] },
  cloud: { unicode: "☁️", variants: ["☁"] },
  rain: { unicode: "🌧️", variants: ["🌧"], aliases: ["rain_cloud"] },
  snow: { unicode: "❄️", variants: ["❄"], aliases: ["snowflake"] },
  rainbow: { unicode: "🌈" },
  rotating_light: { unicode: "🚨" },
  ship: { unicode: "🚢" },
};

const stripVs16 = (s: string): string => s.replace(/\uFE0F/g, "");

const ALIAS_TO_CANONICAL = new Map<string, string>();
const CANONICAL_TO_UNICODE = new Map<string, string>();
const UNICODE_TO_CANONICAL = new Map<string, string>();

for (const [canonical, entry] of Object.entries(BOARD_EMOJI_MAP)) {
  ALIAS_TO_CANONICAL.set(canonical, canonical);
  CANONICAL_TO_UNICODE.set(canonical, entry.unicode);
  const chars = [entry.unicode, ...(entry.variants ?? [])];
  for (const ch of chars) {
    const bare = stripVs16(ch);
    if (!UNICODE_TO_CANONICAL.has(bare)) UNICODE_TO_CANONICAL.set(bare, canonical);
  }
}
for (const [canonical, entry] of Object.entries(BOARD_EMOJI_MAP)) {
  for (const alias of entry.aliases ?? []) {
    if (!ALIAS_TO_CANONICAL.has(alias)) ALIAS_TO_CANONICAL.set(alias, canonical);
  }
}

/** Normalizes a Vercel Board emoji name or alias (e.g. `+1`, `:white_check_mark:`, `👍`) to its canonical Board short name, or null if unknown. */
export function canonicalBoardEmoji(input: string): string | null {
  const trimmed = input.trim();
  if (!trimmed) return null;
  const named = /^:?([a-z0-9_+-]+):?$/i.exec(trimmed);
  if (named) {
    return ALIAS_TO_CANONICAL.get(named[1]!.toLowerCase()) ?? null;
  }
  return UNICODE_TO_CANONICAL.get(stripVs16(trimmed)) ?? null;
}

/** Converts a Vercel Board emoji short name (or alias) into a single Uplink Room Unicode emoji, or null if unmapped. */
export function boardEmojiToUnicode(name: string): string | null {
  const canonical = canonicalBoardEmoji(name);
  return canonical ? (CANONICAL_TO_UNICODE.get(canonical) ?? null) : null;
}

/** Converts an Uplink Room Unicode emoji into a canonical Vercel Board short name, or null if unmapped. */
export function unicodeToBoardEmoji(emoji: string): string | null {
  const trimmed = emoji.trim();
  if (!trimmed) return null;
  return UNICODE_TO_CANONICAL.get(stripVs16(trimmed)) ?? null;
}
