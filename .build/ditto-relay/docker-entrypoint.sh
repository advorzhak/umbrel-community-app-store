#!/bin/sh
set -eu

# Umbrel terminates TLS. Both advertised URLs reach this HTTP listener.
relay_host=${DEVICE_DOMAIN_NAME:-umbrel.local}
relay_port=${APP_PROXY_PORT:-13131}

case "${relay_host}" in
*[!a-zA-Z0-9.-]* | .* | *.)
	echo 'DEVICE_DOMAIN_NAME must be a DNS name or IPv4 address.' >&2; exit 1
	;;
*) ;;
esac
case "${relay_port}" in
*[!0-9]* | ??????*)
	echo 'APP_PROXY_PORT must be a port number.' >&2; exit 1
	;;
*) ;;
esac
if [ "${relay_port}" -lt 1 ] || [ "${relay_port}" -gt 65535 ]; then
	echo 'APP_PROXY_PORT must be between 1 and 65535.' >&2
	exit 1
fi

umask 077
config=$(mktemp /tmp/ditto-relay-config.XXXXXX)
cat >"${config}" <<CONFIG
url = "wss://${relay_host}:${relay_port}/"
url_aliases = ["ws://${relay_host}:${relay_port}/"]
bind = "0.0.0.0:13131"
metrics_bind = ""
data_dir = "/data"
auth_kinds = [4, 78, 1059, 30078]
req_bytes_per_second = 0

[tor]
enabled = true
port = 80
CONFIG

exec /usr/local/bin/ditto-relay --config "${config}" "$@"
