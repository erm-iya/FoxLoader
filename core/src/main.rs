use ermiya_core::manager::DownloadManager;
use ermiya_core::server::start_server;
use ermiya_core::mcp::run_mcp_stdio_server;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("FoxLoader Core v1.3.0");
        return;
    }

    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("FoxLoader Core Download Manager Engine");
        println!("Usage: ermiya-core [OPTIONS]");
        println!();
        println!("Options:");
        println!("  --mcp        Start the Model Context Protocol (MCP) server for AI assistants (stdio)");
        println!("  -V, --version Print version information");
        println!("  -h, --help    Print help information");
        return;
    }

    let manager = DownloadManager::new();

    if args.iter().any(|arg| arg == "--mcp") {
        run_mcp_stdio_server(std::sync::Arc::new(manager)).await;
        return;
    }

    ermiya_core::native_messaging::run_native_messaging_loop(manager.clone());
    start_server(manager).await;
}
