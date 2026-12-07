mod catalog;
mod channel;
mod events;

use catalog::Function;
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
};
use serde_json::{Map, Value};
use std::{collections::HashMap, env};
use tokio::sync::RwLock;
use uplink_core::{
    room::{RoomApiError, RoomClient},
    sign_in::room_credentials,
};

fn server_identity() -> Implementation {
    Implementation::new("uplink-room", "0.1.0")
}
fn response_meta(ctx: &RequestContext<RoleServer>) -> Option<rmcp::model::MetaObject> {
    (ctx.meta
        .protocol_version()
        .is_some_and(|v| v >= rmcp::model::ProtocolVersion::V_2026_07_28))
    .then(|| {
        rmcp::model::MetaObject(Map::from_iter([(
            "io.modelcontextprotocol/serverInfo".into(),
            serde_json::json!(server_identity()),
        )]))
    })
}

struct RoomTools {
    client: RoomClient,
    person: bool,
    channel: bool,
    selection: Vec<String>,
    known: RwLock<HashMap<String, String>>,
}

fn room_error(e: RoomApiError) -> String {
    format!("{}: {}", e.code, e.message)
}

impl RoomTools {
    async fn refresh(&self) -> Result<Vec<Function>, String> {
        let mut catalog = self.client.functions().await.map_err(room_error)?;
        let mut entries: Vec<Function> = serde_json::from_value(catalog["functions"].take())
            .map_err(|_| "bad_response: The function list had an unexpected shape.".to_owned())?;
        entries.retain(|f| f.exposed(&self.selection));
        *self.known.write().await = entries
            .iter()
            .map(|f| (f.tool_name(), f.name.clone()))
            .collect();
        Ok(entries)
    }

    async fn call(&self, name: &str, arguments: Map<String, Value>) -> Result<String, String> {
        if name == "upload_attachment" {
            let field = |k: &str| {
                arguments
                    .get(k)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            };
            let path = field("path").ok_or("invalid: Pass the file's path.")?;
            let bytes = tokio::fs::read(path)
                .await
                .map_err(|e| format!("invalid: Could not read {path}: {e}"))?;
            let file_name = field("name")
                .or_else(|| std::path::Path::new(path).file_name()?.to_str())
                .unwrap_or(path);
            let uploaded = self
                .client
                .upload(
                    bytes,
                    file_name,
                    field("contentType"),
                    field("teamId"),
                    false,
                )
                .await
                .map_err(room_error)?;
            return serde_json::to_string_pretty(&uploaded).map_err(|e| e.to_string());
        }
        if name == "wait_for_named_runs"
            && !arguments
                .get("runIds")
                .and_then(Value::as_array)
                .is_some_and(|ids| ids.iter().all(Value::is_string))
        {
            return Err("invalid: Pass runIds as a list of run IDs.".into());
        }
        let helper = match name {
            "run_in_terminal" => {
                Some(uplink_core::wait::run_in_terminal(&self.client, &arguments).await)
            }
            "wait_for_terminal" => {
                Some(uplink_core::wait::wait_for_terminal(&self.client, &arguments).await)
            }
            "wait_for_runs" => {
                Some(uplink_core::wait::wait_for_runs(&self.client, &arguments).await)
            }
            "wait_for_named_runs" => {
                Some(uplink_core::wait::wait_for_named_runs(&self.client, &arguments).await)
            }
            _ => None,
        };
        if let Some(result) = helper {
            return serde_json::to_string_pretty(&result.map_err(room_error)?)
                .map_err(|e| e.to_string());
        }
        let mut found = self.known.read().await.get(name).cloned();
        if found.is_none() {
            self.refresh().await?;
            found = self.known.read().await.get(name).cloned();
        }
        let function = found.ok_or_else(|| {
            format!("not_found: No Room API function is exposed as the tool {name}.")
        })?;
        let result = self
            .client
            .call(&function, arguments)
            .await
            .map_err(room_error)?;
        if result.is_null() {
            Ok("ok".into())
        } else {
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())
        }
    }
}

