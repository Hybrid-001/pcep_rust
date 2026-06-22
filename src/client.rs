//! PCEP Client — acts as PCC (Path Computation Client).
//!
//! Connects to a PCE server, performs the Open handshake, then can send
//! PCReq messages and collect PCRep replies.

use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{interval, Duration};
use tracing::{debug, error, info, warn};

use crate::proto::*;

/// Configuration for a PCEP client.
#[derive(Clone)]
pub struct PcepClientConfig {
    pub pce_addr: String,
    pub pce_port: u16,
    pub keepalive: u8,
    pub dead_timer: u8,
    pub local_session_id: u32,
}

impl Default for PcepClientConfig {
    fn default() -> Self {
        Self {
            pce_addr: "127.0.0.1".to_string(),
            pce_port: 4189,
            keepalive: 30,
            dead_timer: 120,
            local_session_id: 100,
        }
    }
}

/// The result of a path computation request sent by this client.
#[derive(Debug, Clone, Serialize)]
pub struct PathResult {
    pub request_id: u32,
    pub src: String,
    pub dst: String,
    pub success: bool,
    /// Ordered list of hop addresses (only if success).
    pub hops: Vec<String>,
    pub total_metric: u32,
    pub bandwidth: Option<f32>,
    pub error: Option<String>,
}

/// Shared state for the client — accessible by REST API.
#[derive(Clone)]
pub struct ClientState {
    /// Pending requests awaiting a PCRep reply.
    pub pending: Arc<Mutex<HashMap<u32, oneshot::Sender<PathResult>>>>,
    /// Completed path results (history).
    pub results: Arc<Mutex<Vec<PathResult>>>,
    /// Connection status.
    pub status: Arc<Mutex<String>>,
    /// Next request-ID to use.
    pub next_request_id: Arc<Mutex<u32>>,
}

impl ClientState {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            results: Arc::new(Mutex::new(Vec::new())),
            status: Arc::new(Mutex::new("DISCONNECTED".to_string())),
            next_request_id: Arc::new(Mutex::new(1)),
        }
    }

    pub fn list_results(&self) -> Vec<PathResult> {
        self.results.lock().clone()
    }

    pub fn get_status(&self) -> String {
        self.status.lock().clone()
    }

    pub fn allocate_request_id(&self) -> u32 {
        let mut id = self.next_request_id.lock();
        let v = *id;
        *id += 1;
        v
    }
}

/// Handle to a running PCEP client — allows sending path requests.
#[derive(Clone)]
pub struct PcepClient {
    pub state: ClientState,
    pub config: PcepClientConfig,
    req_tx: Arc<Mutex<Option<mpsc::Sender<ClientCommand>>>>,
}

enum ClientCommand {
    SendRequest {
        src: Ipv4Addr,
        dst: Ipv4Addr,
        bandwidth: Option<f32>,
        reply: oneshot::Sender<PathResult>,
    },
}

impl PcepClient {
    pub fn new(config: PcepClientConfig) -> Self {
        Self {
            state: ClientState::new(),
            config,
            req_tx: Arc::new(Mutex::new(None)),
        }
    }

