#!/usr/bin/env bash
# End-to-end tests of p2cli against p2f-lib's mock server (Node 20+).
#   tests/e2e.sh [path to p2cli]
set -u
cd "$(dirname "$0")/.."
CLI=$(realpath "${1:-target/debug/p2cli}")
MOCK=$PWD/p2f-lib/tools/mock_server.mjs
T=$(mktemp -d)
PORT=18931
TOKEN=p2f_testtoken
PASS=0; FAIL=0; SRV=
trap '[ -n "$SRV" ] && kill "$SRV" 2>/dev/null; rm -rf "$T"' EXIT

ok()  { echo "PASS  $1"; PASS=$((PASS+1)); }
bad() { echo "FAIL  $1"; FAIL=$((FAIL+1)); [ -f "$T/err" ] && sed 's/^/      /' "$T/err"; }
check() { local name=$1; shift; if "$@"; then ok "$name"; else bad "$name"; fi; }
start_server() {
  env "$@" node "$MOCK" "$T/root" $PORT $TOKEN >/dev/null 2>&1 & SRV=$!
  for _ in $(seq 50); do (exec 3<>/dev/tcp/127.0.0.1/$PORT) 2>/dev/null && return; sleep 0.1; done
  echo "the mock server did not start"; exit 1
}
stop_server() { kill "$SRV"; wait "$SRV" 2>/dev/null; SRV=; }
# Run p2cli; stdout to $T/out, stderr to $T/err, exit status to $RC.
p2() { "$CLI" "$@" >"$T/out" 2>"$T/err" </dev/null; RC=$?; }
same() { cmp -s "$1" "$2"; }

# No settings from the machine that runs the tests.
unset "${!P2F_@}"
export HOME="$T/home" XDG_CONFIG_HOME="$T/xdg"
mkdir -p "$HOME" "$T/root/Show/S 01"
head -c 37       /dev/urandom > "$T/root/small.bin"
head -c 8000001  /dev/urandom > "$T/root/Show/S 01/ep 01 ção.mkv"
head -c 1000     /dev/urandom > "$T/root/Show/small.bin"
: > "$T/root/Show/zero.txt"
EP="Show/S 01/ep 01 ção.mkv"
cat > "$T/conf.toml" <<EOF
url = "http://127.0.0.1:$PORT"
token = "$TOKEN"
dest = "$T/from-file"
EOF
chmod 600 "$T/conf.toml"

# ---- Settings ---------------------------------------------------------------
start_server
p2 get small.bin
check "no settings: usage error that says what to do" [ "$RC" = 2 -a -n "$(grep 'p2cli init' "$T/err")" ]

p2 get small.bin -c "$T/conf.toml"
check "config file" same "$T/root/small.bin" "$T/from-file/small.bin"

p2 get small.bin -u "http://127.0.0.1:$PORT" -t $TOKEN -d "$T/flags"
check "flags only" same "$T/root/small.bin" "$T/flags/small.bin"

P2F_URL="http://127.0.0.1:$PORT" P2F_TOKEN=$TOKEN P2F_DEST="$T/env" p2 get small.bin
check "environment only" same "$T/root/small.bin" "$T/env/small.bin"

p2 -c "$T/conf.toml" get small.bin --dest "$T/wins"
check "a flag wins over the config file" same "$T/root/small.bin" "$T/wins/small.bin"

echo 'tokne = "x"' > "$T/typo.toml"
p2 -c "$T/typo.toml" ls
check "a typo in the config file is reported" [ "$RC" = 2 -a -n "$(grep tokne "$T/err")" ]

p2 -c "$T/nope.toml" ls
check "a missing --config file is reported" [ "$RC" = 2 -a -n "$(grep 'does not exist' "$T/err")" ]

p2 init --url "http://127.0.0.1:$PORT" --token $TOKEN --dest "$T/init" --dns 127.0.0.1
check "init writes a private file" [ "$RC" = 0 -a "$(ls -l "$XDG_CONFIG_HOME/p2cli/config.toml" | cut -c1-10)" = "-rw-------" ]
p2 get small.bin
check "the file from init is found and works" same "$T/root/small.bin" "$T/init/small.bin"
p2 init --url http://x --token y
check "init does not replace a file by itself" [ "$RC" = 2 -a -n "$(grep force "$T/err")" ]
p2 config
check "init keeps --dns" [ -n "$(grep "dns.*config file" "$T/out")" ]
check "config hides the token" [ "$RC" = 0 -a -z "$(grep $TOKEN "$T/out")" ]
chmod 644 "$XDG_CONFIG_HOME/p2cli/config.toml"
p2 ls
check "warns when others can read the token" grep -q "chmod 600" "$T/err"
rm -r "$XDG_CONFIG_HOME"

