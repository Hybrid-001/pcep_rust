//! PCEP Server — acts as PCE (Path Computation Element).
//!
//! Listens on a TCP port (default 4189 per RFC 5440). For each PCC that
//! connects, it performs the PCEP session setup (Open handshake + Keepalive),
//! then waits for PCReq messages, computes paths using the topology, and
//! replies with PCRep (ERO) or PCErr.

use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{interval, Duration};
use tracing::{debug, error, info, warn};

use crate::pce::{compute_path, ComputedPath};
use crate::proto::*;
use crate::topology::Topology;

/// Configuration for the PCEP server.
#[derive(Clone)]
pub struct PcepServerConfig {
    pub listen_addr: String,
    pub listen_port: u16,
    pub keepalive: u8,
    pub dead_timer: u8,
}

impl Default for PcepServerConfig {
    fn default() -> Self {
        Self {
            listen_addr: "0.0.0.0".to_string(),
            listen_port: 4189,
            keepalive: 30,
            dead_timer: 120,
        }
    }
}

/// Per-session state.
#[derive(Debug, Serialize, Clone)]
pub struct SessionInfo {
    pub peer_addr: String,
    pub session_id: u32,
    pub state: String,
    pub requests_received: u64,
    pub requests_succeeded: u64,
    pub requests_failed: u64,
}

/// Shared server state — accessible by the REST API for introspection.
#[derive(Clone)]
pub struct ServerState {
    pub topology: Topology,
    pub sessions: Arc<Mutex<HashMap<u32, SessionInfo>>>,
    pub computed_paths: Arc<Mutex<Vec<ComputedPath>>>,
    pub is_running: Arc<Mutex<bool>>,
}

impl ServerState {
    pub fn new(topology: Topology) -> Self {
        Self {
            topology,
            sessions: Arc::new(Mutex::new(HashMap::new())),
            computed_paths: Arc::new(Mutex::new(Vec::new())),
            is_running: Arc::new(Mutex::new(false)),
        }
    }

    pub fn list_sessions(&self) -> Vec<SessionInfo> {
        self.sessions.lock().values().cloned().collect()
    }

    pub fn list_computed_paths(&self) -> Vec<ComputedPath> {
        self.computed_paths.lock().clone()
    }
}

/// Run the PCEP server until the provided shutdown signal fires.
pub async fn run_server(
    config: PcepServerConfig,
    state: ServerState,
    shutdown: tokio::sync::oneshot::Receiver<()>,
) -> std::io::Result<()> {
    let listener = TcpListener::bind(format!("{}:{}", config.listen_addr, config.listen_port)).await?;
    info!(
        "PCEP server listening on {}:{}",
        config.listen_addr, config.listen_port
    );
    *state.is_running.lock() = true;

    let mut next_session_id: u32 = 1;

    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            accept_result = listener.accept() => {
                match accept_result {
                    Ok((stream, peer)) => {
                        let session_id = next_session_id;
                        next_session_id += 1;
                        let st = state.clone();
                        let cfg = config.clone();
                        tokio::spawn(async move {
                            if let Err(e) = handle_session(stream, session_id, peer, st, cfg).await {
                                error!("session {} error: {e}", session_id);
                            }
                        });
                    }
                    Err(e) => {
                        error!("accept error: {e}");
                    }
                }
            }
            _ = &mut shutdown => {
                info!("PCEP server shutting down");
                *state.is_running.lock() = false;
                break;
            }
        }
    }

    Ok(())
}

