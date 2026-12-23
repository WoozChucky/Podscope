//! Read-only Model Context Protocol server over stdio.
//!
//! Run with `podscope mcp-server` (or `--mcp-server`) from an MCP client.
//! The server reuses the same read-only Kubernetes and cost tools as Ask AI.

use std::io::{BufRead, Write};

use anyhow::{Context, Result};
use kube::Client;
use serde_json::{json, Value};

const PROTOCOL_VERSION: &str = "2025-03-26";

fn json_rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_rpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

/// JSON configuration for MCP clients that support the `mcpServers` stdio
/// convention. It launches this same executable in read-only server mode.
pub fn client_config_json() -> String {
    let command = std::env::current_exe()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "podscope".to_string());
    serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "podscope": {
                "command": command,
                "args": ["mcp-server"],
            }
        }
    }))
    .unwrap_or_else(|_| "{}".to_string())
}

fn tool_list() -> Value {
    let tools: Vec<Value> = crate::ai_tools::tool_specs()
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.parameters,
            })
        })
        .collect();
    json!({ "tools": tools })
}

async fn handle_request(
    client: &Client,
    discovery: &crate::discovery::DiscoveryCache,
    versions: &podscope_integrations::VersionCache,
    request: Value,
    product_version: &str,
) -> Option<Value> {
    let id = request.get("id").cloned();
    let Some(method) = request.get("method").and_then(Value::as_str) else {
        return id.map(|id| json_rpc_error(id, -32600, "Invalid Request: missing method"));
    };
    let Some(id) = id else {
        // Notifications, including notifications/initialized, have no response.
        return None;
    };
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => Some(json_rpc_result(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": "podscope",
                    "version": product_version,
                },
                "instructions": "Read-only Kubernetes and cost tools for the kubeconfig's current context. No cluster mutations are exposed.",
            }),
        )),
        "ping" => Some(json_rpc_result(id, json!({}))),
        "tools/list" => Some(json_rpc_result(id, tool_list())),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(json_rpc_error(
                    id,
                    -32602,
                    "Invalid params: missing tool name",
                ));
            };
            if !crate::ai_tools::tool_specs()
                .iter()
                .any(|tool| tool.name == name)
            {
                return Some(json_rpc_result(
                    id,
                    json!({
                        "content": [{ "type": "text", "text": format!("Error: Unknown tool \\\"{name}\\\".") }],
                        "isError": true,
                    }),
                ));
            }
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            Some(
                match crate::ai_tools::dispatch_read_only(
                    client, discovery, versions, name, &arguments,
                )
                .await
                {
                    Ok(value) => {
                        let text = if let Value::String(text) = value {
                            text
                        } else {
                            serde_json::to_string_pretty(&value)
                                .unwrap_or_else(|_| value.to_string())
                        };
                        json_rpc_result(
                            id,
                            json!({ "content": [{ "type": "text", "text": text }] }),
                        )
                    }
                    Err(error) => json_rpc_result(
                        id,
                        json!({
                            "content": [{ "type": "text", "text": format!("Error: {error:#}") }],
                            "isError": true,
                        }),
                    ),
                },
            )
        }
        _ => Some(json_rpc_error(
            id,
            -32601,
            format!("Method not found: {method}"),
        )),
    }
}

/// Start the stdio MCP transport. Protocol output goes only to stdout; startup
/// and discovery diagnostics go to stderr so they cannot corrupt the stream.
pub fn run_stdio(product_version: &str) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("creating MCP runtime")?;
    let client = runtime
        .block_on(Client::try_default())
        .context("loading the current kubeconfig context")?;
    let discovery = crate::discovery::DiscoveryCache::default();
    let versions = podscope_integrations::VersionCache::default();
    if let Err(error) =
        runtime.block_on(crate::discovery::fetch_for_connection(&client, &discovery))
    {
        eprintln!("Podscope MCP: discovery is incomplete: {error:#}");
    }

    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.context("reading MCP request")?;
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => runtime.block_on(handle_request(
                &client,
                &discovery,
                &versions,
                request,
                product_version,
            )),
            Err(error) => Some(json_rpc_error(
                Value::Null,
                -32700,
                format!("Parse error: {error}"),
            )),
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut stdout, &response).context("writing MCP response")?;
            stdout
                .write_all(b"\n")
                .context("terminating MCP response")?;
            stdout.flush().context("flushing MCP response")?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_describes_read_only_tools() {
        let response = json_rpc_result(
            json!(1),
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
            }),
        );
        assert_eq!(response["jsonrpc"], "2.0");
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(
            response["result"]["capabilities"]["tools"]["listChanged"],
            false
        );
    }

    #[test]
    fn client_config_launches_the_read_only_stdio_mode() {
        let config: Value = serde_json::from_str(&client_config_json()).unwrap();
        let server = &config["mcpServers"]["podscope"];
        assert!(server["command"]
            .as_str()
            .is_some_and(|command| !command.is_empty()));
        assert_eq!(server["args"], json!(["mcp-server"]));
    }

    #[test]
    fn tool_list_contains_only_registered_read_only_tools() {
        let response = tool_list();
        let tools = response["tools"].as_array().unwrap();
        assert!(tools.iter().any(|tool| tool["name"] == "list_resources"));
        assert!(tools.iter().any(|tool| tool["name"] == "get_resource"));
        assert!(tools.iter().any(|tool| tool["name"] == "list_crds"));
        assert!(tools.iter().all(|tool| tool["inputSchema"].is_object()));
    }

    #[tokio::test]
    async fn initialize_uses_the_host_product_version() {
        let config = kube::Config::new("http://127.0.0.1:9".parse().unwrap());
        let client = kube::Client::try_from(config).unwrap();
        let response = handle_request(
            &client,
            &crate::discovery::DiscoveryCache::default(),
            &podscope_integrations::VersionCache::default(),
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize"
            }),
            "9.8.7",
        )
        .await
        .unwrap();
        assert_eq!(response["result"]["serverInfo"]["version"], "9.8.7");
    }

    #[tokio::test]
    async fn mcp_rejects_search_and_mutation_calls() {
        let config = kube::Config::new("http://127.0.0.1:9".parse().unwrap());
        let client = kube::Client::try_from(config).unwrap();
        for name in ["internet_search", "delete_resource", "exec"] {
            let response = handle_request(
                &client,
                &crate::discovery::DiscoveryCache::default(),
                &podscope_integrations::VersionCache::default(),
                json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": {"name": name, "arguments": {"query": "test"}}
                }),
                "test-version",
            )
            .await
            .unwrap();
            assert_eq!(response["result"]["isError"], true, "{name}");
        }
    }

    #[test]
    fn unknown_method_uses_method_not_found_code() {
        let error = json_rpc_error(json!(3), -32601, "Method not found");
        assert_eq!(error["error"]["code"], -32601);
    }
}
