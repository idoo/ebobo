#!/usr/bin/env bash
# Run the production room handler on one trusted LAN/VPN interface, without a cloud account.
set -euo pipefail
cd "$(dirname "$0")/../worker"
if ! command -v npx >/dev/null || ! node -e 'process.exit(typeof require("node:module").stripTypeScriptTypes === "function" ? 0 : 1)' 2>/dev/null; then
    echo 'Install Node.js 24 LTS (including npm) first.' >&2
    exit 1
fi

host=${1:-127.0.0.1}
port=${2:-8787}
if (( $# > 2 )) || ! node - "$host" "$port" <<'JS'
const [host, port] = process.argv.slice(2);
const ips = Object.values(require('node:os').networkInterfaces()).flat()
  .filter(a => a.family === 'IPv4' && !a.internal).map(a => a.address);
if (host !== '127.0.0.1' && !ips.includes(host) || !/^[1-9]\d{0,4}$/.test(port) || +port > 65535) {
  console.error('Choose a local IPv4 address and port 1-65535.');
  process.exitCode = 1;
}
if (host === '127.0.0.1' || process.exitCode) {
  console.error('For friends, choose a trusted LAN or VPN interface:');
  for (const ip of ips) console.error(`  bash scripts/serve-room.sh ${ip}`);
}
JS
then
    echo 'Usage: bash scripts/serve-room.sh [local-IPv4 [port]]' >&2
    exit 2
fi

# Reuse the runtime pinned by Wrangler. Room state has the lifetime of this process.
version=$(node -p 'require("./package-lock.json").packages["node_modules/workerd"].version')
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# workerd's alarm scheduler needs disk storage to expire disconnected players.
mkdir "$tmp/rooms"
node --disable-warning=ExperimentalWarning - "$tmp" <<'JS'
const fs = require('node:fs');
const { stripTypeScriptTypes } = require('node:module');
const dir = process.argv[2];
const date = fs.readFileSync('wrangler.toml', 'utf8').match(/^compatibility_date = "([\d-]+)"/m)[1];
fs.writeFileSync(`${dir}/room.js`, stripTypeScriptTypes(fs.readFileSync('src/index.ts', 'utf8')));
fs.writeFileSync(`${dir}/room.capnp`, `using Workerd = import "/workerd/workerd.capnp";
const config :Workerd.Config = (
  services = [(name = "rooms", worker = (
    compatibilityDate = "${date}",
    modules = [(name = "room.js", esModule = embed "room.js")],
    durableObjectNamespaces = [(className = "Room", uniqueKey = "ebobo-room", enableSql = true)],
    durableObjectStorage = (localDisk = "state"),
    bindings = [(name = "ROOM", durableObjectNamespace = (className = "Room"))]
  )), (name = "state", disk = (writable = true))],
  sockets = [(name = "friends", service = "rooms",
    http = (injectRequestHeaders = [(name = "CF-Connecting-IP")]))]
);`);
JS

printf 'Starting room server at http://%s:%s (Ctrl+C to stop)\n' "$host" "$port"
echo 'Everyone: Settings > Advanced > Server, enter the URL above. Keep this terminal open.'
echo 'Trusted networks only: plain HTTP, no sign-in. Stopping the server closes all rooms.'
npx --yes --prefer-offline "workerd@$version" serve "$tmp/room.capnp" \
    --directory-path="state=$tmp/rooms" --socket-addr="friends=$host:$port"
