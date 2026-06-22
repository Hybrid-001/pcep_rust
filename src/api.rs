//! REST API — HTTP endpoints to inspect topology, check server/client
//! status, and trigger path computation requests.
//!
//! Also serves a Swagger UI page at `/swagger-ui/` and an OpenAPI 3.0
//! JSON spec at `/api-docs/openapi.json`.

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use axum::Router;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::oneshot;
use tracing::{error, info};

use crate::client::{PcepClient, PathResult};
use crate::pce::compute_path;
use crate::proto::Ipv4Addr;
use crate::server::ServerState;
use crate::topology::Topology;

/// Shared application state for the REST API.
#[derive(Clone)]
pub struct ApiState {
    pub server_state: Option<ServerState>,
    pub client: Option<Arc<PcepClient>>,
    pub topology: Topology,
}

impl ApiState {
    pub fn new(topology: Topology) -> Self {
        Self { server_state: None, client: None, topology }
    }

    pub fn with_server(mut self, state: ServerState) -> Self {
        self.server_state = Some(state);
        self
    }

    pub fn with_client(mut self, client: Arc<PcepClient>) -> Self {
        self.client = Some(client);
        self
    }
}

// ---------------------------------------------------------------------------
// Response / request types
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct StatusResponse {
    pub server_running: bool,
    pub client_status: String,
    pub topology_nodes: usize,
    pub topology_links: usize,
}

#[derive(Serialize)]
pub struct ErrorResponse {
    pub error: String,
}

#[derive(Deserialize)]
pub struct ComputePathRequest {
    pub src: String,
    pub dst: String,
    #[serde(default)]
    pub bandwidth: Option<f32>,
}

#[derive(Serialize)]
pub struct ComputePathResponse {
    pub success: bool,
    pub src: String,
    pub dst: String,
    pub hops: Vec<String>,
    pub total_metric: u32,
    pub min_bw: f32,
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// GET /api/v1/topology — return the full topology.
pub async fn get_topology(State(st): State<ApiState>) -> Json<crate::topology::TopologyView> {
    Json(st.topology.view())
}

/// GET /api/v1/topology/nodes — list all nodes.
pub async fn get_nodes(State(st): State<ApiState>) -> Json<Vec<crate::topology::Node>> {
    Json(st.topology.all_nodes())
}

/// GET /api/v1/topology/links — list all links.
pub async fn get_links(State(st): State<ApiState>) -> Json<Vec<crate::topology::TeLink>> {
    Json(st.topology.all_links())
}

/// GET /api/v1/status — overall system status.
pub async fn get_status(State(st): State<ApiState>) -> Json<StatusResponse> {
    let server_running = match &st.server_state {
        Some(s) => *s.is_running.lock(),
        None => false,
    };
    let client_status = match &st.client {
        Some(c) => c.state.get_status(),
        None => "not configured".to_string(),
    };
    Json(StatusResponse {
        server_running,
        client_status,
        topology_nodes: st.topology.all_nodes().len(),
        topology_links: st.topology.all_links().len(),
    })
}

/// GET /api/v1/server/sessions — list PCEP server sessions.
pub async fn get_sessions(State(st): State<ApiState>) -> impl IntoResponse {
    match &st.server_state {
        Some(s) => Json(s.list_sessions()).into_response(),
        None => (StatusCode::NOT_FOUND, Json(ErrorResponse { error: "server not running".into() }))
            .into_response(),
    }
}

/// GET /api/v1/server/paths — list all computed paths by the server.
pub async fn get_server_paths(State(st): State<ApiState>) -> impl IntoResponse {
    match &st.server_state {
        Some(s) => Json(s.list_computed_paths()).into_response(),
        None => (StatusCode::NOT_FOUND, Json(ErrorResponse { error: "server not running".into() }))
            .into_response(),
    }
}

/// GET /api/v1/client/results — list all path computation results from the client.
pub async fn get_client_results(State(st): State<ApiState>) -> impl IntoResponse {
    match &st.client {
        Some(c) => Json(c.state.list_results()).into_response(),
        None => (StatusCode::NOT_FOUND, Json(ErrorResponse { error: "client not running".into() }))
            .into_response(),
    }
}

/// POST /api/v1/compute — compute a path directly (using local topology,
/// without going through the PCEP protocol).
pub async fn compute_path_local(
    State(st): State<ApiState>,
    Json(req): Json<ComputePathRequest>,
) -> impl IntoResponse {
    let src: Ipv4Addr = match req.src.parse() {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ComputePathResponse {
                    success: false,
                    src: req.src,
                    dst: req.dst,
                    hops: vec![],
                    total_metric: 0,
                    min_bw: 0.0,
                    error: Some(format!("invalid src: {e}")),
                }),
            )
                .into_response();
        }
    };
    let dst: Ipv4Addr = match req.dst.parse() {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ComputePathResponse {
                    success: false,
                    src: req.src,
                    dst: req.dst,
                    hops: vec![],
                    total_metric: 0,
                    min_bw: 0.0,
                    error: Some(format!("invalid dst: {e}")),
                }),
            )
                .into_response();
        }
    };

    match compute_path(&st.topology, src, dst, req.bandwidth, 0) {
        Ok(path) => Json(ComputePathResponse {
            success: true,
            src: src.to_string(),
            dst: dst.to_string(),
            hops: path.hops.iter().map(|h| h.to_string()).collect(),
            total_metric: path.total_metric,
            min_bw: path.min_bw,
            error: None,
        })
        .into_response(),
        Err(e) => Json(ComputePathResponse {
            success: false,
            src: src.to_string(),
            dst: dst.to_string(),
            hops: vec![],
            total_metric: 0,
            min_bw: 0.0,
            error: Some(e),
        })
        .into_response(),
    }
}

