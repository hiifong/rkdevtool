//! Exercise actual executable stdio and Streamable HTTP bytes without USB IO.
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rkdevtool_mcp::{serve_http, McpServer, WritePolicy};
use rkdevtool_native::NativeService;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

const WAIT: Duration = Duration::from_secs(5);
static FIXTURE_ID: AtomicU64 = AtomicU64::new(1);

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rkdevtool-mcp-protocol-{}-{nonce}-{}",
            std::process::id(),
            FIXTURE_ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn missing(&self) -> String {
        self.0.join("missing.img").to_string_lossy().into_owned()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn initialize() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-11-25","capabilities":{},
        "clientInfo":{"name":"rkdevtool-protocol-test","version":"1"}
    }})
}
fn initialized() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
}
fn call(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
}

struct StdioClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}
impl StdioClient {
    fn spawn(fixture: &Fixture) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_rkdevtool-mcp"))
            .arg("--cache-dir")
            .arg(&fixture.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }
    async fn send(&mut self, value: &Value) {
        self.stdin
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
        self.stdin.flush().await.unwrap();
    }
    async fn message(&mut self) -> Value {
        let mut line = String::new();
        assert!(
            tokio::time::timeout(WAIT, self.stdout.read_line(&mut line))
                .await
                .unwrap()
                .unwrap()
                > 0,
            "server stdout closed before its response"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("stdout is not pure JSON-RPC: {error}: {line:?}"))
    }
}

#[tokio::test]
async fn stdio_handshake_tools_errors_and_progress_are_pure_protocol() {
    let fixture = Fixture::new();
    let mut client = StdioClient::spawn(&fixture);
    client.send(&initialize()).await;
    let response = client.message().await;
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["protocolVersion"], "2025-11-25");
    client.send(&initialized()).await;
    client
        .send(&json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .await;
    let tools = client.message().await;
    assert_eq!(tools["id"], 2);
    assert!(tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "prepare_flash"));

    client
        .send(&call(
            3,
            "flash_image",
            json!({"plan_id":"not-authorized","confirmed":true}),
        ))
        .await;
    let denied = client.message().await;
    assert_eq!(denied["id"], 3);
    assert_eq!(denied["result"]["isError"], true);
    assert_eq!(
        denied["result"]["structuredContent"]["error"]["code"],
        "write_disabled"
    );

    client
        .send(&call(4, "inspect_firmware", json!({"unexpected":true})))
        .await;
    let invalid = client.message().await;
    assert_eq!(invalid["id"], 4);
    assert_eq!(invalid["error"]["code"], -32602);

    let mut inspect = call(5, "inspect_firmware", json!({"path":fixture.missing()}));
    inspect["params"]["_meta"] = json!({"progressToken":"stdio-inspection"});
    client.send(&inspect).await;
    let mut progress = Vec::new();
    loop {
        let response = client.message().await;
        if response["id"] == 5 {
            assert_eq!(response["result"]["isError"], true);
            break;
        }
        assert_eq!(response["method"], "notifications/progress");
        assert_eq!(response["params"]["progressToken"], "stdio-inspection");
        progress.push(response["params"]["progress"].as_f64().unwrap());
    }
    assert_eq!(progress, [0.0, 1.0]);
    let mut after_final = String::new();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            client.stdout.read_line(&mut after_final)
        )
        .await
        .is_err(),
        "ordinary request emitted protocol messages after its final response: {after_final}"
    );
    client.child.kill().await.unwrap();
    client.child.wait().await.unwrap();
}