/// Handle a single PCC session.
async fn handle_session(
    stream: TcpStream,
    session_id: u32,
    peer: std::net::SocketAddr,
    state: ServerState,
    config: PcepServerConfig,
) -> std::io::Result<()> {
    let peer_ip = peer.ip().to_string();
    info!("session {session_id}: PCC connected from {peer_ip}");

    state.sessions.lock().insert(
        session_id,
        SessionInfo {
            peer_addr: peer_ip.clone(),
            session_id,
            state: "OPEN_SENT".to_string(),
            requests_received: 0,
            requests_succeeded: 0,
            requests_failed: 0,
        },
    );

    let mut stream = stream;

    // --- PCEP Open handshake (RFC 5440 §6.3) ---
    // Server sends Open first.
    let open_obj = OpenObject::new(config.keepalive, config.dead_timer, session_id);
    write_message(&mut stream, &PcepMessage::Open { open: open_obj }).await?;
    debug!("session {session_id}: sent Open");

    // Wait for PCC's Open.
    let msg = read_message(&mut stream).await?;
    match &msg {
        PcepMessage::Open { open } => {
            debug!(
                "session {session_id}: received Open (ka={}, dt={}, sid={})",
                open.keepalive, open.dead_timer, open.session_id
            );
        }
        _ => {
            warn!("session {session_id}: expected Open, got {:?}", msg);
            return Ok(());
        }
    }

    // Send Keepalive to complete the handshake.
    write_message(&mut stream, &PcepMessage::Keepalive).await?;
    debug!("session {session_id}: sent Keepalive (session established)");

    {
        let mut sessions = state.sessions.lock();
        if let Some(s) = sessions.get_mut(&session_id) {
            s.state = "ESTABLISHED".to_string();
        }
    }

    // --- Session main loop ---
    // Spawn keepalive timer.
    let (ka_tx, mut ka_rx) = tokio::sync::mpsc::channel::<()>(1);
    let ka_interval = config.keepalive.max(1) as u64;
    let ka_handle = tokio::spawn(async move {
        let mut timer = interval(Duration::from_secs(ka_interval));
        timer.tick().await; // skip first immediate tick
        loop {
            timer.tick().await;
            if ka_tx.send(()).await.is_err() {
                break;
            }
        }
    });

    loop {
        tokio::select! {
            // Keepalive timer fired.
            _ = ka_rx.recv() => {
                if write_message(&mut stream, &PcepMessage::Keepalive).await.is_err() {
                    debug!("session {session_id}: failed to send keepalive");
                    break;
                }
                debug!("session {session_id}: sent keepalive");
            }
            // Incoming message from PCC.
            msg_result = read_message(&mut stream) => {
                match msg_result {
                    Ok(msg) => {
                        debug!("session {session_id}: received {:?}", msg);
                        if !handle_message(&mut stream, session_id, &msg, &state).await? {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                        info!("session {session_id}: PCC disconnected");
                        break;
                    }
                    Err(e) => {
                        warn!("session {session_id}: read error: {e}");
                        break;
                    }
                }
            }
        }
    }

    ka_handle.abort();
    {
        let mut sessions = state.sessions.lock();
        if let Some(s) = sessions.get_mut(&session_id) {
            s.state = "CLOSED".to_string();
        }
    }
    info!("session {session_id}: closed");
    Ok(())
}

/// Handle a single received message. Returns Ok(false) if the session should close.
async fn handle_message(
    stream: &mut TcpStream,
    session_id: u32,
    msg: &PcepMessage,
    state: &ServerState,
) -> std::io::Result<bool> {
    match msg {
        PcepMessage::Keepalive => {
            // Just a keepalive, no action needed.
            Ok(true)
        }
        PcepMessage::Close => {
            info!("session {session_id}: received Close");
            Ok(false)
        }
        PcepMessage::PcReq { request_id, priority: _, src, dst, bandwidth } => {
            debug!(
                "session {session_id}: PCReq req_id={request_id} src={src} dst={dst} bw={bandwidth:?}"
            );
            {
                let mut sessions = state.sessions.lock();
                if let Some(s) = sessions.get_mut(&session_id) {
                    s.requests_received += 1;
                }
            }

            // Compute path.
            match compute_path(&state.topology, *src, *dst, *bandwidth, *request_id) {
                Ok(path) => {
                    info!(
                        "session {session_id}: path computed req_id={request_id} hops={} metric={}",
                        path.hops.len(),
                        path.total_metric
                    );
                    let ero = path.to_ero();
                    let reply = PcepMessage::PcRep {
                        request_id: *request_id,
                        ero: Some(ero),
                    };
                    write_message(stream, &reply).await?;

                    state.computed_paths.lock().push(path);
                    let mut sessions = state.sessions.lock();
                    if let Some(s) = sessions.get_mut(&session_id) {
                        s.requests_succeeded += 1;
                    }
                }
                Err(reason) => {
                    warn!(
                        "session {session_id}: path computation failed req_id={request_id}: {reason}"
                    );
                    // Reply with NO-PATH (empty ERO).
                    let reply = PcepMessage::PcRep {
                        request_id: *request_id,
                        ero: None,
                    };
                    write_message(stream, &reply).await?;

                    let mut sessions = state.sessions.lock();
                    if let Some(s) = sessions.get_mut(&session_id) {
                        s.requests_failed += 1;
                    }
                }
            }
            Ok(true)
        }
        PcepMessage::Open { .. } => {
            // Should not happen mid-session, but be lenient.
            Ok(true)
        }
        _ => {
            debug!("session {session_id}: unhandled message {:?}", msg);
            Ok(true)
        }
    }
}