/// POST /api/v1/client/request — send a PCReq via the PCEP client to the PCE.
pub async fn client_request_path(
    State(st): State<ApiState>,
    Json(req): Json<ComputePathRequest>,
) -> impl IntoResponse {
    let client = match &st.client {
        Some(c) => c,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(ErrorResponse { error: "client not running".into() }),
            )
                .into_response();
        }
    };

    let src: Ipv4Addr = match req.src.parse() {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse { error: format!("invalid src: {e}") }),
            )
                .into_response();
        }
    };
    let dst: Ipv4Addr = match req.dst.parse() {
        Ok(a) => a,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ErrorResponse { error: format!("invalid dst: {e}") }),
            )
                .into_response();
        }
    };

    match client.request_path(src, dst, req.bandwidth).await {
        Ok(result) => Json(result).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(PathResult {
                request_id: 0,
                src: req.src,
                dst: req.dst,
                success: false,
                hops: vec![],
                total_metric: 0,
                bandwidth: req.bandwidth,
                error: Some(e),
            }),
        )
            .into_response(),
    }
}

/// GET /api/v1/health — simple health check.
pub async fn health() -> &'static str {
    "ok"
}

// ---------------------------------------------------------------------------
// Swagger UI & OpenAPI spec
// ---------------------------------------------------------------------------

