#!/bin/sh
# Run the integration tests against throwaway Dovecot and Mailpit containers,
# and scripts/fake-gmail.py.
# Usage: scripts/test-servers.sh [cargo test args]
#        scripts/test-servers.sh up|down   to manage the servers by hand
set -eu
cd "$(dirname "$0")/.."

down() {
    docker rm -f dakiya-dovecot dakiya-mailpit >/dev/null 2>&1 || true
    pkill -f scripts/fake-gmail.py || true
}

up() {
    down
    docker run -d --name dakiya-dovecot -e USER_PASSWORD=secret \
        -v "$PWD/scripts/dovecot-test.conf:/etc/dovecot/conf.d/99-test.conf:ro" \
        -p 127.0.0.1:31143:31143 -p 127.0.0.1:31110:31110 dovecot/dovecot:latest >/dev/null
    docker run -d --name dakiya-mailpit -p 127.0.0.1:31025:1025 -p 127.0.0.1:31080:8025 \
        axllent/mailpit:latest --smtp-auth-accept-any --smtp-auth-allow-insecure >/dev/null
    python3 scripts/fake-gmail.py >"${FAKE_GMAIL_LOG:-/dev/null}" 2>&1 &
    for _ in $(seq 50); do
        if curl -sf http://127.0.0.1:31080/api/v1/info >/dev/null && (echo a1 LOGOUT; sleep 0.2) | nc 127.0.0.1 31143 2>/dev/null | grep -q OK; then
            return 0
        fi
        sleep 0.2
    done
    echo "servers did not start" >&2
    docker logs dakiya-dovecot >&2
    exit 1
}

case "${1:-}" in
    up) up ;;
    down) down ;;
    *)
        trap down EXIT
        up
        cargo test -p dakiya-core --test servers "$@" -- --ignored
        ;;
esac
