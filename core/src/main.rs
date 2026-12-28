use ermiya_core::manager::DownloadManager;
use ermiya_core::server::start_server;
use ermiya_core::mcp::run_mcp_stdio_server;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("FoxLoader Core v{}", env!("CARGO_PKG_VERSION"));
        #[cfg(feature = "test-harness")]
        println!("FoxLoader isolated test harness");
        return;
    }

    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("FoxLoader Core Download Manager Engine");
        println!("Usage: ermiya-core [OPTIONS]");
        println!();
        println!("Options:");
        println!("  --mcp        Start the Model Context Protocol (MCP) server for AI assistants (stdio)");
        println!("  --native     Start the browser Native Messaging host loop (stdio)");
        println!("  -V, --version Print version information");
        println!("  -h, --help    Print help information");
        return;
    }

    #[cfg(feature = "test-harness")]
    {
        let root = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        assert!(root.is_absolute() && root.join(".foxloader-test").is_file());
        assert_eq!(std::env::current_dir().unwrap(), root.join("work"));
        assert!(!root.join("settings.json").exists() && !root.join("database.json").exists());
        assert!(root.join(".FoxLoader/settings.json").is_file());
    }
    let manager = DownloadManager::new();

    if args.iter().any(|arg| arg == "--mcp") {
        run_mcp_stdio_server(std::sync::Arc::new(manager)).await;
        return;
    }

    if args.iter().any(|arg| arg == "--native") {
        ermiya_core::native_messaging::run_native_stdio_once(manager).await;
        return;
    }

    #[cfg(not(feature = "test-harness"))]
    ermiya_core::native_messaging::run_native_messaging_loop(
        manager.clone(),
        tokio::runtime::Handle::current(),
    );
    start_server(manager).await;
}
