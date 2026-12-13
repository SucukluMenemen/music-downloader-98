#!/bin/sh
set -eu
tools=$(CDPATH= cd -P -- "$(dirname "$0")" && pwd -P)
export OPENSSL_MODULES="$tools"
exec "$tools/aria2c-bin" "--ca-certificate=$tools/../_internal/certifi/cacert.pem" "$@"
