---
name: verify-seller-service
description: "Drive the real seller-service HTTP API against a disposable Postgres and capture proof. Use after changing handlers, validation, SQL, migrations, config, startup/shutdown or the Dockerfile, or when asked to run, exercise or prove the /sellers endpoints."
---

# Verify seller-service

`cargo test` uses the in-memory repository, so it never runs the SQL in `src/repo/postgres.rs`, the
migrations, `main.rs` or the Docker image. This skill does, over HTTP, the way a client does.

Everything goes through one helper. Run it from the repository root:

```bash
V=.claude/skills/verify-seller-service/scripts/verify    # set again in every new shell
$V                                                       # prints usage
```

Needs `docker`, `cargo`, `curl`, `python3` and `ss`.

## Launch

```bash
$V launch create-1             # cargo build, new Postgres 17, service on a free port
$V launch image-1 --docker     # same, but builds and runs the Dockerfile's image
```

- `create-1` is a run name you choose. Each run has its own database, port and containers, so
  runs can go side by side. A name cannot be reused while its evidence directory exists.
- It prints `ready: http://127.0.0.1:<port>` once `GET /sellers` answers 200, which means that the
  migrations ran. The database starts empty and needs no seed data.
- If launch fails, it removes what it started and leaves `build.log` and `server.log`.
- Use `--docker` when the Dockerfile, startup or shutdown changed. `CLAUDE.md` requires it.

## Doctor

```bash
$V doctor create-1
```

Read-only. Run it first when anything looks off. It checks that the process is the one this run
started, that it owns the port, that the build is newer than the source, that Postgres is up and
migrated, and that the API answers. After a code change, `stop` and `launch` a new run.

## Drive

```bash
$V request create-1 201 POST /sellers '{"tenant_id":"...","name":"Shop",...}'
```

The first argument after the run name is the status you expect. The body goes to stdout and the
verdict to stderr, and the command exits 1 on another status. Pick a value out of a body with
`json`: `id=$($V request ... | $V json id)`, or `$V json items.0.id`.

Read [features/README.md](features/README.md), then the file of each feature your change touches.

## Evidence

Everything is in `target/verify/<run>/` (ignored by git):

| File | Content |
|---|---|
| `001-POST.http`, `002-query.sql.txt`, ... | each request with its full response, and each query, in order |
| `server.log` | service log, with every request at debug level in host mode |
| `revision` | commit and `git status` at launch |
| `exit_code` | the service's exit code after `stop` |

Proof standards:

- Send real requests. Never insert or change rows with `sql` to set up a result.
- For a write, capture the response, then a separate `GET`, then the row through `sql`. Soft delete
  is visible only in the row.
- Capture the rejected case along with the accepted one, and show that it changed nothing.
- `grep ERROR target/verify/<run>/server.log` must be empty unless you provoked the error.

## Cleanup

```bash
$V stop create-1
```

Sends SIGTERM, requires exit code 0, and removes this run's containers, network and image. The
evidence stays. Always run it, also after a failure. Never stop the service by process name: the
developer may have their own instance running.

If `stop` cannot run because `target/verify/<run>/state` is gone, remove `verify-<run>-app`,
`verify-<run>-db` and the network `verify-<run>-net` with docker.
