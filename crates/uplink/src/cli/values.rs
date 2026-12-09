//! Turning command-line text into the JSON values a Room API function takes.

use serde_json::{Map, Number, Value};

use super::Failure;

/// Text from the command line as the value a property's JSON Schema expects.
pub fn coerce(schema: &Value, raw: &str) -> Result<Value, String> {
    match schema["type"].as_str() {
        Some("string") => Ok(Value::String(raw.into())),
        Some("number" | "integer") => number(raw)
            .map(Value::Number)
            .ok_or_else(|| format!("expected a number, got \"{raw}\"")),
        Some("boolean") => match raw {
            "true" => Ok(Value::Bool(true)),
            "false" => Ok(Value::Bool(false)),
            _ => Err(format!("expected true or false, got \"{raw}\"")),
        },
        kind => {
            let string_enum = schema["enum"]
                .as_array()
                .is_some_and(|values| values.iter().all(Value::is_string));
            if string_enum {
                return Ok(Value::String(raw.into()));
            }
            guess(raw, matches!(kind, Some("array" | "object")))
        }
    }
}

/// JSON when the text parses as JSON, else the text itself (unless JSON is required).
pub fn guess(raw: &str, json_required: bool) -> Result<Value, String> {
    match serde_json::from_str(raw) {
        Ok(value) => Ok(value),
        Err(_) if json_required => Err(format!("expected JSON, got \"{raw}\"")),
        Err(_) => Ok(Value::String(raw.into())),
    }
}

/// A finite number, written as an integer when it is one.
pub fn number(raw: &str) -> Option<Number> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let value: f64 = text.parse().ok().filter(|v: &f64| v.is_finite())?;
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // The cast is exact: the value is a whole number below 2^53.
        #[allow(clippy::cast_possible_truncation)]
        return Some(Number::from(value as i64));
    }
    Number::from_f64(value)
}

/// `--args`, which must be a JSON object.
pub fn args_object(raw: Option<&str>) -> Result<Map<String, Value>, Failure> {
    let Some(raw) = raw else {
        return Ok(Map::new());
    };
    match serde_json::from_str(raw) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Failure::new("usage", "--args must be a JSON object.")),
    }
}

/// Reads `key=value` pairs into `args`, each value converted with its property's schema.
pub fn apply_pairs(
    args: &mut Map<String, Value>,
    pairs: &[String],
    properties: &Map<String, Value>,
) -> Result<(), Failure> {
    for pair in pairs {
        let Some((key, raw)) = pair.split_once('=').filter(|(key, _)| !key.is_empty()) else {
            return Err(Failure::new(
                "usage",
                format!(
                    "Expected key=value or a --flag, got \"{pair}\". Run the command with --help for its flags."
                ),
            ));
        };
        let value = match properties.get(key) {
            Some(schema) => coerce(schema, raw),
            None => guess(raw, false),
        }
        .map_err(|message| Failure::new("usage", format!("{key}: {message}")))?;
        args.insert(key.into(), value);
    }
    Ok(())
}

/// `teamId` → `team-id`.
pub fn kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut previous: Option<char> = None;
    for c in name.chars() {
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
        previous = Some(c);
    }
    out
}

/// The first sentence of a description, at most 140 characters, for command lists.
pub fn first_sentence(text: &str) -> String {
    let mut end = text.len();
    let mut chars = text.char_indices().peekable();
    let mut seen_any = false;
    while let Some((i, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?') && seen_any {
            let next = chars.peek().map(|&(_, n)| n);
            if next.is_none_or(char::is_whitespace) {
                end = i + c.len_utf8();
                break;
            }
        }
        seen_any = true;
    }
    let sentence = text[..end].split_whitespace().collect::<Vec<_>>().join(" ");
    if sentence.chars().count() <= 140 {
        return sentence;
    }
    let cut: String = sentence.chars().take(139).collect();
    let cut = cut
        .rfind(char::is_whitespace)
        .map_or(cut.as_str(), |at| &cut[..at]);
    format!("{cut}…")
}

/// `2026-12-09` for a time in milliseconds since 1970, in UTC.
pub fn day(ms: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let days = (ms / 86_400_000.0).floor() as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coerces_by_schema() {
        assert_eq!(
            coerce(&json!({"type": "number"}), " 12 ").unwrap(),
            json!(12)
        );
        assert_eq!(
            coerce(&json!({"type": "number"}), "1.5").unwrap(),
            json!(1.5)
        );
        assert!(coerce(&json!({"type": "number"}), "inf").is_err());
        assert!(coerce(&json!({"type": "integer"}), "").is_err());
        assert_eq!(
            coerce(&json!({"type": "string"}), "42").unwrap(),
            json!("42")
        );
        assert_eq!(
            coerce(&json!({"type": "boolean"}), "false").unwrap(),
            json!(false)
        );
        assert!(coerce(&json!({"type": "boolean"}), "yes").is_err());
        assert_eq!(
            coerce(&json!({"enum": ["a", "b"]}), "1").unwrap(),
            json!("1")
        );
        assert_eq!(
            coerce(&json!({"type": "array"}), "[1]").unwrap(),
            json!([1])
        );
        assert!(coerce(&json!({"type": "object"}), "nope").is_err());
        assert_eq!(coerce(&json!({}), "nope").unwrap(), json!("nope"));
        assert_eq!(coerce(&json!({}), "7").unwrap(), json!(7));
    }

    #[test]
    fn pairs_need_a_key() {
        let mut args = Map::new();
        let props = json!({"count": {"type": "number"}});
        let props = props.as_object().unwrap();
        apply_pairs(&mut args, &["count=3".into(), "title=a=b".into()], props).unwrap();
        assert_eq!(
            Value::Object(args.clone()),
            json!({"count": 3, "title": "a=b"})
        );
        assert!(apply_pairs(&mut args, &["=x".into()], props).is_err());
        assert!(apply_pairs(&mut args, &["count=x".into()], props).is_err());
    }

    #[test]
    fn names_and_sentences() {
        assert_eq!(kebab("teamId"), "team-id");
        assert_eq!(kebab("afterSeq2Id"), "after-seq2-id");
        assert_eq!(first_sentence("Lists tasks. Then more."), "Lists tasks.");
        assert_eq!(first_sentence("v1.2 is out"), "v1.2 is out");
        assert_eq!(first_sentence("  spaced\n out.  "), "spaced out.");
        let long = "word ".repeat(40);
        let cut = first_sentence(&long);
        assert!(cut.ends_with('…') && cut.chars().count() <= 140);
    }

    #[test]
    fn days_in_utc() {
        assert_eq!(day(0.0), "1970-01-01");
        assert_eq!(day(1_765_238_400_000.0), "2025-12-09");
        assert_eq!(day(951_782_400_000.0), "2000-02-29");
    }
}