/// GET /api-docs/openapi.json — OpenAPI 3.0 JSON spec for all endpoints.
pub async fn openapi_spec() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "openapi": "3.0.3",
        "info": {
            "title": "PCEP REST API",
            "description": "REST API for the PCEP (Path Computation Element Communication Protocol) implementation.\n\nThis API lets you inspect the mock network topology, check PCEP server/client status, and trigger path computation requests.",
            "version": "0.1.0",
            "license": { "name": "MIT" }
        },
        "servers": [
            { "url": "/api/v1", "description": "PCEP API v1" }
        ],
        "paths": {
            "/health": {
                "get": {
                    "tags": ["system"],
                    "summary": "Health check",
                    "description": "Returns \"ok\" if the API server is running.",
                    "responses": {
                        "200": { "description": "Server is healthy", "content": { "text/plain": { "schema": { "type": "string", "example": "ok" }}}}
                    }
                }
            },
            "/status": {
                "get": {
                    "tags": ["system"],
                    "summary": "Get overall system status",
                    "description": "Returns whether the PCEP server is running, the client connection status, and topology summary.",
                    "responses": {
                        "200": {
                            "description": "System status",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/StatusResponse" }
                                }
                            }
                        }
                    }
                }
            },
            "/topology": {
                "get": {
                    "tags": ["topology"],
                    "summary": "Get the full network topology",
                    "description": "Returns all nodes and TE links in the mock topology.",
                    "responses": {
                        "200": {
                            "description": "Full topology view",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/TopologyView" }
                                }
                            }
                        }
                    }
                }
            },
            "/topology/nodes": {
                "get": {
                    "tags": ["topology"],
                    "summary": "List all nodes",
                    "description": "Returns a list of all router nodes in the topology.",
                    "responses": {
                        "200": {
                            "description": "List of nodes",
                            "content": {
                                "application/json": {
                                    "schema": { "type": "array", "items": { "$ref": "#/components/schemas/Node" }}
                                }
                            }
                        }
                    }
                }
            },
            "/topology/links": {
                "get": {
                    "tags": ["topology"],
                    "summary": "List all TE links",
                    "description": "Returns a list of all Traffic Engineering links in the topology.",
                    "responses": {
                        "200": {
                            "description": "List of TE links",
                            "content": {
                                "application/json": {
                                    "schema": { "type": "array", "items": { "$ref": "#/components/schemas/TeLink" }}
                                }
                            }
                        }
                    }
                }
            },
            "/server/sessions": {
                "get": {
                    "tags": ["server"],
                    "summary": "List PCEP server sessions",
                    "description": "Returns all active and historical PCEP sessions on the server (PCE).",
                    "responses": {
                        "200": {
                            "description": "List of sessions",
                            "content": {
                                "application/json": {
                                    "schema": { "type": "array", "items": { "$ref": "#/components/schemas/SessionInfo" }}
                                }
                            }
                        },
                        "404": {
                            "description": "Server not running",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorResponse" }}}
                        }
                    }
                }
            },
            "/server/paths": {
                "get": {
                    "tags": ["server"],
                    "summary": "List computed paths on the server",
                    "description": "Returns all paths computed by the PCE server.",
                    "responses": {
                        "200": {
                            "description": "List of computed paths",
                            "content": {
                                "application/json": {
                                    "schema": { "type": "array", "items": { "$ref": "#/components/schemas/ComputedPath" }}
                                }
                            }
                        },
                        "404": {
                            "description": "Server not running",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorResponse" }}}
                        }
                    }
                }
            },
            "/client/results": {
                "get": {
                    "tags": ["client"],
                    "summary": "List client path computation results",
                    "description": "Returns all path computation results received by the PCC client.",
                    "responses": {
                        "200": {
                            "description": "List of results",
                            "content": {
                                "application/json": {
                                    "schema": { "type": "array", "items": { "$ref": "#/components/schemas/PathResult" }}
                                }
                            }
                        },
                        "404": {
                            "description": "Client not running",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorResponse" }}}
                        }
                    }
                }
            },
            "/compute": {
                "post": {
                    "tags": ["path-computation"],
                    "summary": "Compute a path locally (no PCEP)",
                    "description": "Computes a shortest path using the local topology using Dijkstra's algorithm with optional bandwidth constraint. This does **not** go through the PCEP protocol — it's a direct call to the path computation engine.",
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/ComputePathRequest" }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "Path computation result",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/ComputePathResponse" }
                                }
                            }
                        }
                    }
                }
            },
            "/client/request": {
                "post": {
                    "tags": ["client"],
                    "summary": "Send a PCReq via the PCEP client",
                    "description": "Sends a Path Computation Request (PCReq) message from the PCC client to the PCE server. The server computes the path and replies with a PCRep containing the ERO (Explicit Route Object).",
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": "#/components/schemas/ComputePathRequest" }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": "Path computation result from PCE",
                            "content": {
                                "application/json": {
                                    "schema": { "$ref": "#/components/schemas/PathResult" }
                                }
                            }
                        },
                        "404": {
                            "description": "Client not running",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/ErrorResponse" }}}
                        },
                        "503": {
                            "description": "Service unavailable (not connected to PCE)",
                            "content": { "application/json": { "schema": { "$ref": "#/components/schemas/PathResult" }}}
                        }
                    }
                }
            }
        },
        "components": {
            "schemas": {
                "StatusResponse": {
                    "type": "object",
                    "properties": {
                        "server_running": { "type": "boolean", "description": "Whether the PCEP server is running" },
                        "client_status": { "type": "string", "description": "PCEP client connection status", "example": "ESTABLISHED" },
                        "topology_nodes": { "type": "integer", "description": "Number of nodes in topology", "example": 7 },
                        "topology_links": { "type": "integer", "description": "Number of directed links in topology", "example": 18 }
                    }
                },
                "ErrorResponse": {
                    "type": "object",
                    "properties": {
                        "error": { "type": "string", "example": "server not running" }
                    }
                },
                "ComputePathRequest": {
                    "type": "object",
                    "required": ["src", "dst"],
                    "properties": {
                        "src": { "type": "string", "description": "Source IPv4 address", "example": "10.0.1.1" },
                        "dst": { "type": "string", "description": "Destination IPv4 address", "example": "10.0.7.1" },
                        "bandwidth": { "type": "number", "format": "float", "description": "Required bandwidth in Mbps (optional)", "example": 5000.0 }
                    }
                },
                "ComputePathResponse": {
                    "type": "object",
                    "properties": {
                        "success": { "type": "boolean", "example": true },
                        "src": { "type": "string", "example": "10.0.1.1" },
                        "dst": { "type": "string", "example": "10.0.7.1" },
                        "hops": { "type": "array", "items": { "type": "string" }, "example": ["10.0.1.1", "10.0.2.1", "10.0.5.1", "10.0.7.1"] },
                        "total_metric": { "type": "integer", "example": 60 },
                        "min_bw": { "type": "number", "format": "float", "description": "Bottleneck bandwidth along the path (Mbps)", "example": 10000.0 },
                        "error": { "type": "string", "nullable": true, "example": null }
                    }
                },
                "PathResult": {
                    "type": "object",
                    "properties": {
                        "request_id": { "type": "integer", "example": 1 },
                        "src": { "type": "string", "example": "10.0.1.1" },
                        "dst": { "type": "string", "example": "10.0.3.1" },
                        "success": { "type": "boolean", "example": true },
                        "hops": { "type": "array", "items": { "type": "string" }, "example": ["10.0.1.1", "10.0.2.1", "10.0.3.1"] },
                        "total_metric": { "type": "integer", "example": 20 },
                        "bandwidth": { "type": "number", "format": "float", "nullable": true },
                        "error": { "type": "string", "nullable": true }
                    }
                },
                "Node": {
                    "type": "object",
                    "properties": {
                        "addr": { "type": "integer", "description": "IPv4 address as u32 (network byte order)", "example": 167_772_417 },
                        "name": { "type": "string", "example": "R1" },
                        "is_pcc": { "type": "boolean", "description": "Whether this node acts as a PCC" }
                    }
                },
                "TeLink": {
                    "type": "object",
                    "properties": {
                        "from": { "type": "integer", "description": "Source node IPv4 (u32)" },
                        "to": { "type": "integer", "description": "Destination node IPv4 (u32)" },
                        "metric": { "type": "integer", "description": "TE metric (lower is better)", "example": 10 },
                        "max_bw": { "type": "number", "format": "float", "description": "Maximum reservable bandwidth (Mbps)", "example": 10000.0 },
                        "reserved_bw": { "type": "number", "format": "float", "description": "Currently reserved bandwidth (Mbps)", "example": 0.0 },
                        "admin_group": { "type": "integer", "description": "Administrative group / link color", "example": 0 }
                    }
                },
                "TopologyView": {
                    "type": "object",
                    "properties": {
                        "nodes": { "type": "array", "items": { "$ref": "#/components/schemas/Node" }},
                        "links": { "type": "array", "items": { "$ref": "#/components/schemas/TeLink" }}
                    }
                },
                "SessionInfo": {
                    "type": "object",
                    "properties": {
                        "peer_addr": { "type": "string", "description": "PCC peer IP address", "example": "127.0.0.1" },
                        "session_id": { "type": "integer", "example": 1 },
                        "state": { "type": "string", "description": "Session state", "example": "ESTABLISHED" },
                        "requests_received": { "type": "integer", "example": 3 },
                        "requests_succeeded": { "type": "integer", "example": 2 },
                        "requests_failed": { "type": "integer", "example": 1 }
                    }
                },
                "ComputedPath": {
                    "type": "object",
                    "properties": {
                        "request_id": { "type": "integer", "example": 1 },
                        "src": { "type": "integer", "description": "Source IPv4 (u32)" },
                        "dst": { "type": "integer", "description": "Destination IPv4 (u32)" },
                        "hops": { "type": "array", "items": { "type": "integer" }, "description": "Ordered list of IPv4 hops (u32)" },
                        "total_metric": { "type": "integer", "example": 60 },
                        "min_bw": { "type": "number", "format": "float", "example": 10000.0 }
                    }
                }
            }
        },
        "tags": [
            { "name": "system", "description": "System health and status" },
            { "name": "topology", "description": "Network topology inspection" },
            { "name": "server", "description": "PCEP server (PCE) operations" },
            { "name": "client", "description": "PCEP client (PCC) operations" },
            { "name": "path-computation", "description": "Path computation (local, no PCEP)" }
        ]
    }))
}

