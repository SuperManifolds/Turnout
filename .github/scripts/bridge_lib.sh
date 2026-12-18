# shellcheck shell=bash
# Shared steps of the bridge tests on Linux and macOS, sourced by
# bridge_pkg.sh, bridge_appimage.sh and bridge_macos.sh. Needs bash and curl.
#
# The callers set `kind` (for messages) before sourcing.
: "${kind:?set kind before sourcing bridge_lib.sh}"

# Turnout's single-instance port: the running app greets every connection with
# `turnout-instance 1 <pid>` (crates/turnout-app/src/instance.rs).
INSTANCE_PORT=17850
INSTANCE_GREETING="turnout-instance 1 "
# Environment the test-support build reads (crates/turnout-updater/src/config.rs,
# crates/turnout-app/src/updater/bridge.rs).
ENDPOINT_ENV=TURNOUT_TEST_UPDATER_ENDPOINT
PUBKEY_ENV=TURNOUT_TEST_UPDATER_PUBKEY
ACCEPT_ENV=TURNOUT_TEST_UPDATER_ACCEPT
# A first ORM tile starts a renderer and fetches its data.
TILE_TIMEOUT=180
TILE_ATTEMPTS=3
# From starting the app to its tile servers and instance port answering.
START_TIMEOUT=120
# From starting build N to build N+1 answering: the first update check comes
# 10 s after startup, then download, install and restart.
UPDATE_TIMEOUT=600
PNG_MAGIC="89504e470d0a1a0a"

fail() { echo "::error::$kind bridge: $*"; exit 1; }

# Keep the install, the settings store and any caches under one private root.
bridge_home() {
  work="$(mktemp -d)"
  work="$(cd "$work" && pwd -P)"
  trap 'rm -rf "$work"' EXIT
  export HOME="$work/home"
  export CFFIXED_USER_HOME="$HOME"
  export XDG_DATA_HOME="$HOME/.local/share"
  export XDG_CONFIG_HOME="$HOME/.config"
  export XDG_CACHE_HOME="$HOME/.cache"
  mkdir -p "$HOME" "$XDG_DATA_HOME"
}

# The pid the running Turnout announces on the instance port, or nothing.
instance_pid() {
  local line
  { exec 3<>"/dev/tcp/127.0.0.1/$INSTANCE_PORT"; } 2>/dev/null || return 0
  IFS= read -r -t 2 line <&3 || true
  exec 3<&- 3>&-
  line="${line%$'\r'}"
  [[ "$line" == "$INSTANCE_GREETING"* ]] && echo "${line#"$INSTANCE_GREETING"}"
  return 0
}

# Waits for a Turnout instance whose pid isn't $2 and sets INSTANCE to its pid.
# $1 timeout in seconds, $2 a pid to skip (optional).
wait_instance() {
  local deadline=$((SECONDS + $1)) skip="${2:-}" pid
  INSTANCE=""
  while [ "$SECONDS" -lt "$deadline" ]; do
    pid="$(instance_pid)"
    if [ -n "$pid" ] && [ "$pid" != "$skip" ]; then
      INSTANCE="$pid"
      return 0
    fi
    sleep 1
  done
  return 1
}

# Stops the instance with pid $1 and waits until its ports are free.
stop_instance() {
  local pid="$1" deadline=$((SECONDS + 30))
  kill "$pid" 2>/dev/null || true
  while [ "$SECONDS" -lt "$deadline" ]; do
    kill -0 "$pid" 2>/dev/null || { [ -z "$(instance_pid)" ] && return 0; }
    sleep 1
  done
  kill -9 "$pid" 2>/dev/null || true
  sleep 2
}

# The executable of pid $1.
exe_of() {
  if [ -e "/proc/$1/exe" ]; then
    readlink "/proc/$1/exe"
  else
    ps -p "$1" -o comm= | sed 's/^ *//'
  fi
}

# The bundle markers in a binary, one per line.
markers_of() {
  grep -aoE '__TAURI_BUNDLE_TYPE_VAR_[A-Z]{3}' "$1" | sort -u
}

# Fetches $1 and fails unless it answers 200 with a PNG body.
check_png() {
  local name="$1" url="$2" body status magic attempt
  body="$(mktemp)"
  for attempt in $(seq "$TILE_ATTEMPTS"); do
    status="$(curl -sS -o "$body" -w '%{http_code}' --max-time "$TILE_TIMEOUT" "$url" || true)"
    magic="$(head -c 8 "$body" | od -An -tx1 | tr -d ' \n')"
    if [ "$status" = 200 ] && [ "$magic" = "$PNG_MAGIC" ]; then
      echo "$name tile is a PNG ($(wc -c < "$body") bytes): $url"
      rm -f "$body"
      return 0
    fi
    echo "attempt $attempt: $url answered HTTP $status"
    sleep 5
  done
  rm -f "$body"
  fail "the $name tile $url is not a PNG (HTTP $status)"
}

# Checks every URL in the file $1 (`<server> <url>` lines from fixture_urls.py).
# SKIP_ORM=1 skips the ORM tile where the runner gives mbgl no GPU device.
check_tiles() {
  local name url
  while read -r name url; do
    [ -n "$name" ] || continue
    if [ "$name" = orm ] && [ "${SKIP_ORM:-0}" = 1 ]; then
      echo "::warning::$kind bridge: skipped the ORM tile, this runner has no GPU device for mbgl"
      continue
    fi
    check_png "$name" "$url"
  done < "$1"
}

# Fails unless pid $1 runs the executable at $2.
check_exe() {
  local exe
  exe="$(exe_of "$1")"
  [ "$exe" = "$2" ] || fail "the running Turnout (pid $1) is $exe, expected $2"
}

# Fails unless $1 prints exactly the version $2.
check_version() {
  local reported
  reported="$("$1" --version)"
  [ "$reported" = "$2" ] || fail "$1 --version printed '$reported', expected '$2'"
}

# The forward bridge: build N, the test-support binary already at its install
# path, updates itself to N+1 through the GPUI updater and restarts into it.
#   $1 the command that starts build N (its install path, or a launcher)
#   $2 the loopback latest.json announcing N+1
#   $3 the pubkey N+1 is signed with
#   $4 a log file
# Sets INSTANCE to the pid of the Turnout that answers after the update.
run_forward_update() {
  local start="$1" endpoint="$2" pubkey="$3" log="$4" old
  env "$ENDPOINT_ENV=$endpoint" "$PUBKEY_ENV=$pubkey" "$ACCEPT_ENV=1" "$start" > "$log" 2>&1 &
  wait_instance "$START_TIMEOUT" || { cat "$log"; fail "build N didn't start"; }
  old="$INSTANCE"
  echo "build N runs as pid $old"
  wait_instance "$UPDATE_TIMEOUT" "$old" || { cat "$log"; fail "no new Turnout answered after the update"; }
  echo "after the update, pid $INSTANCE answers"
  cat "$log"
}
