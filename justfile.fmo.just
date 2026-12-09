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

# run ignored PostgreSQL regressions against a disposable database (after `just pg_start`, or with `FMO_TEST_DATABASE` set)
test-postgres:
  #!/usr/bin/env bash
  set -euo pipefail
  if [ -z "${FMO_TEST_DATABASE:-}" ]; then
    db="fmo_test_$$"
    createdb "$db"
    trap 'dropdb --if-exists "$db"' EXIT
    export FMO_TEST_DATABASE="postgres://${PGUSER:-$(whoami)}@/${db}?host=${PGHOST:-127.0.0.1}&port=${PGPORT:-5432}"
  fi
  fmo_core/tests/run-session-time-repair.sh
  cargo test --workspace postgres_ -- --ignored --test-threads=1
