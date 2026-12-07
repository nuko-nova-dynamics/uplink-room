use super::*;
use rmcp::model::{CustomNotification, CustomRequest, CustomResult, ErrorCode, ServerNotification};
use serde_json::json;
use uplink_core::events::{self, EventError};

pub(super) async fn dispatch(
    client: &RoomClient,
    req: CustomRequest,
    ctx: RequestContext<RoleServer>,
) -> Result<CustomResult, ErrorData> {
    let params = req.params.unwrap_or(json!({}));
    let out: Result<Value, EventError> = match req.method.as_str() {
        "events/list" => Ok(json!({"resultType":"complete","events":events::descriptors()})),
        "events/poll" => events::poll(client, &params).await,
        "events/stream" => {
            let ctx = &ctx;
            let complete = || json!({"resultType":"complete","_meta":{"io.modelcontextprotocol/subscriptionId":ctx.id}});
            let sink = |kind,
                        mut params: Value|
             -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(), EventError>> + Send + '_>,
            > {
                Box::pin(async move {
                    params["_meta"] = json!({"io.modelcontextprotocol/subscriptionId":ctx.id});
                    let n = CustomNotification::new(
                        format!("notifications/events/{kind}"),
                        Some(params),
                    );
                    ctx.peer
                        .send_notification(ServerNotification::CustomNotification(n))
                        .await
                        .map_err(|e| EventError::new(-32603, e.to_string(), None))
                })
            };
            tokio::select! {biased; _=ctx.ct.cancelled()=>Ok(complete()), r=events::stream(client,&params,&sink)=>r.map(|_|complete())}
        }
        "events/subscribe" | "events/unsubscribe" => Err(EventError::new(
            -32026,
            "Webhook delivery is not supported on local stdio uplink-mcp; use events/stream (push) or events/poll, or connect to the remote /mcp endpoint for webhooks.",
            Some(json!({"feature":"deliveryMode","value":"webhook"})),
        )),
        _ => Err(EventError::new(-32601, req.method, None)),
    };
    out.map(CustomResult)
        .map_err(|e| ErrorData::new(ErrorCode(e.code), e.message, e.data))
}
