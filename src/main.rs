//! PCEP — Path Computation Element Communication Protocol implementation.
//!
//! This program can run in three modes:
//!
//!   1. `pcep server`     — Start the PCEP server (PCE) + REST API
//!   2. `pcep client`     — Start the PCEP client (PCC) + REST API
//!   3. `pcep standalone` — Start both server and client + REST API (demo mode)
//!
//! In all modes the REST API is available to inspect the topology and verify
//! the PCEP session works end-to-end.

mod api;
mod client;
mod pce;
mod proto;
mod server;
mod topology;

use clap::{Parser, Subcommand};
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::client::{PcepClient, PcepClientConfig};
use crate::server::{PcepServerConfig, ServerState};
use crate::topology::create_default_topology;

#[derive(Parser)]
#[command(name = "pcep", version, about = "PCEP protocol implementation (RFC 5440)")]
struct Cli {
    /// REST API port.
    #[arg(long, default_value = "18080", global = true)]
    api_port: u16,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run as PCEP server (PCE role).
    Server {
        /// TCP port to listen for PCEP connections (default 4189).
        #[arg(long, default_value = "4189")]
        pcep_port: u16,
        /// Bind address.
        #[arg(long, default_value = "0.0.0.0")]
        bind: String,
    },
    /// Run as PCEP client (PCC role).
    Client {
        /// PCE server address.
        #[arg(long, default_value = "127.0.0.1")]
        pce_addr: String,
        /// PCE server port.
        #[arg(long, default_value = "4189")]
        pce_port: u16,
    },
    /// Run both server and client for demo purposes.
    Standalone {
        #[arg(long, default_value = "4189")]
        pcep_port: u16,
        #[arg(long, default_value = "127.0.0.1")]
        pce_addr: String,
    },
}

#[tokio::main]
async fn main() {
    // Initialize logging.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Server { pcep_port, bind } => run_server_mode(bind, pcep_port, cli.api_port).await,
        Commands::Client { pce_addr, pce_port } => {
            run_client_mode(pce_addr, pce_port, cli.api_port).await
        }
        Commands::Standalone { pcep_port, pce_addr } => {
            run_standalone_mode(pce_addr, pcep_port, cli.api_port).await
        }
    }
}

/// Run server mode: PCEP server + REST API.
async fn run_server_mode(bind: String, pcep_port: u16, api_port: u16) {
    let topology = create_default_topology();
    let server_state = ServerState::new(topology.clone());

    let api_state = api::ApiState::new(topology).with_server(server_state.clone());

    // Shutdown signal (Ctrl+C).
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let _ctrlc = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("received Ctrl+C, shutting down");
            let _ = shutdown_tx.send(());
        }
    });

    // Spawn API server.
    let (api_shutdown_tx, api_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let api_handle = tokio::spawn(api::run_api(api_state, api_port, api_shutdown_rx));

    // Run PCEP server (blocking).
    let server_config = PcepServerConfig {
        listen_addr: bind,
        listen_port: pcep_port,
        ..Default::default()
    };
    if let Err(e) = server::run_server(server_config, server_state, shutdown_rx).await {
        error!("PCEP server error: {e}");
    }

    let _ = api_shutdown_tx.send(());
    let _ = api_handle.await;
}

/// Run client mode: PCEP client + REST API.
async fn run_client_mode(pce_addr: String, pce_port: u16, api_port: u16) {
    let topology = create_default_topology();
    let client = std::sync::Arc::new(PcepClient::new(PcepClientConfig {
        pce_addr: pce_addr.clone(),
        pce_port,
        ..Default::default()
    }));

    let api_state = api::ApiState::new(topology).with_client(client.clone());

    let (client_shutdown_tx, client_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (api_shutdown_tx, api_shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    // Spawn API server.
    let api_handle = tokio::spawn(api::run_api(api_state, api_port, api_shutdown_rx));

    // Spawn client.
    let client_clone = client.clone();
    let client_handle = tokio::spawn(async move {
        if let Err(e) = client_clone.run(client_shutdown_rx).await {
            error!("PCEP client error: {e}");
        }
    });

    // Wait for Ctrl+C.
    if tokio::signal::ctrl_c().await.is_ok() {
        info!("received Ctrl+C, shutting down");
    }
    let _ = client_shutdown_tx.send(());
    let _ = api_shutdown_tx.send(());
    let _ = client_handle.await;
    let _ = api_handle.await;
}

/// Run standalone mode: PCEP server + PCEP client + REST API.
async fn run_standalone_mode(pce_addr: String, pcep_port: u16, api_port: u16) {
    let topology = create_default_topology();
    let server_state = ServerState::new(topology.clone());

    let client = std::sync::Arc::new(PcepClient::new(PcepClientConfig {
        pce_addr: pce_addr.clone(),
        pce_port: pcep_port,
        ..Default::default()
    }));

    let api_state = api::ApiState::new(topology)
        .with_server(server_state.clone())
        .with_client(client.clone());

    let (server_shutdown_tx, server_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (client_shutdown_tx, client_shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (api_shutdown_tx, api_shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    // Spawn API server.
    let api_handle = tokio::spawn(api::run_api(api_state, api_port, api_shutdown_rx));

    // Spawn PCEP server.
    let server_config = PcepServerConfig {
        listen_addr: "0.0.0.0".to_string(),
        listen_port: pcep_port,
        ..Default::default()
    };
    let server_state_clone = server_state.clone();
    let server_handle = tokio::spawn(async move {
        if let Err(e) = server::run_server(server_config, server_state_clone, server_shutdown_rx).await {
            error!("PCEP server error: {e}");
        }
    });

    // Wait a moment for the server to start before launching the client.
    tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

    // Spawn PCEP client.
    let client_clone = client.clone();
    let client_handle = tokio::spawn(async move {
        if let Err(e) = client_clone.run(client_shutdown_rx).await {
            error!("PCEP client error: {e}");
        }
    });

    // Wait for Ctrl+C.
    if tokio::signal::ctrl_c().await.is_ok() {
        info!("received Ctrl+C, shutting down");
    }
    let _ = server_shutdown_tx.send(());
    let _ = client_shutdown_tx.send(());
    let _ = api_shutdown_tx.send(());
    let _ = server_handle.await;
    let _ = client_handle.await;
    let _ = api_handle.await;
}
