//! Protocol round trip: a real MCP client drives the real server.
//!
//! Unit tests can call the tool functions directly, but they cannot catch
//! the failures that actually break agents: a tool that fails to register, a
//! schema that does not match the arguments the SDK deserializes, an error
//! that arrives as an opaque protocol rejection instead of a readable
//! payload, or a price that silently becomes a float in transit.
//!
//! So this suite speaks the wire protocol over an in-memory duplex — the
//! same JSON-RPC a stdio or HTTP transport would carry.

use std::sync::Arc;

use ecom_mcp::testing::FakeCatalog;
use ecom_mcp::{AgentCatalogPort, AgentProduct, AgentVariant, CommerceServer};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult};
use rmcp::service::{RoleClient, RunningService};

/// Stand up a connected client/server pair over an in-memory duplex.
async fn pair(
    catalog: Arc<dyn AgentCatalogPort>,
) -> (RunningService<RoleClient, ()>, tokio::task::JoinHandle<()>) {
    let (server_side, client_side) = tokio::io::duplex(64 * 1024);
    let handle = tokio::spawn(async move {
        let server = CommerceServer::new_read_only(catalog)
            .serve(server_side)
            .await
            .expect("server starts");
        server
            .waiting()
            .await
            .expect("server runs until client drops");
    });
    let client = ().serve(client_side).await.expect("client initializes");
    (client, handle)
}

/// Build a `call_tool` request from JSON arguments.
fn call(name: &str, arguments: serde_json::Value) -> CallToolRequestParams {
    let map: rmcp::model::JsonObject =
        serde_json::from_value(arguments).expect("arguments must be a JSON object");
    CallToolRequestParams::new(name.to_string()).with_arguments(map)
}

/// Unwrap the completed result.
///
/// Our tools never request client input or materialize a task, so anything
/// other than `Complete` is a genuine protocol bug and must fail loudly.
fn complete(response: &CallToolResponse) -> &CallToolResult {
    match response {
        CallToolResponse::Complete(result) => result,
        other => panic!("expected a completed tool call, got {other:?}"),
    }
}

/// The structured body of a tool response.
fn body(response: &CallToolResponse) -> serde_json::Value {
    complete(response)
        .structured_content
        .clone()
        .expect("structured content must be present")
}

#[tokio::test]
async fn client_sees_all_four_pinned_tools_with_schemas() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(6))).await;

    let listed = client.list_tools(None).await.expect("tools/list succeeds");
    let mut names: Vec<&str> = listed.tools.iter().map(|t| t.name.as_ref()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "checkout_with_allowance",
            "get_product",
            "search_products",
            "suggest"
        ]
    );

    // Every tool must carry a description, or agents skip it.
    for tool in &listed.tools {
        let description = tool.description.as_deref().unwrap_or_default();
        assert!(!description.is_empty(), "{} has no description", tool.name);
    }

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn instructions_teach_the_constraints_an_agent_must_know() {
    // `get_info` is exactly what `initialize` returns, so assert on it
    // directly rather than depending on the client retaining it.
    let server = CommerceServer::new_read_only(Arc::new(FakeCatalog::with_products(1)));
    let info = rmcp::ServerHandler::get_info(&server);
    let instructions = info.instructions.unwrap_or_default();
    assert!(instructions.contains("The catalog tools are read-only"));
    assert!(instructions.contains("checkout_with_allowance"));
    assert!(instructions.contains("decimal STRINGS"));
    assert!(instructions.contains("truncated"));
    assert!(instructions.contains("payment_refused"));
    assert!(instructions.contains("product_not_found"));
}