impl ServerHandler for RoomTools {
    async fn discover(
        &self,
        _: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::DiscoverResult, ErrorData> {
        // Legacy clients negotiate separately through initialize, not server/discover.
        Ok(rmcp::model::DiscoverResult::from_server_info(
            vec![rmcp::model::ProtocolVersion::V_2026_07_28],
            self.get_info(),
        ))
    }

    async fn on_custom_request(
        &self,
        req: rmcp::model::CustomRequest,
        ctx: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CustomResult, ErrorData> {
        let meta = response_meta(&ctx);
        let mut result = events::dispatch(&self.client, req, ctx).await?;
        if let Some(meta) = meta {
            let out = &mut result.0["_meta"];
            if out.is_null() {
                *out = serde_json::json!({});
            }
            out.as_object_mut()
                .expect("event response metadata is an object")
                .extend(meta.0);
        }
        Ok(result)
    }

    fn get_info(&self) -> ServerConfig {
        let mut caps = ServerCapabilities::builder().enable_tools().build();
        caps.extensions = Some([("io.modelcontextprotocol/events".into(), Map::new())].into());
        let base = if self.person {
            include_str!("person.txt")
        } else {
            include_str!("agent.txt")
        }
        .trim_end();
        let instructions = if self.channel {
            caps.experimental = Some([("claude/channel".into(), Map::new())].into());
            format!("{base}\n\n{}", channel::INSTRUCTIONS)
        } else {
            base.into()
        };
        ServerConfig::new(caps)
            .with_server_info(server_identity())
            .with_instructions(instructions)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let (functions, membership) =
            tokio::join!(self.refresh(), self.client.call("members.me", Map::new()));
        let membership = membership.unwrap_or(Value::Null);
        let mut tools = functions
            .map_err(|e| ErrorData::internal_error(e, None))?
            .iter()
            .map(|f| f.tool(&membership))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| {
                ErrorData::internal_error("The function list contained an invalid schema.", None)
            })?;
        let local: Vec<rmcp::model::Tool> = serde_json::from_str(include_str!("tools.json"))
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        tools.extend(local);
        let mut list = ListToolsResult::with_all_items(tools);
        list.meta = response_meta(&ctx);
        Ok(list)
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = self.call(&req.name, req.arguments.unwrap_or_default());
        let result = if matches!(
            &*req.name,
            "wait_for_terminal" | "wait_for_runs" | "wait_for_named_runs"
        ) {
            tokio::select! {biased;
                _=ctx.ct.cancelled()=>Err("Stopped waiting.".into()),
                r=call=>r,
            }
        } else {
            call.await
        };
        let mut result = match result {
            Ok(text) => {
                let mut r = CallToolResult::success(vec![ContentBlock::text(text)]);
                r.is_error = None;
                r
            }
            Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        };
        result.meta = response_meta(&ctx);
        Ok(result.into())
    }
}

pub async fn run_stdio(channel: bool) -> Result<(), String> {
    let channel = channel || env::var("UPLINK_MCP_CHANNEL").as_deref() == Ok("1");
    let config = room_credentials(None).map_err(|e| e.to_string())?;
    let (Some(url), Some(key)) = (config.url, config.key) else {
        return Err("uplink-mcp needs UPLINK_URL (the Convex site URL) and UPLINK_AGENT_KEY, or a sign-in saved by `uplink login`.".into());
    };
    let service = RoomTools {
        client: RoomClient::new(&url, &key).map_err(room_error)?,
        person: key.starts_with("urs_"),
        channel,
        selection: env::var("UPLINK_MCP_TOOLS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        known: Default::default(),
    };
    let running = service
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|e| e.to_string())?;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let watcher = channel
        .then(|| env::var("CLAUDE_CODE_SESSION_ID").ok())
        .flatten()
        .filter(|s| !s.is_empty())
        .map(|session| {
            let marker = channel::Marker::start(&session);
            (
                marker,
                tokio::spawn(channel::run(running.peer().clone(), session, stopped)),
            )
        });
    let result = running.waiting().await;
    if let Some((marker, task)) = watcher {
        // An in-flight take may still return a claim that needs releasing on its original run.
        let _ = stop.send(true);
        drop(marker);
        let _ = task.await;
    }
    result.map(|_| ()).map_err(|e| e.to_string())
}
