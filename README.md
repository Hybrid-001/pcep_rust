# PCEP — Path Computation Element Communication Protocol

A Rust implementation of **PCEP** (RFC 5440) — the protocol used between a
**PCE** (Path Computation Element) and a **PCC** (Path Computation Client) for
requesting and computing Traffic Engineering (TE) label-switched paths in
MPLS / SDN networks.

This project provides a mock PCEP server, a mock PCEP client, a fake network
topology with TE link metrics, a Dijkstra-based path computation engine, and a
REST API with Swagger UI for interactive testing — all in a single binary.

---

## Table of Contents

- [What is PCEP?](#what-is-pcep)
- [Why use this project?](#why-use-this-project)
- [Architecture](#architecture)
- [Mock Topology](#mock-topology)
- [Prerequisites](#prerequisites)
- [Quick Start](#quick-start)
- [Run Modes](#run-modes)
  - [Standalone (demo)](#1-standalone-demo-mode)
  - [Server only](#2-server-mode-pce)
  - [Client only](#3-client-mode-pcc)
- [REST API](#rest-api)
- [Swagger UI](#swagger-ui)
- [How It Works](#how-it-works)
- [Project Structure](#project-structure)
- [Testing](#testing)
- [Configuration](#configuration)
- [RFC Compliance](#rfc-compliance)

---

## What is PCEP?

PCEP is a TCP-based protocol (port 4189) standardized in
[RFC 5440](https://datatracker.ietf.org/doc/html/rfc5440). It defines how a
network node (PCC) asks a centralised path computation server (PCE) to compute
a path through the network, and how the PCE returns the result.

A typical PCEP session looks like this:

```
PCC (router)                          PCE (server)
    |                                      |
    |------- TCP connect (port 4189) ----->|
    |------- Open ------------------------>|   (session parameters)
    |<------ Open -------------------------|
    |------- Keepalive -------------------->|   (session established)
    |                                      |
    |------- PCReq (src, dst, bw) -------->|   (path request)
    |<------ PCRep (ERO or NO-PATH) -------|   (path result)
    |                                      |
    |------- Keepalive (keepalive) -------->|
    |<------ Keepalive (keepalive) ---------|
    |                                      |
    |------- Close ----------------------->|   (teardown)
```

Key PCEP messages:

| Message    | Code | Purpose                                      |
|------------|------|----------------------------------------------|
| Open       | 1    | Session setup — exchange keepalive timers   |
| Keepalive  | 2    | Liveness check                               |
| PCReq      | 3    | Path Computation Request (src, dst, bw)      |
| PCRep      | 4    | Path Computation Reply (ERO or NO-PATH)     |
| PCErr      | 6    | Error notification                          |
| Close      | 7    | Session teardown                            |

---

## Why use this project?

- **Learning & teaching** — Understand how PCEP works at the wire level. The
  binary protocol encoding is fully implemented per RFC 5440, with
  encode/decode roundtrip tests.

- **SDN controller prototyping** — Use the PCE server as a starting point for
  an SDN controller. The path computation engine supports TE metrics and
  bandwidth constraints — the two most common constraints in production
  networks.

- **Testing & simulation** — The mock topology (7 routers, 9 bidirectional
  links) lets you simulate path requests without real network hardware. The
  REST API and Swagger UI make it easy to trigger requests and inspect
  results from a browser.

- **Single binary, zero external services** — No database, no message queue, no
  external dependencies. Just `cargo run` and you have a running PCE + PCC +
  REST API.

- **Clean, documented Rust code** — Each module is documented with RFC
  references. The code is organised into small, focused files that are easy to
  read and modify.

---

## Architecture

```
                    +-------------------------------------------+
                    |              REST API (axum)              |
                    |  /api/v1/*  +  /swagger-ui/  +  /api-docs |
                    +-----+---------------+---------------------+
                          |               |
              +-----------+               +-----------+
              |                                       |
     +-------------------+              +--------------------+
     |  PCEP Server (PCE)|              |  PCEP Client (PCC) |
     |  TCP :4189        |<--- PCEP -->|  connects to PCE   |
     +--------+----------+              +---------+----------+
              |                                   |
     +--------+----------+                       |
     |  Path Computation |                       |
     |  Engine (Dijkstra)|                      |
     +--------+----------+                       |
              |                                  |
     +--------+----------+    +-----------------+
     |    Topology       |    |  Topology (read) |
     |  (7 nodes, 18 TE  |    |  (same mock net) |
     |   links, RwLock)  |    +-----------------+
     +-------------------+
```

### Module overview

| Module         | File              | Responsibility                                              |
|----------------|-------------------|-------------------------------------------------------------|
| `proto`        | `src/proto.rs`    | PCEP binary protocol encoding/decoding (RFC 5440 messages) |
| `topology`     | `src/topology.rs` | Mock network topology with TE link metrics (thread-safe)   |
| `pce`          | `src/pce.rs`      | Path computation — Dijkstra with bandwidth constraint       |
| `server`       | `src/server.rs`   | PCEP server (PCE) — TCP listener, session, path requests    |
| `client`       | `src/client.rs`   | PCEP client (PCC) — connects to PCE, sends PCReq           |
| `api`          | `src/api.rs`      | REST API + Swagger UI + OpenAPI 3.0 spec                    |
| `main`         | `src/main.rs`     | CLI entry point with 3 subcommands                          |

---

## Mock Topology

The project ships with a 7-router mock network:

```
 R1 --- R2 --- R3
 |      |      |
 R4 --- R5 --- R6
        |      |
        R7 ----+

R1 (10.0.1.1)   R2 (10.0.2.1)   R3 (10.0.3.1)
R4 (10.0.4.1)   R5 (10.0.5.1)   R6 (10.0.6.1)
R7 (10.0.7.1)
```

| Link         | TE Metric | Bandwidth  |
|--------------|-----------|------------|
| R1 - R2      | 10        | 10 Gbps    |
| R2 - R3      | 10        | 10 Gbps    |
| R1 - R4      | 20        | 10 Gbps    |
| R2 - R5      | 20        | 10 Gbps    |
| R3 - R6      | 20        | 10 Gbps    |
| R4 - R5      | 10        | 10 Gbps    |
| R5 - R6      | 10        | 10 Gbps    |
| R5 - R7      | 30        | 10 Gbps    |
| R6 - R7      | 30        | 10 Gbps    |

**Example path computations:**

- R1 → R3: `R1 → R2 → R3` (metric 20)
- R1 → R7: `R1 → R2 → R5 → R7` (metric 60)
- R1 → R6: `R1 → R2 → R3 → R6` (metric 40)

---

## Prerequisites

- **Rust 1.83+** (stable)
- **Cargo** (included with Rust)
- **Internet access** for the browser opening Swagger UI (loads the Swagger JS
  bundle from a CDN)

Install Rust via [rustup](https://rustup.rs/):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

---

## Quick Start

The easiest way to get started is the **startup script**:

```bash
cd pcep_proj
./start.sh
```

This script will:
1. Build the project in release mode
2. Start the program in standalone mode (PCE server + PCC client + REST API)
3. Print the URLs you can use
4. Wait for Ctrl+C to shut down gracefully

Alternatively, run manually:

```bash
cargo run --release -- standalone
```

Then open:
- **Swagger UI**: http://localhost:18080/swagger-ui/
- **OpenAPI spec**: http://localhost:18080/api-docs/openapi.json
- **Status**: http://localhost:18080/api/v1/status

---

## Run Modes

The binary has three subcommands, selectable via CLI:

### 1. Standalone (demo) mode

Runs both the PCEP server and the PCEP client in a single process, plus the
REST API. The client automatically connects to the server on startup.

```bash
cargo run -- standalone [OPTIONS]

Options:
  --pcep-port <PORT>     PCEP TCP port (default: 4189)
  --pce-addr <ADDR>      PCE address for the client to connect to (default: 127.0.0.1)
  --api-port <PORT>      REST API port (default: 18080)
```

Example:

```bash
cargo run -- standalone --api-port 9090
```

### 2. Server mode (PCE)

Runs only the PCEP server. Other PCCs (real or mock) can connect to it.

```bash
cargo run -- server [OPTIONS]

Options:
  --pcep-port <PORT>     PCEP TCP port (default: 4189)
  --bind <ADDR>          Bind address (default: 0.0.0.0)
  --api-port <PORT>      REST API port (default: 18080)
```

Example:

```bash
cargo run -- server --bind 0.0.0.0 --pcep-port 4189 --api-port 18080
```

### 3. Client mode (PCC)

Runs only the PCEP client. It connects to an external PCE server.

```bash
cargo run -- client [OPTIONS]

Options:
  --pce-addr <ADDR>      PCE server address (default: 127.0.0.1)
  --pce-port <PORT>      PCE server port (default: 4189)
  --api-port <PORT>      REST API port (default: 18080)
```

Example:

```bash
cargo run -- client --pce-addr 192.168.1.100 --api-port 8081
```

---

## REST API

All endpoints return JSON. Base path: `/api/v1`

| Method | Path                  | Description                                        |
|--------|-----------------------|----------------------------------------------------|
| GET    | /health               | Health check — returns `"ok"`                      |
| GET    | /status               | Server running, client status, topology summary    |
| GET    | /topology             | Full topology (all nodes + all TE links)            |
| GET    | /topology/nodes       | List all nodes                                      |
| GET    | /topology/links       | List all TE links                                   |
| GET    | /server/sessions      | List PCEP server sessions                           |
| GET    | /server/paths         | List paths computed by the server                   |
| GET    | /client/results       | List path results received by the client           |
| POST   | /compute              | Compute a path locally (no PCEP, direct)           |
| POST   | /client/request       | Send a PCReq via PCEP client to the PCE            |

### Examples

**Compute a path directly (no PCEP):**

```bash
curl -X POST http://localhost:18080/api/v1/compute \
  -H 'Content-Type: application/json' \
  -d '{"src":"10.0.1.1","dst":"10.0.7.1","bandwidth":5000.0}'
```

Response:

```json
{
  "success": true,
  "src": "10.0.1.1",
  "dst": "10.0.7.1",
  "hops": ["10.0.1.1", "10.0.2.1", "10.0.5.1", "10.0.7.1"],
  "total_metric": 60,
  "min_bw": 10000.0,
  "error": null
}
```

**Send a PCReq via PCEP (goes through the protocol):**

```bash
curl -X POST http://localhost:18080/api/v1/client/request \
  -H 'Content-Type: application/json' \
  -d '{"src":"10.0.1.1","dst":"10.0.3.1"}'
```

Response:

```json
{
  "request_id": 1,
  "src": "10.0.1.1",
  "dst": "10.0.3.1",
  "success": true,
  "hops": ["10.0.1.1", "10.0.2.1", "10.0.3.1"],
  "total_metric": 0,
  "bandwidth": null,
  "error": null
}
```

**Check system status:**

```bash
curl http://localhost:18080/api/v1/status
```

```json
{
  "server_running": true,
  "client_status": "ESTABLISHED",
  "topology_nodes": 7,
  "topology_links": 18
}
```

---

## Swagger UI

Open **http://localhost:18080/swagger-ui/** in your browser to:

- Browse all API endpoints grouped by tag (system, topology, server, client,
  path-computation)
- View request/response schemas with examples
- Click **"Try it out"** on any endpoint to send a live request directly from
  the browser
- See the full OpenAPI 3.0 spec at **http://localhost:18080/api-docs/openapi.json**

The Swagger UI loads its JavaScript bundle from the
[unpkg.com](https://unpkg.com) CDN, so the browser needs internet access.

---

## How It Works

### PCEP Protocol Layer (`proto.rs`)

Implements the binary wire format defined in RFC 5440:

- **Common Header** (4 bytes): version, message type, message length
- **Object Header** (4 bytes): object class, object type, flags, length
- **Objects**: OPEN (session params), RP (request parameters), ENDPOINTS
  (IPv4 src/dst), BANDWIDTH (IEEE 754 float), ERO (Explicit Route Object),
  ERROR

Each message type has `encode()` and `decode()` methods with roundtrip tests.

### Topology (`topology.rs`)

A thread-safe graph stored behind `Arc<RwLock<TopologyInner>>`. Nodes are
keyed by IPv4 address (stored as `u32`). Each link carries:

- **TE metric** — lower is better (used by Dijkstra)
- **Maximum reservable bandwidth** (Mbps)
- **Reserved bandwidth** — tracks current reservations
- **Administrative group** — link color for filtering

### Path Computation (`pce.rs`)

Uses **Dijkstra's algorithm** with a min-heap (via `BinaryHeap` with reversed
ordering). Supports an optional **bandwidth constraint**: links with
insufficient residual bandwidth (`max_bw - reserved_bw < requested`) are
skipped.

The result includes:
- Ordered list of hops
- Total TE metric
- Bottleneck bandwidth (minimum residual on any link)

### PCEP Server (`server.rs`)

1. Listens on TCP port 4189
2. For each PCC connection: sends Open, waits for PCC's Open, sends Keepalive
3. Enters a `tokio::select!` loop: keepalive timer + incoming messages
4. On PCReq: computes path using the topology, replies with PCRep (ERO) or
   NO-PATH
5. Tracks per-session statistics (requests received/succeeded/failed)

### PCEP Client (`client.rs`)

1. Connects to the PCE on TCP port 4189
2. Waits for PCE's Open, sends its own Open, sends Keepalive
3. Enters a `tokio::select!` loop: keepalive + incoming messages + command
   channel
4. `request_path()` sends a PCReq and waits for the PCRep reply via a
   `oneshot` channel
5. Stores all results for inspection via the REST API

### REST API (`api.rs`)

Built with [axum](https://github.com/tokio-rs/axum). Serves:

- All the JSON API endpoints listed above
- Swagger UI HTML page (served from `/swagger-ui/`)
- OpenAPI 3.0 JSON spec (served from `/api-docs/openapi.json`)

The OpenAPI spec is hand-written as a `serde_json::json!` macro — no
external macro crates needed, keeping the dependency tree small.

---

## Project Structure

```
pcep_proj/
├── Cargo.toml          # Project manifest and dependencies
├── README.md           # This file
├── start.sh            # Startup script (build + run)
└── src/
    ├── main.rs         # CLI entry point (clap subcommands)
    ├── proto.rs        # PCEP binary protocol (RFC 5440)
    ├── topology.rs     # Mock network topology with TE links
    ├── pce.rs          # Path computation (Dijkstra + bandwidth)
    ├── server.rs       # PCEP server (PCE role)
    ├── client.rs       # PCEP client (PCC role)
    └── api.rs          # REST API + Swagger UI + OpenAPI spec
```

---

## Testing

Run the unit tests:

```bash
cargo test
```

This runs 12 tests covering:

- PCEP message encode/decode roundtrips (Open, Keepalive, PCReq, PCRep)
- Topology creation and adjacency queries
- Path computation with and without bandwidth constraints
- Edge cases (unknown nodes, impossible bandwidth requests)

Example output:

```
running 12 tests
test pce::tests::test_direct_path ... ok
test pce::tests::test_shortest_path ... ok
test pce::tests::test_r1_to_r7 ... ok
test pce::tests::test_bandwidth_constraint ... ok
test pce::tests::test_no_path_with_excessive_bw ... ok
test pce::tests::test_unknown_node ... ok
test proto::tests::test_open_roundtrip ... ok
test proto::tests::test_pcreq_roundtrip ... ok
test proto::tests::test_pcrep_roundtrip ... ok
test proto::tests::test_keepalive ... ok
test topology::tests::test_default_topology ... ok
test topology::tests::test_neighbors ... ok

test result: ok. 12 passed; 0 failed
```

---

## Configuration

### Environment Variables

- `RUST_LOG` — Set logging level. Examples:
  - `RUST_LOG=info` (default)
  - `RUST_LOG=debug` (verbose, shows all PCEP messages)
  - `RUST_LOG=trace` (very verbose)

### CLI Options

All options can be seen with:

```bash
cargo run -- --help
cargo run -- standalone --help
cargo run -- server --help
cargo run -- client --help
```

### Default Ports

| Service      | Default Port | Flag         |
|--------------|-------------|--------------|
| PCEP (TCP)   | 4189        | `--pcep-port`|
| REST API     | 18080        | `--api-port` |

---

## RFC Compliance

This implementation follows [RFC 5440](https://datatracker.ietf.org/doc/html/rfc5440)
with these simplifications:

| Feature                  | Status     | Notes                              |
|--------------------------|------------|-------------------------------------|
| Common Header            | Implemented| 4-byte header, version 1            |
| Open message             | Implemented| Keepalive, dead-timer, session-ID   |
| Keepalive                | Implemented| Periodic liveness                   |
| PCReq                    | Implemented| RP + Endpoints + Bandwidth objects  |
| PCRep                    | Implemented| RP + ERO (or NO-PATH)              |
| PCErr                    | Implemented| Error-Type + Error-Value           |
| Close                    | Implemented| Session teardown                    |
| TCP transport            | Implemented| Port 4189                           |
| Stateful PCE (RFC 8231)  | Not implemented | Would add PCRpt, PCInitiate   |
| PCEP-LS (RFC 8232)       | Not implemented | Would add topology sync        |
| Segment Routing (RFC 8664)| Not implemented | Would add SR-ERO subobjects    |

The implementation is suitable for **learning, prototyping, and testing**. It
is not intended for production network deployment.
# pcep_rust
