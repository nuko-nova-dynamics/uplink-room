use rmcp::model::Tool;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Function {
    pub name: String,
    kind: String,
    #[serde(default)]
    realm: String,
    description: String,
    scope: String,
    input_schema: Value,
}

impl Function {
    pub fn exposed(&self, selection: &[String]) -> bool {
        self.realm != "run"
            && (selection.is_empty()
                || selection.iter().any(|p| {
                    p == "all"
                        || p == &self.name
                        || self
                            .name
                            .strip_prefix(p)
                            .is_some_and(|s| s.starts_with('.'))
                }))
    }

    pub fn tool_name(&self) -> String {
        self.name.replace('.', "_")
    }

    pub fn tool(&self, membership: &Value) -> Result<Tool, serde_json::Error> {
        let lacks = membership["lacksScopes"]
            .as_array()
            .is_some_and(|s| s.iter().any(|v| v.as_str() == Some(&self.scope)));
        let who = membership["addedBy"]["name"]
            .as_str()
            .filter(|s| !s.is_empty());
        let missing = match (lacks, who) {
            (true, Some(who)) => {
                format!("; your key lacks it, and {who}, who added you, can add it")
            }
            (true, None) => "; your key lacks it".into(),
            _ => String::new(),
        };
        let note = match self.realm.as_str() {
            "account" => "account: for the signed-in person, in no team".into(),
            "pair" => format!(
                "pair: in no team; an agent key needs the {} scope{missing}",
                self.scope
            ),
            _ => format!("scope: {}{missing}", self.scope),
        };
        serde_json::from_value(json!({
            "name": self.tool_name(), "description": format!("{} ({note})", self.description),
            "inputSchema": self.input_schema, "annotations":{"readOnlyHint":self.kind == "query"}
        }))
    }
}
