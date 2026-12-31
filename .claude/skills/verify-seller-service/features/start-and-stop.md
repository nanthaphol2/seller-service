# Start and stop the service

An operator starts the service with `DATABASE_URL` and `PORT`, and stops it with SIGTERM or
`docker stop` without cutting off requests.

## Sub-features

- `start-migrates` applies the migrations to an empty database.
- `start-rejects` refuses a bad configuration with a clear message.
- `stop-clean` exits 0 on SIGTERM.
- `image` does all of that from the Docker image.

## How to get to it (user POV)

- `cargo run`, or `docker run` with the image built from `Dockerfile`.

## Driving it with verify

Preconditions: none. This recipe launches its own runs.

- **Binary.** `$V launch start-1 && $V doctor start-1`, then
  `$V sql start-1 "SELECT version, success FROM _sqlx_migrations"`. Every file in `migrations/` is
  listed with `t`.
- **Stop.** `$V stop start-1` prints `service exit code: 0`. `server.log` ends with
  `shutdown signal received, draining connections`.
- **Image.** `$V launch image-1 --docker && $V doctor image-1 && $V request image-1 200 GET /sellers`,
  then `$V stop image-1`. The exit code is 0, not 137.
- **Host in PORT.** `DATABASE_URL=postgres://x PORT=127.0.0.1:8080 target/debug/seller-service`
  exits 1 with `PORT must be a port number`.
- **Proof.** `server.log` and `exit_code` of both runs.

## Gotchas

- In the repository root the service reads the developer's `.env` for variables that are not set.
  Always set both variables, as `launch` does, or it may use the developer's database.
- Cargo does not notice a new file in `migrations/`. `launch` handles that. With plain `cargo run`,
  `touch src/main.rs` first.
- An image build takes about a minute with a warm cache and longer without one.