/// GET /swagger-ui/ — Swagger UI HTML page (loads Swagger UI from CDN).
pub async fn swagger_ui() -> Response {
    let html = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <title>PCEP REST API - Swagger UI</title>
    <link rel="stylesheet" type="text/css" href="https://unpkg.com/swagger-ui-dist@5.18.2/swagger-ui.css">
    <link rel="icon" type="image/png" href="https://unpkg.com/swagger-ui-dist@5.18.2/favicon-32x32.png" sizes="32x32">
    <link rel="icon" type="image/png" href="https://unpkg.com/swagger-ui-dist@5.18.2/favicon-16x16.png" sizes="16x16">
    <style>
        html { box-sizing: border-box; overflow: -moz-scrollbars-vertical; overflow-y: scroll; }
        *, *:before, *:after { box-sizing: inherit; }
        body { margin: 0; background: #fafafa; }
    </style>
</head>
<body>
    <div id="swagger-ui"></div>
    <script src="https://unpkg.com/swagger-ui-dist@5.18.2/swagger-ui-bundle.js" charset="UTF-8"></script>
    <script src="https://unpkg.com/swagger-ui-dist@5.18.2/swagger-ui-standalone-preset.js" charset="UTF-8"></script>
    <script>
        window.onload = function() {
            // Resolve the API base URL relative to the current page
            var baseUrl = window.location.origin;
            window.ui = SwaggerUIBundle({
                url: baseUrl + "/api-docs/openapi.json",
                dom_id: '#swagger-ui',
                deepLinking: true,
                presets: [
                    SwaggerUIBundle.presets.apis,
                    SwaggerUIStandalonePreset
                ],
                plugins: [
                    SwaggerUIBundle.plugins.DownloadUrl
                ],
                layout: "StandaloneLayout",
                defaultModelsExpandDepth: 2,
                defaultModelExpandDepth: 2,
                docExpansion: "list",
                filter: true,
                showExtensions: true,
                showCommonExtensions: true,
                tryItOutEnabled: true,
                requestInterceptor: function(request) {
                    // Rewrite the server URL so "Try it out" hits /api/v1/...
                    // The OpenAPI spec sets server url to "/api/v1", so requests
                    // will go to /api/v1/<path> which is correct.
                    return request;
                }
            });
        };
    </script>
</body>
</html>"##;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(axum::body::Body::from(html))
        .unwrap()
}

// ---------------------------------------------------------------------------
// Router builder
// ---------------------------------------------------------------------------

pub fn build_router(state: ApiState) -> Router {
    Router::new()
        // Swagger UI and OpenAPI spec
        .route("/swagger-ui", get(swagger_ui))
        .route("/swagger-ui/", get(swagger_ui))
        .route("/api-docs/openapi.json", get(openapi_spec))
        // API endpoints
        .route("/api/v1/health", get(health))
        .route("/api/v1/status", get(get_status))
        .route("/api/v1/topology", get(get_topology))
        .route("/api/v1/topology/nodes", get(get_nodes))
        .route("/api/v1/topology/links", get(get_links))
        .route("/api/v1/server/sessions", get(get_sessions))
        .route("/api/v1/server/paths", get(get_server_paths))
        .route("/api/v1/client/results", get(get_client_results))
        .route("/api/v1/compute", post(compute_path_local))
        .route("/api/v1/client/request", post(client_request_path))
        .with_state(state)
}

/// Run the REST API server on the given port.
pub async fn run_api(
    state: ApiState,
    port: u16,
    shutdown_rx: oneshot::Receiver<()>,
) {
    let app = build_router(state);
    let addr = format!("0.0.0.0:{port}");
    info!("REST API listening on http://{addr}");
    info!("Swagger UI available at http://{addr}/swagger-ui/");
    info!("OpenAPI spec available at http://{addr}/api-docs/openapi.json");

    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            error!("failed to bind API on {addr}: {e}");
            return;
        }
    };

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown_rx.await;
            info!("REST API shutting down");
        })
        .await
        .ok();
}