#[tokio::test]
async fn a_search_call_returns_structured_content_over_the_wire() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(6))).await;

    let response = client
        .call_tool_once(call(
            "search_products",
            serde_json::json!({
                "query": "protein",
                "limit": 2
            }),
        ))
        .await
        .expect("call_tool succeeds");

    assert_eq!(complete(&response).is_error, Some(false));
    let body = body(&response);
    assert_eq!(body["count"], 2);
    assert_eq!(body["products"].as_array().unwrap().len(), 2);
    assert_eq!(body["truncated"], false);

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn an_unknown_slug_arrives_as_a_tool_error_not_a_transport_failure() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(2))).await;

    // The distinction this protects: a transport-level Err makes most clients
    // abort the turn. A tool-level error is readable and recoverable.
    let response = client
        .call_tool_once(call(
            "get_product",
            serde_json::json!({ "slug": "does-not-exist" }),
        ))
        .await
        .expect("a missing product must not fail at the transport layer");

    assert_eq!(complete(&response).is_error, Some(true));
    let body = body(&response);
    assert_eq!(body["error"], "product_not_found");
    assert!(
        body["message"].as_str().unwrap().contains("does-not-exist"),
        "the agent needs to see which slug failed"
    );

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn a_dead_backend_surfaces_as_catalog_unavailable() {
    let (client, handle) = pair(Arc::new(FakeCatalog::failing())).await;

    let response = client
        .call_tool_once(call(
            "search_products",
            serde_json::json!({ "query": "protein" }),
        ))
        .await
        .expect("a dead backend is a tool error, not a protocol fault");

    assert_eq!(body(&response)["error"], "catalog_unavailable");

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn malformed_arguments_never_produce_a_successful_empty_result() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(2))).await;

    // `slug` is required; omitting it must be an error, and the error must
    // carry text the caller can act on.
    match client
        .call_tool_once(call("get_product", serde_json::json!({})))
        .await
    {
        Ok(response) => {
            assert_eq!(complete(&response).is_error, Some(true));
            let text = complete(&response)
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                .collect::<String>();
            assert!(!text.is_empty(), "an error must explain itself");
        }
        Err(err) => assert!(!err.to_string().is_empty()),
    }

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn an_unknown_tool_name_is_refused() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(1))).await;

    // The surface is read-only and finite; anything outside it must fail.
    // Rejecting at the routing layer is also correct, hence the two arms.
    if let Ok(response) = client
        .call_tool_once(call("delete_everything", serde_json::json!({ "id": "1" })))
        .await
    {
        assert_eq!(complete(&response).is_error, Some(true));
    }

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn prices_arrive_as_strings_end_to_end() {
    let catalog = FakeCatalog::from_products(vec![AgentProduct {
        slug: "whey-isolate-1kg".into(),
        name: "Whey Isolate 1kg".into(),
        category: Some("Protein".into()),
        price_from: Some("0.10".into()),
        compare_at_price: None,
        image_url: None,
        rating: None,
        review_count: 0,
        variants: vec![AgentVariant {
            name: "1kg".into(),
            price: "0.10".into(),
        }],
    }]);

    let (client, handle) = pair(Arc::new(catalog)).await;

    let response = client
        .call_tool_once(call(
            "get_product",
            serde_json::json!({ "slug": "whey-isolate-1kg" }),
        ))
        .await
        .expect("call succeeds");

    let body = body(&response);
    // A float round trip would turn "0.10" into 0.1 or worse. The wire form
    // must stay a string so the agent parses a decimal, not a binary float.
    assert_eq!(body["product"]["price_from"], "0.10");
    assert!(
        body["product"]["price_from"].is_string(),
        "prices must not be JSON numbers"
    );
    assert_eq!(body["product"]["variants"][0]["price"], "0.10");

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn large_decimal_prices_survive_the_wire_unmangled() {
    let catalog = FakeCatalog::from_products(vec![AgentProduct {
        slug: "wholesale-bulk".into(),
        name: "Wholesale Bulk".into(),
        category: Some("Protein".into()),
        price_from: Some("12345678901234567890.123456789".into()),
        compare_at_price: None,
        image_url: None,
        rating: None,
        review_count: 0,
        variants: Vec::new(),
    }]);

    let (client, handle) = pair(Arc::new(catalog)).await;

    let response = client
        .call_tool_once(call(
            "get_product",
            serde_json::json!({ "slug": "wholesale-bulk" }),
        ))
        .await
        .expect("call succeeds");

    assert_eq!(
        body(&response)["product"]["price_from"],
        "12345678901234567890.123456789",
        "the engine's Decimal rule (never f64) must survive to the agent"
    );

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn absent_optional_fields_are_omitted_not_nulled() {
    let catalog = FakeCatalog::from_products(vec![AgentProduct {
        slug: "bare".into(),
        name: "Bare Product".into(),
        category: None,
        price_from: None,
        compare_at_price: None,
        image_url: None,
        rating: None,
        review_count: 0,
        variants: Vec::new(),
    }]);

    let (client, handle) = pair(Arc::new(catalog)).await;

    let response = client
        .call_tool_once(call("get_product", serde_json::json!({ "slug": "bare" })))
        .await
        .expect("call succeeds");

    let body = body(&response);
    let product = &body["product"];
    assert!(
        product.get("price_from").is_none(),
        "unknown price must be absent, not null: agents read null as 'free'"
    );
    assert!(product.get("rating").is_none());
    // Present fields are still there.
    assert_eq!(product["review_count"], 0);

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn suggest_round_trips() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(4))).await;

    let response = client
        .call_tool_once(call(
            "suggest",
            serde_json::json!({ "query": "whe", "limit": 2 }),
        ))
        .await
        .expect("call succeeds");

    let body = body(&response);
    assert_eq!(body["count"], 2);
    assert!(body["suggestions"][0].is_string());

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn concurrent_tool_calls_are_all_answered() {
    let (client, handle) = pair(Arc::new(FakeCatalog::with_products(12))).await;

    // Send every request first, then await them together: a server that only
    // answers one-at-a-time would still pass a sequential test.
    let mut pending = Vec::new();
    for i in 0..8 {
        let params = call(
            "search_products",
            serde_json::json!({ "query": format!("item-{i}"), "limit": 1 }),
        );
        pending.push(client.call_tool_once(params));
    }
    let responses = futures::future::join_all(pending).await;

    for response in responses {
        let response = response.expect("every concurrent call is answered");
        assert_eq!(complete(&response).is_error, Some(false));
    }

    drop(client);
    let _ = handle.await;
}
