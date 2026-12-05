//! MCP is an adapter over the native application service. Protocol messages never
//! enter the flashing engine and terminal output never enters MCP stdout.

mod backend;
mod server;

pub use server::{McpServer, WritePolicy};

use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::Arc;

pub async fn serve_http(
    server: McpServer,
    listener: tokio::net::TcpListener,
    allowed_origins: Vec<String>,
) -> std::io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "The MCP device server only accepts loopback listeners",
        ));
    }
    let config = StreamableHttpServerConfig::default()
        .with_allowed_origins(allowed_origins)
        .enforce_origin_validation();
    let service = StreamableHttpService::new(
        move || Ok(server.new_session()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let app = axum::Router::new().route_service("/mcp", service);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
}