struct HttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    reader: BufReader<TcpStream>,
    buffered: String,
    chunked: bool,
    remaining: Option<usize>,
}
impl HttpResponse {
    async fn chunk(&mut self) -> Option<Vec<u8>> {
        if self.chunked {
            let mut size = String::new();
            self.reader.read_line(&mut size).await.unwrap();
            let count = usize::from_str_radix(size.trim().split(';').next().unwrap(), 16).unwrap();
            if count == 0 {
                return None;
            }
            let mut bytes = vec![0; count];
            self.reader.read_exact(&mut bytes).await.unwrap();
            let mut newline = [0; 2];
            self.reader.read_exact(&mut newline).await.unwrap();
            assert_eq!(&newline, b"\r\n");
            Some(bytes)
        } else if let Some(count) = self.remaining.take() {
            if count == 0 {
                return None;
            }
            let mut bytes = vec![0; count];
            self.reader.read_exact(&mut bytes).await.unwrap();
            Some(bytes)
        } else {
            let mut bytes = vec![0; 8192];
            let count = self.reader.read(&mut bytes).await.unwrap();
            if count == 0 {
                None
            } else {
                bytes.truncate(count);
                Some(bytes)
            }
        }
    }
    async fn event(&mut self) -> Value {
        loop {
            while let Some(end) = self.buffered.find("\n\n") {
                let frame = self.buffered.drain(..end + 2).collect::<String>();
                if let Some(data) = frame.lines().find_map(|line| line.strip_prefix("data:")) {
                    // The transport may prime a resumable stream with an empty
                    // SSE data frame carrying only its ID/retry metadata.
                    if !data.trim().is_empty() {
                        return serde_json::from_str(data.trim()).unwrap();
                    }
                }
            }
            let chunk = tokio::time::timeout(WAIT, self.chunk())
                .await
                .unwrap()
                .expect("SSE stream ended before response");
            self.buffered.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    }
    async fn all_bytes(&mut self) -> Vec<u8> {
        let mut result = Vec::new();
        while let Some(bytes) = tokio::time::timeout(WAIT, self.chunk()).await.unwrap() {
            result.extend(bytes);
        }
        result
    }
    async fn rpc(&mut self) -> Value {
        if self
            .headers
            .get("content-type")
            .is_some_and(|value| value.starts_with("text/event-stream"))
        {
            self.event().await
        } else {
            serde_json::from_slice(&self.all_bytes().await).unwrap()
        }
    }
}

async fn post(
    address: std::net::SocketAddr,
    body: &Value,
    session: Option<&str>,
    origin: Option<&str>,
) -> HttpResponse {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let body = body.to_string();
    let mut request = format!("POST /mcp HTTP/1.1\r\nHost: localhost:{}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n", address.port(), body.len());
    if let Some(session) = session {
        request.push_str(&format!(
            "Mcp-Session-Id: {session}\r\nMCP-Protocol-Version: 2025-11-25\r\n"
        ));
    }
    if let Some(origin) = origin {
        request.push_str(&format!("Origin: {origin}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    tokio::time::timeout(WAIT, reader.read_line(&mut status))
        .await
        .unwrap()
        .unwrap();
    let status = status.split_whitespace().nth(1).unwrap().parse().unwrap();
    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
    }
    let chunked = headers
        .get("transfer-encoding")
        .is_some_and(|value| value == "chunked");
    let remaining = headers
        .get("content-length")
        .and_then(|value| value.parse().ok());
    HttpResponse {
        status,
        headers,
        reader,
        buffered: String::new(),
        chunked,
        remaining,
    }
}

#[tokio::test]
async fn streamable_http_delivers_progress_events_before_the_final_tool_response() {
    let fixture = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = McpServer::new(
        NativeService::new(fixture.0.clone()),
        WritePolicy::new(false, []),
    );
    let worker = tokio::spawn(serve_http(server, listener, Vec::new()));

    let mut response = post(address, &initialize(), None, None).await;
    assert_eq!(response.status, 200);
    let session = response
        .headers
        .get("mcp-session-id")
        .expect("legacy initialize must create a session")
        .clone();
    assert_eq!(response.rpc().await["id"], 1);
    let initialized = post(address, &initialized(), Some(&session), None).await;
    assert_eq!(initialized.status, 202);

    let mut request = call(6, "inspect_firmware", json!({"path":fixture.missing()}));
    request["params"]["_meta"] = json!({"progressToken":"http-inspection"});
    let mut response = post(address, &request, Some(&session), None).await;
    assert_eq!(response.status, 200);
    assert!(response.headers["content-type"].starts_with("text/event-stream"));
    let mut progress = Vec::new();
    loop {
        let event = response.event().await;
        if event["id"] == 6 {
            assert_eq!(event["result"]["isError"], true);
            break;
        }
        assert_eq!(event["method"], "notifications/progress");
        assert_eq!(event["params"]["progressToken"], "http-inspection");
        progress.push(event["params"]["progress"].as_f64().unwrap());
    }
    assert_eq!(progress, [0.0, 1.0]);
    assert!(
        !response.buffered.contains("notifications/progress"),
        "a buffered progress frame outlived its final response"
    );
    assert!(
        response.all_bytes().await.is_empty(),
        "progress cannot outlive the final result"
    );
    worker.abort();
}

#[tokio::test]
async fn http_rejects_unapproved_browser_origins_before_tool_dispatch() {
    let fixture = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = McpServer::new(
        NativeService::new(fixture.0.clone()),
        WritePolicy::new(false, []),
    );
    let worker = tokio::spawn(serve_http(server, listener, Vec::new()));
    let response = post(
        address,
        &initialize(),
        None,
        Some("https://unapproved.invalid"),
    )
    .await;
    assert_eq!(response.status, 403);
    worker.abort();
}
