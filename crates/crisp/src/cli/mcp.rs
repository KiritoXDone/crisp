//! Newline-delimited JSON-RPC over stdio. No local platform or storage access.
use crisp_ipc::{self as ipc, McpCapability as Cap, Message};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

pub fn change(action: &str, cap: &str) -> io::Result<()> {
    let capability = match cap {
        "capture" => Cap::ScreenCapture,
        "history" => Cap::ClipboardHistory,
        "ocr" => Cap::Ocr,
        _ => return Err(io::Error::other("expected capture, history or ocr")),
    };
    super::run(if action == "grant" {
        Message::McpGrantRequest(capability)
    } else {
        Message::McpRevokeRequest(capability)
    })
}

fn list() -> Value {
    let tool = |name, description, properties: Value, required: Value| {
        json!({
            "name":name,"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
        })
    };
    json!({"tools":[
        tool("crisp_status","Return agent and lease counters.",json!({}),json!([])),
        tool("crisp_capture","Open a live selection overlay for user confirmation.",json!({"mode":{"type":"string","enum":["region","monitor","all"]}}),json!([])),
        tool("crisp_history_search","Search local history previews and OCR matches.",json!({
            "query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":ipc::MAX_HITS},
            "substring":{"type":"boolean"},"favorites":{"type":"boolean"}
        }),json!(["query"])),
        tool("crisp_ocr","Recognize text, barcodes, sensitive fields and tables in a local PNG.",json!({"path":{"type":"string","description":"Absolute path to a PNG"}}),json!(["path"]))
    ]})
}

type RpcResult = Result<Value, (i32, String)>;

fn tool(params: &Value) -> RpcResult {
    let invalid = || (-32602, "Invalid params".into());
    let method = params["name"].as_str().ok_or_else(invalid)?;
    let capability = match method {
        "crisp_status" => Cap::Status,
        "crisp_capture" => Cap::ScreenCapture,
        "crisp_history_search" => Cap::ClipboardHistory,
        "crisp_ocr" => Cap::Ocr,
        _ => return Err(invalid()),
    };
    let argument = params.get("arguments").map(Value::to_string);
    let call = ipc::McpCallDto {
        capability,
        method: method.to_owned(),
        argument,
    };
    match super::call(Message::McpCall(call)) {
        Ok(Message::McpCallResult(result)) => {
            let structured: Value = serde_json::from_str(&result.json_body)
                .map_err(|_| (-32603, "Invalid agent response".into()))?;
            Ok(
                json!({"content":[{"type":"text","text":result.json_body}],"structuredContent":structured,"isError":!result.ok}),
            )
        }
        Ok(Message::Error(code)) => Err((
            match code {
                ipc::ErrorCode::PermissionDenied => -32001,
                ipc::ErrorCode::InvalidRequest => -32602,
                _ => -32000,
            },
            format!("{code:?}"),
        )),
        _ => Err((-32603, "Agent unavailable".into())),
    }
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn rpc(line: &[u8]) -> Option<Value> {
    let Ok(request) = serde_json::from_slice::<Value>(line) else {
        return Some(error(Value::Null, -32700, "Parse error"));
    };
    let id = request.get("id");
    if request["jsonrpc"] != "2.0"
        || !request["method"].is_string()
        || id.is_some_and(|v| !v.is_null() && !v.is_number() && !v.is_string())
    {
        return Some(error(Value::Null, -32600, "Invalid Request"));
    }
    // Notifications never invoke a tool or produce a response.
    let id = id?.clone();
    let params = &request["params"];
    let result = match request["method"].as_str()? {
        "initialize" => {
            let version = params["protocolVersion"]
                .as_str()
                .filter(|v| {
                    matches!(
                        *v,
                        "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                    )
                })
                .unwrap_or("2025-06-18");
            Ok(
                json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"crisp","version":env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(list()),
        "tools/call" => tool(params),
        _ => Err((-32601, "Method not found".into())),
    };
    Some(match result {
        Ok(value) => json!({"jsonrpc":"2.0","id":id,"result":value}),
        Err((code, message)) => error(id, code, &message),
    })
}

pub fn serve() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = Vec::new();
    let mut received = false;
    loop {
        line.clear();
        if input
            .by_ref()
            .take(ipc::MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            // Preserve the legacy no-input permission probe.
            return if received {
                Ok(())
            } else {
                super::run(Message::Mcp)
            };
        }
        received = true;
        let response = if line.len() > ipc::MAX_FRAME {
            if !line.ends_with(b"\n") {
                input.skip_until(b'\n')?;
            }
            Some(error(Value::Null, -32600, "Request too large"))
        } else {
            rpc(&line)
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}
