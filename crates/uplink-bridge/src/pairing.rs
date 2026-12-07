use convex::{ConvexClient, FunctionResult, Value};
use serde_json::{Map, Value as Json};
use std::{collections::BTreeMap, error::Error};

pub async fn exchange(url: &str, code: &str) -> Result<Map<String, Json>, Box<dyn Error>> {
    let platform = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        os => os,
    };
    let args = BTreeMap::from([
        ("acceptsRefusals".into(), true.into()),
        ("code".into(), code.to_owned().into()),
        (
            "hostname".into(),
            gethostname::gethostname()
                .to_string_lossy()
                .into_owned()
                .into(),
        ),
        ("os".into(), platform.to_owned().into()),
    ]);
    let result = ConvexClient::new(url)
        .await?
        .mutation("bridge:pair", args)
        .await?;
    let fields = match result {
        FunctionResult::Value(Value::Object(fields)) => fields,
        FunctionResult::ErrorMessage(msg) => return Err(msg.into()),
        FunctionResult::ConvexError(e) => {
            if let Value::Object(data) = &e.data
                && let Some(Value::String(msg)) = data.get("message")
            {
                return Err(msg.clone().into());
            }
            return Err(e.message.into());
        }
        _ => return Err("Invalid machine pairing response.".into()),
    };
    if fields.get("thrown") == Some(&Value::Boolean(true))
        && let Some(Value::Object(refusal)) = fields.get("refused")
        && let (Some(Value::String(_)), Some(Value::String(message))) =
            (refusal.get("code"), refusal.get("message"))
    {
        return Err(message.clone().into());
    }
    let mut identity = Map::new();
    for name in ["token", "machineId", "teamId"] {
        let Some(Value::String(value)) = fields.get(name) else {
            return Err("Invalid machine pairing response.".into());
        };
        identity.insert(name.into(), Json::String(value.clone()));
    }
    for name in ["belongsTo", "linkedBy"] {
        match fields.get(name) {
            Some(Value::String(value)) => {
                identity.insert(name.into(), Json::String(value.clone()));
            }
            Some(Value::Null) if name == "belongsTo" => {
                identity.insert(name.into(), Json::Null);
            }
            None => {}
            _ => return Err("Invalid machine pairing response.".into()),
        }
    }
    Ok(identity)
}
