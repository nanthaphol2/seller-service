# seller-service

HTTP API (Rust, axum, sqlx, Postgres) that manages the platform's sellers: name, contact phone and address, per tenant. Sellers are created, read, listed, replaced and soft-deleted. The service also records which users belong to each seller, and the SKUs that each seller offers.

The service has no authentication of its own. A gateway in front of it must keep each caller to its own tenant's sellers and users.

## Quick start

```bash
cp .env.example .env            # then fill in DATABASE_URL and PORT
docker run -d -p 5432:5432 -e POSTGRES_PASSWORD=dev -e POSTGRES_DB=sellers postgres:17
cargo run                       # applies the migrations on startup
```

| Variable | Meaning |
|---|---|
| `DATABASE_URL` | Postgres connection string (required, never logged) |
| `PORT` | Port number only, for example `8080` (default 8080). The server always binds `0.0.0.0`. |

Docker (multi-stage build, distroless runtime, runs as non-root):

```bash
docker build -t seller-service .
docker run --rm -e PORT=8080 -e DATABASE_URL=postgres://... -p 8080:8080 seller-service
```

The server shuts down gracefully on both SIGINT and SIGTERM, so `docker stop` exits with code 0.

## Project layout

```
.
├── Cargo.toml / Cargo.lock
├── Dockerfile              multi-stage: rust:slim build, distroless/cc runtime
├── .env.example            variables the service reads
├── .claude/skills/
│   ├── verify-seller-service/      drives the real API against a disposable Postgres
│   └── verify-seller-consistency/  TLA+ model of concurrent requests, checked with TLC
├── docs/
│   └── seller-api-plan.md  design decisions, schema, API details and test list
├── migrations/             sqlx migrations, embedded into the binary at compile time
│   ├── 0001_init.sql       sellers table, per-tenant name index, tenant list index
│   ├── 0002_seller_users.sql  which users belong to which seller
│   └── 0003_seller_skus.sql   SKUs of each seller, active-SKU index, list index
└── src/
    ├── main.rs             startup: config, pool, migrations, router, graceful shutdown
    ├── config.rs           reads DATABASE_URL and PORT
    ├── domain.rs           validated types (Text<MAX>, Phone, CountryCode, Uom, Price, ...) and DTOs
    ├── error.rs            AppError and its mapping to status codes and JSON bodies
    ├── json_object.rs      reads a struct from a JSON object only, never from an array
    ├── routes.rs           router, request types, handlers and the API tests
    └── repo/
        ├── mod.rs          SellerRepository trait and RepoError
        ├── postgres.rs     production implementation (runtime-checked sqlx queries)
        └── memory.rs       in-memory implementation, compiled for tests only
```

## How the pieces fit

- **Handlers are generic over `SellerRepository`.** `routes.rs` never touches Postgres directly. `main.rs` plugs in `PgSellerRepository`, and the tests plug in `InMemoryRepo`, so the whole API is tested with no database.
- **Validation lives in types.** A request that deserializes into `SellerDetails` is already valid: text is trimmed and non-blank, the phone format is checked, and the country is upper-case.
- **Errors are centralized.** Repositories return `RepoError`, handlers return `AppError`, and `error.rs` turns each into a status code and a `{"error": ...}` body. Internal errors are logged and never sent to the client.
- **Soft delete.** `DELETE /sellers/{id}` sets `deleted_at`. Every query filters on `deleted_at IS NULL`, so a deleted seller looks like a 404, and its name can be used again.
- **Tenants.** `tenant_id` is set once on `POST /sellers` and cannot change. Seller names are unique per tenant, ignoring case.
- **Users of a seller.** A seller has many users, and a user may be in many sellers. `seller_users` stores one row per pair. `user_id` belongs to user-service, so this service does not check that the user exists.
- **SKUs of a seller.** Each seller has its own `seller_skus` rows. Among active rows, name (ignoring case) plus unit is unique per seller, and a unique index decides races. Deleting is a soft delete, and adding the SKU again creates a new row.

## API summary

| Method | Path | Purpose |
|---|---|---|
| POST | `/sellers` | create (`tenant_id`, `name`, `phone`, `address`) |
| GET | `/sellers?tenant_id=&limit=&after=` | list active sellers, keyset pagination |
| GET | `/sellers/{id}` | read |
| PUT | `/sellers/{id}` | replace `name`, `phone` and `address` |
| DELETE | `/sellers/{id}` | soft delete |
| GET | `/sellers/{id}/users?limit=&after=` | list the seller's users, keyset pagination |
| POST | `/sellers/{id}/users` | add a user (`user_id`) |
| DELETE | `/sellers/{id}/users/{user_id}` | remove a user (hard delete) |
| GET | `/sellers/{id}/skus?limit=&after=` | list the seller's SKUs, keyset pagination |
| POST | `/sellers/{id}/skus` | add a SKU (`sku_name`, `uom`, `price`, optional `detail`) |
| PUT | `/sellers/{id}/skus/{sku_id}` | replace `price` and `detail` |
| DELETE | `/sellers/{id}/skus/{sku_id}` | soft delete |

Request and response details, validation rules and status codes are in [`docs/seller-api-plan.md`](docs/seller-api-plan.md).

## Development

```bash
cargo test                         # no database needed
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Migrations are never edited once committed (sqlx rejects a changed checksum). Add a new `000N_*.sql` file instead.
