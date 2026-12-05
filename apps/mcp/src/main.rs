use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use rkdevtool_mcp::{serve_http, McpServer, WritePolicy};
use rkdevtool_native::NativeService;
use rmcp::ServiceExt;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Transport {
    Stdio,
    StreamableHttp,
}

#[derive(Debug, Parser)]
#[command(
    name = "rkdevtool-mcp",
    version,
    about = "Streaming Rockchip MCP tools"
)]
struct Args {
    #[arg(long, value_enum, default_value = "stdio")]
    transport: Transport,
    /// Streamable HTTP listen address. Local loopback addresses only.
    #[arg(long, default_value = "127.0.0.1:8765")]
    listen: SocketAddr,
    #[arg(long)]
    cache_dir: Option<PathBuf>,
    /// Permit mutating tools. Each call must also explicitly confirm its scope.
    #[arg(long)]
    allow_write: bool,
    /// Limit all device tools to these exact IDs. Repeat to permit several boards.
    #[arg(long = "device")]
    devices: Vec<String>,
    /// Browser origins allowed to access the HTTP endpoint. Repeat as needed.
    #[arg(long = "allowed-origin")]
    allowed_origins: Vec<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let cache = args
        .cache_dir
        .or_else(|| dirs::cache_dir().map(|p| p.join("rkdevtool")))
        .ok_or("Cannot resolve cache directory; specify --cache-dir")?;
    let server = McpServer::new(
        NativeService::new(cache),
        WritePolicy::new(args.allow_write, args.devices),
    );
    match args.transport {
        Transport::Stdio => {
            server
                .serve(rmcp::transport::stdio())
                .await?
                .waiting()
                .await?;
        }
        Transport::StreamableHttp => {
            if !args.listen.ip().is_loopback() {
                return Err("This local-device server requires a loopback listen address".into());
            }
            let listener = tokio::net::TcpListener::bind(args.listen).await?;
            eprintln!(
                "RKDevTool MCP listening on http://{}/mcp",
                listener.local_addr()?
            );
            serve_http(server, listener, args.allowed_origins).await?;
        }
    }
    Ok(())
}
