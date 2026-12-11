pg_start:
  ./scripts/pg_dev/start.sh

pg_stop:
  ./scripts/pg_dev/stop.sh

pg_backup:
  ./scripts/pg_dev/backup.sh

pg_restore BACKUP_FILE:
  ./scripts/pg_dev/restore.sh {{BACKUP_FILE}}

# run the backend server
run *ARGS:
  cargo run -p fmo_server {{ARGS}}

# run ignored PostgreSQL regressions in scratch databases on the PGHOST/PGPORT/PGUSER server
test-postgres:
  #!/usr/bin/env bash
  set -euo pipefail
  if [ -n "${FMO_TEST_DATABASE:-}" ]; then
    echo "test-postgres creates its own databases on the PGHOST/PGPORT/PGUSER server; unset FMO_TEST_DATABASE, or run the cargo command from OPERATIONS.md against it directly" >&2
    exit 1
  fi
  export PGHOST="${PGHOST:-127.0.0.1}" PGPORT="${PGPORT:-5432}" PGUSER="${PGUSER:-$(whoami)}"
  quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/[\\\\']/\\\\&/g")"; }
  db="fmo_test_$$"
  createdb "$db"
  trap 'dropdb --if-exists "$db"' EXIT
  FMO_TEST_DATABASE="host=$(quote "$PGHOST") port=$(quote "$PGPORT") user=$(quote "$PGUSER") dbname=$db"
  if [ -n "${PGPASSWORD:-}" ]; then FMO_TEST_DATABASE+=" password=$(quote "$PGPASSWORD")"; fi
  export FMO_TEST_DATABASE
  echo "Running PostgreSQL regressions on $PGHOST:$PGPORT as $PGUSER"
  fmo_core/tests/run-session-time-repair.sh
  cargo test --workspace postgres_ -- --ignored --test-threads=1
