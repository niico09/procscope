#!/usr/bin/env bash
# Checks the built `procscope` binary where separate processes matter: exit codes, signals, two live
# runs at once, marks between processes and the `ui` server. `blood test` builds no binary, so cli_tests.blood runs
# the same commands inside the test process and this script covers the rest.
#
# Usage, from the workspace root:
#   blood build procscope.cli.main --release -o <binary>
#   packages/cli/binary_check.sh <binary>
#
# Everything is written under a new temporary directory. Only procscope is signalled; its targets
# end when their release file appears.
set -u

binary=$(realpath -- "${1:?usage: binary_check.sh <binary>}")
root=$(mktemp -d /tmp/procscope-check.XXXXXX)
mkdir -m 700 "$root/runtime"
export XDG_RUNTIME_DIR="$root/runtime" XDG_DATA_HOME="$root/data" HOME="$root"
unset RUST_LOG
sockets="$root/runtime/procscope"
failures=0

expect() { # <description> <expected> <actual>
    if [[ "$2" == "$3" ]]; then echo "ok    $1"; else echo "FAIL  $1: expected '$2', got '$3'"; failures=$((failures + 1)); fi
}
exit_code() { "$@" >"$root/out" 2>"$root/err"; echo $?; }
run() { "$binary" run --db "$root/a.db" -- "$@"; }
wait_for() { for _ in $(seq 500); do [[ -e "$1" ]] && return 0; sleep 0.01; done; return 1; }
# Script of a target that shows its pid and lives until the file $1 exists.
target() { echo "echo \$\$ >'$1.pid'; until [ -e '$1' ]; do sleep 0.02; done"; }

expect "a clean target gives 0" 0 "$(exit_code run true)"
expect "the target's code is kept" 3 "$(exit_code run sh -c 'echo out; echo err >&2; exit 3')"
expect "standard output is echoed" out "$(<"$root/out")"
expect "standard error is echoed" err "$(<"$root/err")"
expect "a killed target gives 128 plus the signal" 143 "$(exit_code run sh -c 'kill -TERM $$')"
expect "a spawn failure gives 1" 1 "$(exit_code run /nonexistent/command)"
expect "a spawn failure is explained" \
    "error: failed to spawn /nonexistent/command: No such file or directory (os error 2)" "$(<"$root/err")"
expect "a wrong option gives 2" 2 "$(exit_code "$binary" run --interval 1s -- true)"
expect "help gives 0" 0 "$(exit_code "$binary" --help)"
expect "a mark without a live run gives 1" 1 "$(exit_code "$binary" mark --db "$root/a.db" text)"

# Without its standard streams, procscope must not lose the target's output or make it wait.
for closed in stdin stdout stderr; do
    captured() { "$binary" run --db "$root/$closed.db" -- sh -c "cat; echo out; echo err >&2; seq 1 30000; echo end >'$root/$closed.end'"; }
    case $closed in
        stdin) (captured <&- >/dev/null 2>"$root/err") ;;
        stdout) (captured </dev/null >&- 2>/dev/null) ;;
        stderr) (captured </dev/null >/dev/null 2>&-) ;;
    esac &
    pid=$!
    wait_for "$root/$closed.end" && ended=yes || { ended=no; kill "$pid"; }
    wait "$pid"
    expect "with $closed closed the target ends" yes "$ended"
    "$binary" export 1 --db "$root/$closed.db" --out "$root/$closed.json"
    expect "with $closed closed every line is stored" 30002 "$(command grep -c '"line":' "$root/$closed.json")"
done
expect "a closed standard input is empty for the target" "" "$(command grep 'Bad file descriptor' "$root/stdin.json")"

# A shell script starts background commands with SIGINT ignored; procscope must still honor it.
for signal in INT:130 TERM:143; do
    name=${signal%:*}
    "$binary" run --db "$root/a.db" -- sh -c "$(target "$root/$name")" &
    pid=$!
    wait_for "$root/$name.pid" || expect "the target starts" yes no
    sleep 0.3
    kill -s "$name" "$pid"
    wait "$pid"
    expect "SIG$name ends procscope" "${signal#*:}" $?
    [[ -d "/proc/$(<"$root/$name.pid")" ]] && alive=yes || alive=no
    expect "SIG$name leaves the target alone" yes "$alive"
    touch "$root/$name"
done

"$binary" run --db "$root/b.db" -- sh -c "$(target "$root/b")" &
first=$!
"$binary" run --db "$root/c.db" -- sh -c "$(target "$root/c")" &
second=$!
wait_for "$root/b.pid" && wait_for "$root/c.pid"
expect "a mark reaches the first run" 0 "$(exit_code "$binary" mark --db "$root/b.db" "only in b")"
expect "a mark reaches the second run" 0 "$(exit_code "$binary" mark --db "$root/c.db" "only in c")"
touch "$root/b" "$root/c"
wait "$first"; expect "the first run ends" 0 $?
wait "$second"; expect "the second run ends" 0 $?
expect "no socket stays behind" "" "$(command ls -A "$sockets")"
for name in b c; do
    expect "database $name can be exported" 0 "$(exit_code "$binary" export 1 --db "$root/$name.db" --out "$root/$name.json")"
    expect "database $name holds only its mark" "only in $name" "$(command grep -o 'only in .' "$root/$name.json")"
done

# Starts `ui` on a free port and sets $server to its pid and $url to its address.
start_ui() {
    "$binary" ui --db "$root/b.db" --port 0 >"$root/ui" 2>"$root/err" &
    server=$!
    for _ in $(seq 500); do
        url=$(command grep -o 'http://127.0.0.1:[0-9]*/' "$root/ui") && return 0
        sleep 0.01
    done
    return 1
}
for signal in INT:130 TERM:143; do
    name=${signal%:*}
    start_ui || expect "ui prints its address" yes no
    if [[ $name == INT ]]; then
        port=${url##*:}; port=${port%/}
        expect "a busy port gives 1" 1 "$(exit_code "$binary" ui --db "$root/b.db" --port "$port")"
        expect "a busy port is explained" \
            "error: failed to listen on 127.0.0.1:$port: Address already in use (os error 98)" "$(<"$root/err")"
        if command -v curl >"$root/out"; then
            curl -s "${url}api/runs/1/export" >"$root/served.json"
            expect "the API exports what the command does" "$(<"$root/b.json")" "$(<"$root/served.json")"
            expect "a foreign Host is refused" 403 "$(curl -s -o "$root/out" -w '%{http_code}' -H 'Host: evil.example' "$url")"
        fi
    fi
    kill -s "$name" "$server"
    wait "$server"
    expect "SIG$name ends ui" "${signal#*:}" $?
done
expect "ui needs an existing database" 1 "$(exit_code "$binary" ui --db "$root/none.db")"
expect "ui creates no database" no "$([[ -e "$root/none.db" ]] && echo yes || echo no)"

if ((failures > 0)); then echo "$failures failed; files kept in $root"; exit 1; fi
rm -r -- "$root"
echo "all passed"
