#!/bin/sh
set -eu

bootstrap_default_user() {
  email="${BOOTSTRAP_DEFAULT_EMAIL:-}"
  password="${BOOTSTRAP_DEFAULT_PASSWORD:-}"

  if [ -z "$email" ] && [ -z "$password" ]; then
    return 0
  fi

  if [ -z "$email" ] || [ -z "$password" ]; then
    echo "BOOTSTRAP_DEFAULT_EMAIL and BOOTSTRAP_DEFAULT_PASSWORD must be set together." >&2
    exit 1
  fi

  echo "Bootstrapping default user: $email"
  set +e
  output="$(./elab-server admin user create --email "$email" --password "$password" 2>&1)"
  status=$?
  set -e

  if [ $status -eq 0 ]; then
    echo "$output"
    return 0
  fi

  echo "$output" >&2
  if echo "$output" | grep -qi "already registered"; then
    echo "Default user already exists, skip bootstrap."
    return 0
  fi

  echo "Failed to bootstrap default user." >&2
  return $status
}

if [ "${1:-}" = "./elab-server" ] || [ "${1:-}" = "elab-server" ]; then
  bootstrap_default_user
fi

exec "$@"
