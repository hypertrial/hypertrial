#!/bin/bash
set -euo pipefail

root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
install_dir=${DUKE_INSTALL_DIR:-"$root/../.live/current"}
lsof_bin=${DUKE_LSOF:-/usr/sbin/lsof}
curl_bin=${DUKE_CURL:-/usr/bin/curl}
open_bin=${DUKE_OPEN:-/usr/bin/open}
if ! release=$(cd -- "$install_dir" 2>/dev/null && pwd -P); then
  printf 'Duke installation is missing at %s\n' "$install_dir" >&2
  exit 1
fi

port=${DUKE_PORT:-4310}
if [[ ! $port =~ ^[1-9][0-9]{0,4}$ ]] || (( port > 65535 )); then
  printf 'Port must be a TCP port number: %s\n' "$port" >&2
  exit 1
fi
launcher="$release/Open Duke.command"
url=http://127.0.0.1:$port

if [[ ! -x "$launcher" ]]; then
  printf 'Duke launcher is missing at %s\n' "$launcher" >&2
  exit 1
fi

# lsof prints one PID per listening process; a forked server can have several.
listener_pids() {
  "$lsof_bin" -nP -t -iTCP:"$port" -sTCP:LISTEN || true
}

require_duke_listeners() {
  local pid
  while read -r pid; do
    if ! "$lsof_bin" -a -p "$pid" -d cwd -Fn | /usr/bin/grep -Fx "n$release/duke" >/dev/null; then
      printf 'Port %s is already in use by another installation or service.\n' "$port" >&2
      return 1
    fi
  done <<< "$1"
}

listeners=$(listener_pids)
if [[ -n "$listeners" ]]; then
  require_duke_listeners "$listeners"
  exec "$open_bin" "$url"
fi

"$open_bin" -a Terminal "$launcher"
for ((attempt = 0; attempt < 40; attempt++)); do
  listeners=$(listener_pids)
  if [[ -n "$listeners" ]]; then
    require_duke_listeners "$listeners"
    if "$curl_bin" --noproxy '*' --fail --silent --max-time 1 "$url/" >/dev/null; then
      exit 0
    fi
  fi
  sleep 0.25
done

printf 'Duke did not become ready. Check its Terminal window for startup details.\n' >&2
exit 1