# ---- Listing ----------------------------------------------------------------
export P2F_URL="http://127.0.0.1:$PORT" P2F_TOKEN=$TOKEN
p2 ls Show
check "ls in a pipe: one name per line" [ "$(cat "$T/out")" = "$(printf 'S 01/\nsmall.bin\nzero.txt')" ]
P2F_TOKEN=p2f_wrong p2 ls
check "wrong token" [ "$RC" = 1 -a -n "$(grep 401 "$T/err")" ]

# ---- Downloads --------------------------------------------------------------
p2 get Show -d "$T/d1"
check "folder" diff -r "$T/root/Show" "$T/d1/Show"
check "no escape codes when stderr is not a terminal" [ -z "$(grep $'\x1b' "$T/err")" ]
p2 get Show -d "$T/d1"
check "again: nothing received" [ "$RC" = 0 -a -n "$(grep 'already there' "$T/err")" -a -z "$(grep received "$T/err")" ]

p2 get / -d "$T/d2"
check "the whole shared root" diff -r "$T/root" "$T/d2"

p2 get small.bin Show/small.bin -d "$T/d3"
check "two files with one local name are refused" [ "$RC" = 1 -a ! -e "$T/d3" ]

p2 get nope.bin -d "$T/d4"
check "missing path" [ "$RC" = 1 -a -n "$(grep 'not found' "$T/err")" ]

mkdir -p "$T/d5"; head -c 5000001 "$T/root/$EP" > "$T/d5/ep 01 ção.mkv"
p2 get "$EP" -d "$T/d5"
check "continues a partial file" [ "$RC" = 0 -a -n "$(grep 'resumed at 4.8 MiB' "$T/err")" ]
check "the continued file is right" same "$T/root/$EP" "$T/d5/ep 01 ção.mkv"

printf XXXX | dd of="$T/d5/ep 01 ção.mkv" bs=1 seek=3000000 conv=notrunc 2>/dev/null
p2 get "$EP" -d "$T/d5"
check "repairs a damaged file" [ "$RC" = 0 -a -n "$(grep 'repaired 1 piece' "$T/err")" ]
check "the repaired file is right" same "$T/root/$EP" "$T/d5/ep 01 ção.mkv"

p2 get -q small.bin -d "$T/d6"
check "--quiet prints nothing" [ "$RC" = 0 -a ! -s "$T/err" -a ! -s "$T/out" ]
stop_server

start_server CUT_AFTER=3333339
p2 get "$EP" -d "$T/d7" --connections 1
check "reconnects after a lost connection" [ "$RC" = 0 -a -n "$(grep 'retry 1/8' "$T/err")" ]
check "the file is right after it" same "$T/root/$EP" "$T/d7/ep 01 ção.mkv"
stop_server

start_server CUT_AFTER=3333339
p2 get Show -d "$T/d8" --retries 0 --connections 1
check "one failed file does not stop the others" \
  [ "$RC" = 1 -a -n "$(grep '1 of 3 files failed' "$T/err")" -a -e "$T/d8/Show/small.bin" ]
stop_server

start_server CUT_EVERY=700000
p2 get "$EP" -d "$T/d7b"
check "with several connections a lost one is no failure" [ "$RC" = 0 -a -z "$(grep retry "$T/err")" ]
check "the file is right after it" same "$T/root/$EP" "$T/d7b/ep 01 ção.mkv"
stop_server

start_server PEAK_LOG="$T/peak"
p2 get "$EP" -d "$T/d7c" --connections 3
check "--connections" [ "$RC" = 0 -a "$(cat "$T/peak")" = 3 ]
p2 get "$EP" -d "$T/d7c" --connections 17
check "too many connections are refused" [ "$RC" = 2 -a -n "$(grep '1 to 16' "$T/err")" ]
stop_server

start_server PREPARE_MS=60000
"$CLI" get small.bin -d "$T/d9" 2>"$T/err" & PID=$!
sleep 1; kill -TERM $PID; wait $PID; RC=$?
check "SIGTERM stops cleanly" [ "$RC" = 130 -a -n "$(grep 'again to continue' "$T/err")" ]
stop_server

if python3 -I -c 'import socket; socket.socket(socket.AF_INET6).bind(("::1", 0))' 2>/dev/null; then
  env LISTEN=::1 node "$MOCK" "$T/root" $PORT $TOKEN >/dev/null 2>&1 & SRV=$!
  sleep 1
  p2 get small.bin -u "http://[::1]:$PORT" -d "$T/d10"
  check "IPv6 address in the URL" same "$T/root/small.bin" "$T/d10/small.bin"
  stop_server
else
  echo "SKIP  IPv6: this machine has none"
fi

echo "$PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
