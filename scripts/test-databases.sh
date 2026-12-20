#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
certs="$root/target/test-certs"
pg_version="${PG_VERSION:-17}"
oracle_image="${ORACLE_IMAGE:-gvenzl/oracle-free:23-slim-faststart}"
oracle_pdb="${ORACLE_PDB:-FREEPDB1}"

wait_for() {
  local name="$1" pattern="$2" limit="${3:-180}"
  for _ in $(seq "$limit"); do
    if docker logs "$name" 2>&1 | grep -q "$pattern"; then return 0; fi
    sleep 1
  done
  echo "$name did not become ready" >&2
  docker logs "$name" 2>&1 | tail -20 >&2
  return 1
}

up() {
  "$root/scripts/make-test-certs.sh" "$certs" >/dev/null
  docker rm -f relate-pg relate-pg-tls relate-pg-password relate-pg-md5 relate-ora >/dev/null 2>&1 || true
  docker run -d --name relate-pg-password -p 55433:5432 \
    -e POSTGRES_USER=relate -e POSTGRES_PASSWORD=relate -e POSTGRES_DB=relate \
    -e POSTGRES_HOST_AUTH_METHOD=password "postgres:${pg_version}-alpine" >/dev/null
  docker run -d --name relate-pg-md5 -p 55434:5432 \
    -e POSTGRES_USER=relate -e POSTGRES_PASSWORD=relate -e POSTGRES_DB=relate \
    -e POSTGRES_HOST_AUTH_METHOD=md5 -e POSTGRES_INITDB_ARGS=--auth-host=md5 \
    "postgres:${pg_version}-alpine" -c password_encryption=md5 >/dev/null
  docker run -d --name relate-pg -p 55417:5432 \
    -e POSTGRES_USER=relate -e POSTGRES_PASSWORD=relate -e POSTGRES_DB=relate \
    "postgres:${pg_version}-alpine" >/dev/null
  docker run -d --name relate-pg-tls -p 55432:5432 -v "$certs:/certs:ro" \
    -e POSTGRES_USER=relate -e POSTGRES_PASSWORD=relate -e POSTGRES_DB=relate \
    --entrypoint sh "postgres:${pg_version}-alpine" -c \
    'cp /certs/server.* /tmp/ && chown postgres /tmp/server.* && chmod 600 /tmp/server.key && exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tmp/server.crt -c ssl_key_file=/tmp/server.key' >/dev/null
  if [ "${SKIP_ORACLE:-0}" != "1" ]; then
    docker run -d --name relate-ora -p 51521:1521 \
      -e ORACLE_PASSWORD=relate -e APP_USER=relate -e APP_USER_PASSWORD=relate \
      "$oracle_image" >/dev/null
  fi
  wait_for relate-pg "ready to accept connections" 60
  wait_for relate-pg-tls "ready to accept connections" 60
  wait_for relate-pg-password "ready to accept connections" 60
  wait_for relate-pg-md5 "ready to accept connections" 60
  if [ "${SKIP_ORACLE:-0}" != "1" ]; then
    wait_for relate-ora "DATABASE IS READY TO USE" 600
    prepare_oracle
  fi
  echo "databases are up"
}

prepare_oracle() {
  docker exec -u root relate-ora sh -c 'mkdir -p /tmp/relate_bfile \
    && printf "hello bfile" > /tmp/relate_bfile/hello.txt \
    && head -c 300000 /dev/urandom > /tmp/relate_bfile/data.bin \
    && chmod -R a+rX /tmp/relate_bfile'
  docker exec -i relate-ora sqlplus -s / as sysdba <<SQL
whenever sqlerror continue
exec dbms_connection_pool.start_pool();
alter session set container = ${oracle_pdb};
grant select on v_\$open_cursor to relate;
grant select on v_\$session to relate;
grant select on v_\$mystat to relate;
grant select on v_\$statname to relate;
create user relate_target identified by "Target#123";
grant create session to relate_target;
alter user relate_target grant connect through relate;
create or replace directory relate_dir as '/tmp/relate_bfile';
grant read on directory relate_dir to relate;
exit
SQL
}

down() {
  docker rm -f relate-pg relate-pg-tls relate-pg-password relate-pg-md5 relate-ora >/dev/null 2>&1 || true
}

case "${1:-up}" in
  up) up ;;
  down) down ;;
  *) echo "usage: $0 up|down" >&2; exit 2 ;;
esac