    /// Connect to the PCE and run the client loop. Returns when the
    /// connection is lost or a shutdown is requested.
    pub async fn run(&self, shutdown_rx: oneshot::Receiver<()>) -> std::io::Result<()> {
        let addr = format!("{}:{}", self.config.pce_addr, self.config.pce_port);
        info!("PCC connecting to PCE at {addr}");
        *self.state.status.lock() = format!("CONNECTING to {addr}");

        let mut stream = match TcpStream::connect(&addr).await {
            Ok(s) => s,
            Err(e) => {
                *self.state.status.lock() = format!("CONNECT FAILED: {e}");
                error!("PCC connect failed: {e}");
                return Err(e);
            }
        };

        // --- Open handshake ---
        // Wait for PCE's Open.
        let msg = read_message(&mut stream).await?;
        match &msg {
            PcepMessage::Open { open } => {
                info!(
                    "PCC received Open from PCE: ka={} dt={} sid={}",
                    open.keepalive, open.dead_timer, open.session_id
                );
            }
            _ => {
                *self.state.status.lock() = "HANDSHAKE FAILED".to_string();
                warn!("PCC expected Open from PCE, got {:?}", msg);
                return Ok(());
            }
        }

        // Send our Open.
        let open = OpenObject::new(
            self.config.keepalive,
            self.config.dead_timer,
            self.config.local_session_id,
        );
        write_message(&mut stream, &PcepMessage::Open { open }).await?;
        debug!("PCC sent Open");

        // Send Keepalive to complete handshake.
        write_message(&mut stream, &PcepMessage::Keepalive).await?;
        debug!("PCC sent Keepalive (session established)");
        *self.state.status.lock() = "ESTABLISHED".to_string();

        // Set up command channel.
        let (tx, mut rx) = mpsc::channel::<ClientCommand>(64);
        *self.req_tx.lock() = Some(tx);

        // Keepalive timer.
        let ka_secs = self.config.keepalive.max(1) as u64;
        let mut ka_timer = interval(Duration::from_secs(ka_secs));
        ka_timer.tick().await; // skip immediate

        tokio::pin!(shutdown_rx);

        loop {
            tokio::select! {
                _ = &mut shutdown_rx => {
                    info!("PCC shutting down");
                    let _ = write_message(&mut stream, &PcepMessage::Close).await;
                    break;
                }
                cmd = rx.recv() => {
                    match cmd {
                        Some(ClientCommand::SendRequest { src, dst, bandwidth, reply }) => {
                            let req_id = self.state.allocate_request_id();
                            self.state.pending.lock().insert(req_id, reply);
                            let msg = PcepMessage::PcReq {
                                request_id: req_id,
                                priority: 7,
                                src,
                                dst,
                                bandwidth,
                            };
                            if write_message(&mut stream, &msg).await.is_err() {
                                // If write fails, notify pending request.
                                if let Some(tx) = self.state.pending.lock().remove(&req_id) {
                                    let _ = tx.send(PathResult {
                                        request_id: req_id,
                                        src: src.to_string(),
                                        dst: dst.to_string(),
                                        success: false,
                                        hops: vec![],
                                        total_metric: 0,
                                        bandwidth,
                                        error: Some("connection lost".to_string()),
                                    });
                                }
                                break;
                            }
                            debug!("PCC sent PCReq req_id={req_id}");
                        }
                        Some(ClientCommand::Shutdown) => {
                            let _ = write_message(&mut stream, &PcepMessage::Close).await;
                            break;
                        }
                        None => break,
                    }
                }
                _ = ka_timer.tick() => {
                    if write_message(&mut stream, &PcepMessage::Keepalive).await.is_err() {
                        warn!("PCC keepalive write failed");
                        break;
                    }
                    debug!("PCC sent keepalive");
                }
                msg_result = read_message(&mut stream) => {
                    match msg_result {
                        Ok(msg) => {
                            self.handle_message(&msg).await;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                            info!("PCC: PCE disconnected");
                            break;
                        }
                        Err(e) => {
                            warn!("PCC read error: {e}");
                            break;
                        }
                    }
                }
            }
        }

        *self.state.status.lock() = "DISCONNECTED".to_string();
        *self.req_tx.lock() = None;
        // Fail all pending requests.
        let pending: Vec<(u32, oneshot::Sender<PathResult>)> = {
            let mut p = self.state.pending.lock();
            p.drain().collect()
        };
        for (req_id, tx) in pending {
            let _ = tx.send(PathResult {
                request_id: req_id,
                src: "".to_string(),
                dst: "".to_string(),
                success: false,
                hops: vec![],
                total_metric: 0,
                bandwidth: None,
                error: Some("connection lost".to_string()),
            });
        }
        Ok(())
    }

    async fn handle_message(&self, msg: &PcepMessage) {
        match msg {
            PcepMessage::Keepalive => {
                debug!("PCC received keepalive");
            }
            PcepMessage::PcRep { request_id, ero } => {
                debug!("PCC received PCRep req_id={request_id}");
                let result = if let Some(ero) = ero {
                    let hops: Vec<String> = ero.hops.iter().map(|h| h.addr.to_string()).collect();
                    PathResult {
                        request_id: *request_id,
                        src: hops.first().cloned().unwrap_or_default(),
                        dst: hops.last().cloned().unwrap_or_default(),
                        success: true,
                        hops,
                        total_metric: 0, // PCEP PCRep doesn't carry metric in our simplified impl
                        bandwidth: None,
                        error: None,
                    }
                } else {
                    PathResult {
                        request_id: *request_id,
                        src: "".to_string(),
                        dst: "".to_string(),
                        success: false,
                        hops: vec![],
                        total_metric: 0,
                        bandwidth: None,
                        error: Some("no path found".to_string()),
                    }
                };

                // Notify the caller.
                if let Some(tx) = self.state.pending.lock().remove(request_id) {
                    let _ = tx.send(result.clone());
                }
                self.state.results.lock().push(result);
            }
            PcepMessage::Error { error } => {
                warn!("PCC received PCErr: type={} value={}", error.error_type, error.error_value);
            }
            PcepMessage::Close => {
                info!("PCC received Close from PCE");
            }
            _ => {
                debug!("PCC received unhandled: {:?}", msg);
            }
        }
    }

    /// Send a path computation request to the PCE. Returns the result
    /// when the PCE replies (or when the connection is lost).
    pub async fn request_path(
        &self,
        src: Ipv4Addr,
        dst: Ipv4Addr,
        bandwidth: Option<f32>,
    ) -> Result<PathResult, String> {
        let tx = self.req_tx.lock().clone().ok_or("client not connected")?;
        let (reply_tx, reply_rx) = oneshot::channel();
        tx.send(ClientCommand::SendRequest {
            src,
            dst,
            bandwidth,
            reply: reply_tx,
        })
        .await
        .map_err(|_| "client command channel closed")?;
        reply_rx.await.map_err(|_| "no reply received".to_string())
    }
}
