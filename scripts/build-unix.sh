#!/bin/bash
set -e

# Rust MCP Server Build Script for Unix/Linux/macOS
# https://github.com/yuunnn-w/Rust-MCP-Server
#
# Scope: this script builds the host-platform release binary (target/release/)
# and copies it to the repository root as ./rust-mcp-server, matching the
# "build from source" flow in docs/user-guide.md. The Windows 7 x64 release
# artifact published by the project is built by scripts/build-windows.bat
# (Windows only); the Win7 target and -Z build-std flags do not apply to Unix
# hosts. No frontend dependency download is needed: the WebUI charts are drawn
# on a canvas in script.js and do not load Chart.js.

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}  Rust MCP Server Build Script (Unix)   ${NC}"
echo -e "${GREEN}========================================${NC}"
echo ""

# Get script directory and project root
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
cd "${PROJECT_ROOT}"

# Check required tools
check_command() {
    if ! command -v $1 &> /dev/null; then
        echo -e "${RED}Error: $1 not found, please install $1${NC}"
        exit 1
    fi
}

echo "Checking build environment..."
check_command rustc
check_command cargo

echo -e "${GREEN}Build environment OK${NC}"
echo ""

echo ""
echo -e "${BLUE}Building Rust MCP Server...${NC}"
echo ""

# Build the main project
export RUSTFLAGS="-C target-feature=+crt-static"
cargo build --release

# Check if build succeeded
if [ ! -f "target/release/rust-mcp-server" ]; then
    echo -e "${RED}Build failed: rust-mcp-server executable not found${NC}"
    exit 1
fi

# Copy main executable to project root
cp target/release/rust-mcp-server ./rust-mcp-server
echo -e "${GREEN}Main server executable copied: ./rust-mcp-server${NC}"

echo ""
echo -e "${GREEN}========================================${NC}"
echo -e "${GREEN}       Build completed successfully!      ${NC}"
echo -e "${GREEN}========================================${NC}"
echo ""
echo "Quick Start:"
echo "  ./rust-mcp-server                    # Start the MCP server with default settings"
echo "  ./rust-mcp-server --webui-port 8080  # Start with custom WebUI port"
echo ""
echo "MCP clients connect over streamable HTTP (single endpoint):"
echo "  http://localhost:3344/mcp              # Default MCP port"
echo ""
echo "Help:"
echo "  ./rust-mcp-server --help             # Show all available options"
echo ""
echo "Documentation:"
echo "  README.md                            # English documentation"
echo "  README-zh.md                         # Chinese documentation"
echo "  docs/                                # Detailed documentation"
echo ""
