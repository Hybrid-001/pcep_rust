#!/usr/bin/env bash
#
# start.sh — Build and run the PCEP project.
#
# Usage:
#   ./start.sh                 # standalone mode (server + client + API)
#   ./start.sh server           # server only (PCE)
#   ./start.sh client           # client only (PCC)
#   ./start.sh standalone       # explicit standalone
#
# Environment variables:
#   PCEP_API_PORT   REST API port   (default: 18080)
#   PCEP_PCEP_PORT  PCEP TCP port   (default: 4189)
#   PCEP_PCE_ADDR   PCE address     (default: 127.0.0.1)
#   RUST_LOG        Log level       (default: info)
#
set -euo pipefail

# ---------------------------------------------------------------------------
# Colors for terminal output
# ---------------------------------------------------------------------------
if [ -t 1 ]; then
    GREEN='\033[0;32m'
    YELLOW='\033[1;33m'
    CYAN='\033[0;36m'
    BOLD='\033[1m'
    NC='\033[0m' # No Color
else
    GREEN=''
    YELLOW=''
    CYAN=''
    BOLD=''
    NC=''
fi

# ---------------------------------------------------------------------------
# Configuration from environment
# ---------------------------------------------------------------------------
API_PORT="${PCEP_API_PORT:-18080}"
PCEP_PORT="${PCEP_PCEP_PORT:-4189}"
PCE_ADDR="${PCEP_PCE_ADDR:-127.0.0.1}"
export RUST_LOG="${RUST_LOG:-info}"

# Subcommand (default: standalone)
MODE="${1:-standalone}"

# Directory of this script (project root)
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$SCRIPT_DIR"

# ---------------------------------------------------------------------------
# Print banner
# ---------------------------------------------------------------------------
print_banner() {
    echo -e "${CYAN}${BOLD}"
    echo "  ╔══════════════════════════════════════════════════╗"
    echo "  ║          PCEP — RFC 5440 Implementation          ║"
    echo "  ║     Path Computation Element Communication       ║"
    echo "  ╚══════════════════════════════════════════════════╝"
    echo -e "${NC}"
}

# ---------------------------------------------------------------------------
# Build the project
# ---------------------------------------------------------------------------
build() {
    echo -e "${YELLOW}[*] Building project (release mode)...${NC}"
    cargo build --release 2>&1
    echo -e "${GREEN}[✓] Build successful.${NC}"
    echo ""
}

# ---------------------------------------------------------------------------
# Print URLs for the user
# ---------------------------------------------------------------------------
print_urls() {
    echo ""
    echo -e "${GREEN}${BOLD}═══════════════════════════════════════════════════${NC}"
    echo -e "${GREEN} PCEP is running!${NC}"
    echo -e "${GREEN}═══════════════════════════════════════════════════${NC}"
    echo ""
    echo -e "${BOLD}Mode:${NC}            $MODE"
    echo -e "${BOLD}PCEP TCP port:${NC}   $PCEP_PORT"
    echo -e "${BOLD}REST API port:${NC}   $API_PORT"
    echo ""
    echo -e "${CYAN}${BOLD}Web Interface:${NC}"
    echo -e "  Swagger UI:        ${CYAN}http://localhost:${API_PORT}/swagger-ui/${NC}"
    echo -e "  OpenAPI spec:      ${CYAN}http://localhost:${API_PORT}/api-docs/openapi.json${NC}"
    echo ""
    echo -e "${CYAN}${BOLD}Quick test (in another terminal):${NC}"
    echo -e "  ${CYAN}curl http://localhost:${API_PORT}/api/v1/status${NC}"
    echo -e "  ${CYAN}curl http://localhost:${API_PORT}/api/v1/topology/nodes${NC}"
    echo ""
    if [ "$MODE" = "standalone" ]; then
        echo -e "${CYAN}${BOLD}Compute a path via PCEP:${NC}"
        echo -e "  ${CYAN}curl -X POST http://localhost:${API_PORT}/api/v1/client/request \\${NC}"
        echo -e "    ${CYAN}-H 'Content-Type: application/json' \\${NC}"
        echo -e "    ${CYAN}-d '{\"src\":\"10.0.1.1\",\"dst\":\"10.0.7.1\"}'${NC}"
        echo ""
    fi
    echo -e "${YELLOW}Press Ctrl+C to stop.${NC}"
    echo ""
}

# ---------------------------------------------------------------------------
# Run based on mode
# ---------------------------------------------------------------------------
run() {
    case "$MODE" in
        standalone)
            cargo run --release -- standalone \
                --api-port "$API_PORT" \
                --pcep-port "$PCEP_PORT" \
                --pce-addr "$PCE_ADDR"
            ;;
        server)
            cargo run --release -- server \
                --api-port "$API_PORT" \
                --pcep-port "$PCEP_PORT"
            ;;
        client)
            cargo run --release -- client \
                --api-port "$API_PORT" \
                --pce-addr "$PCE_ADDR" \
                --pce-port "$PCEP_PORT"
            ;;
        *)
            echo -e "${RED}Unknown mode: $MODE${NC}"
            echo "Usage: $0 [standalone|server|client]"
            exit 1
            ;;
    esac
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------
print_banner
build
print_urls
run
