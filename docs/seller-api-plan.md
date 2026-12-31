# Seller Service API: seller CRUD with tenant_id

## Context
The platform needs an HTTP API that manages its sellers. The main `sellers` table stores basic data (name, address, contact phone) and a `tenant_id` UUID. The API covers get, create, update and delete. The service follows the structure of the sibling `../user-service`: axum, sqlx, a repository trait with an in-memory test double, soft delete, and the same error, config and shutdown code.

Decisions confirmed with the user:
- **Delete:** soft delete (`deleted_at`). A deleted seller is invisible to every endpoint.
- **Address:** separate columns (`address_line`, `sub_district`, `district`, `province`, `postal_code`, `country`), nested as `address` in JSON.
- **Tenant:** `tenant_id` is a `UUID NOT NULL` column with no foreign key. `POST` takes it in the body, `GET /sellers` filters with `?tenant_id=`, and get, update and delete use the seller `id` (UUID v7, globally unique). `tenant_id` cannot change after creation.

Assumptions (cheap to change):
- Contact is `phone` only. There is no email column.
- `name` is unique per tenant among active sellers, ignoring case (as usernames are in user-service). A conflict returns 409.
- `country` is an ISO 3166-1 alpha-2 code, stored upper-case, and defaults to `TH`.
- The service has no authentication. A gateway in front of it must keep each caller to its own tenant's sellers.
- Update is `PUT` (full replace) rather than `PATCH`, which keeps the repository and validation simple.

## Database: `migrations/0001_init.sql`
```sql
CREATE TABLE sellers (
    id           UUID PRIMARY KEY,             -- uuid v7, generated in Rust
    tenant_id    UUID NOT NULL,                -- no FK: there is no tenant table
    name         TEXT NOT NULL,
    phone        TEXT NOT NULL,
    address_line TEXT NOT NULL,
    sub_district TEXT NOT NULL,
    district     TEXT NOT NULL,
    province     TEXT NOT NULL,
    postal_code  TEXT NOT NULL,
    country      TEXT NOT NULL DEFAULT 'TH',
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at   TIMESTAMPTZ
);
CREATE UNIQUE INDEX sellers_name_active_uq
    ON sellers (tenant_id, lower(name)) WHERE deleted_at IS NULL;
CREATE INDEX sellers_tenant_id_idx ON sellers (tenant_id, id) WHERE deleted_at IS NULL;
```

- `sellers_name_active_uq` is partial, so a deleted seller's name can be reused. The repository maps a violation of this index (by name) to `RepoError::NameTaken`, which becomes a 409.
- Listing uses keyset pagination: `id > $cursor ORDER BY id LIMIT n`. With no cursor, the repository binds the nil UUID, which sorts before every v7 id. That keeps the condition sargable, so a page costs O(page size) at any depth. The tenant-filtered and unfiltered lists are two fixed statements, so each prepared plan uses its own index (`sellers_tenant_id_idx` or the primary key).

## API

| Method | Path | Behaviour |
|---|---|---|
| POST | `/sellers` | Create. 201 with the seller. 409 if the name is taken in the tenant, 422 if the body is invalid. |
| GET | `/sellers?tenant_id=&after=&limit=` | Active sellers ordered by id, `{items, next_cursor}`. `limit` defaults to 50 and must be 1-100. `tenant_id` is optional. |
| GET | `/sellers/{id}` | One seller. 404 if it is missing or deleted. |
| PUT | `/sellers/{id}` | Replace `name`, `phone` and `address`. 200 with the seller. 404, 409 or 422. |
| DELETE | `/sellers/{id}` | Soft delete. 204, or 404 if it is missing or already deleted. |

A non-UUID `id`, `tenant_id` or `after` returns 400. Every error body is `{"error": "..."}`.

`POST /sellers` body (`PUT` takes the same body without `tenant_id`):

```json
{
  "tenant_id": "0193b3a4-7c00-7000-8000-000000000001",
  "name": "ร้านสมชาย",
  "phone": "+66 81-234-5678",
  "address": {
    "address_line": "99/1 ถ.สุขุมวิท",
    "sub_district": "คลองเตยเหนือ",
    "district": "วัฒนา",
    "province": "กรุงเทพมหานคร",
    "postal_code": "10110",
    "country": "TH"
  }
}
```

The response is the same object plus `id`, `created_at` and `updated_at`, with `country` filled in.

Validation (errors name the field, e.g. `phone: must have 6-15 digits ...`):
- Text fields are trimmed, must be non-blank and must not contain U+0000 (Postgres cannot store it). The maximum length is counted in characters, so Thai text is measured fairly: name 200, `address_line` 500, `sub_district`/`district`/`province` 100, `postal_code` 16.
- `phone`: an optional leading `+`, then digits separated by spaces or `-`. It must have 6-15 digits and at most 32 characters.
- `country`: two ASCII letters, stored upper-case.
- Unknown fields are rejected with 422. This includes `tenant_id` in a `PUT` body, so a client cannot believe it moved a seller to another tenant.

## Code
- `domain.rs`: `Text<MAX>`, a generic non-blank, trimmed text type whose length limit is a const generic. `SellerName`, `AddressLine`, `AreaName` and `PostalCode` are aliases of it. `Phone`, `CountryCode`, `TenantId`, `Address`, `SellerDetails` (the editable fields) and `Seller`. The same types validate request JSON (`serde(try_from)`) and rows from Postgres (`sqlx(try_from)`).
- `repo/mod.rs`: `SellerRepository` (`create`, `list`, `find`, `update`, `soft_delete`) and `RepoError { NameTaken, Backend }`.
- `repo/postgres.rs`: runtime-checked sqlx queries. `bind_details` binds the editable fields in one place for both insert and update.
- `repo/memory.rs`: test-only `RwLock<BTreeMap>` store. The map is sorted by id like the primary key, so listing is a range scan.
- `routes.rs`: router, handlers and the API tests. `CreateSellerRequest` lists its fields explicitly instead of using `#[serde(flatten)]`, because flatten drops the field name from error messages and cannot reject unknown fields.
- `error.rs`, `config.rs`, `main.rs`: the user-service versions, without password and login code.

## Tests
Unit tests run against the in-memory repository with `tower::ServiceExt::oneshot`, so no database is needed.
- domain: trimming and character-based limits (Thai), U+0000 rejected in every field, phone formats accepted and rejected, country normalisation and default, `TenantId` JSON, `SellerDetails` round trip and unknown-field rejection.
- config: `PORT` parsing.
- error: status and body for each variant, internal errors do not leak, `RepoError` conversion.
- routes: create then get; name unique per tenant, ignoring case; invalid bodies (blank name, bad phone, bad country, missing or bad tenant, unknown field) return 422 and create nothing; validation errors name the field; list paginates with `next_cursor` and filters by tenant; bad `limit` returns 422 and bad UUIDs return 400; update replaces fields, keeps `tenant_id` and `created_at`, and bumps `updated_at`; update rejects `tenant_id` and a taken name but allows its own name in another case; delete hides the seller (get, put and delete return 404, list excludes it) and frees the name; unknown and malformed ids.

## Verification
1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (25 tests), and `cargo build` with no warnings.
2. Against Postgres 17: the migrations apply on startup. Every endpoint was checked with `curl`, including Thai data, a 409 on a case-insensitive duplicate, cursor pagination, a 422 for `tenant_id` in a `PUT` body, a 404 after delete, and reuse of a deleted name. `EXPLAIN` shows an index-only scan on `sellers_tenant_id_idx` for the tenant list.
3. Docker: the image builds, logs `seller-service listening` on `PORT`, serves requests against the database, and `docker stop` exits 0 in about 0.3 s, with the shutdown log line.
