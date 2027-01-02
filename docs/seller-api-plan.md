# Seller Service API: seller CRUD with tenant_id

## Context
The platform needs an HTTP API that manages its sellers. The main `sellers` table stores basic data (name, address, contact phone) and a `tenant_id` UUID. The API covers get, create, update and delete. A second table, `seller_users`, records which users belong to each seller, with endpoints to list, add and remove them. A third table, `seller_skus`, holds the SKUs that each seller offers, with endpoints to list, add, edit and delete them. The service follows the structure of the sibling `../user-service`: axum, sqlx, a repository trait with an in-memory test double, soft delete, and the same error, config and shutdown code.

Decisions confirmed with the user:
- **Delete:** soft delete (`deleted_at`). A deleted seller is invisible to every endpoint.
- **Address:** separate columns (`address_line`, `sub_district`, `district`, `province`, `postal_code`, `country`), nested as `address` in JSON.
- **Tenant:** `tenant_id` is a `UUID NOT NULL` column with no foreign key. `POST` takes it in the body, `GET /sellers` filters with `?tenant_id=`, and get, update and delete use the seller `id` (UUID v7, globally unique). `tenant_id` cannot change after creation.
- **Users:** a seller has many users, and a user may be in many sellers. Adding a user twice to one seller returns 409. Removing a user is a hard delete, and the user can be added again.
- **SKUs:** each seller has its own rows, and two sellers may have the same name and unit. In one seller, an active name (ignoring case) plus unit is unique, and a duplicate returns 409. Deleting is a soft delete, and adding the SKU again creates a new row with a new id. Only `price` and `detail` can be edited.
- **SKU edit:** `PUT` needs both `price` and `detail`. `"detail": null` clears it, and leaving it out returns 422, so a price change cannot clear it by accident.

Assumptions (cheap to change):
- Contact is `phone` only. There is no email column.
- `name` is unique per tenant among active sellers, ignoring case (as usernames are in user-service). A conflict returns 409.
- `country` is an ISO 3166-1 alpha-2 code, stored upper-case, and defaults to `TH`.
- The service has no authentication. A gateway in front of it must keep each caller to its own tenant's sellers.
- The gateway must also keep a seller from getting another tenant's users. `user_id` belongs to user-service and is stored without a lookup, so this service cannot check the user's tenant, or that the user exists.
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

## Database: `migrations/0002_seller_users.sql`
```sql
CREATE TABLE seller_users (
    seller_id  UUID        NOT NULL REFERENCES sellers(id),
    user_id    UUID        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT seller_users_pk PRIMARY KEY (seller_id, user_id)
);
```

- `user_id` refers to user-service, so it has no foreign key.
- `seller_users_pk` decides duplicates, so of two simultaneous requests that add the same user, one gets the 409. The repository maps a violation of it (by name) to `RepoError::UserAlreadyInSeller`. The key also serves the list, which is ordered by `user_id`.
- Rows stay stored when their seller is soft-deleted, but no endpoint returns or changes them.
- Each operation is one autocommitted statement that also checks that the seller is active. There are no transactions or row locks.
- The list is a `LEFT JOIN` from `sellers`. No rows means that the seller does not exist (404). One row of NULLs means that it has no users after the cursor (200 with empty `items`).

## Database: `migrations/0003_seller_skus.sql`
```sql
-- SKUs that a seller offers. Each seller has its own rows, even for the same name and unit.
-- Rows stay when they are soft-deleted, and when their seller is.
CREATE TABLE seller_skus (
    id         UUID        PRIMARY KEY,             -- uuid v7, generated in Rust
    seller_id  UUID        NOT NULL REFERENCES sellers(id),
    sku_name   TEXT        NOT NULL,
    uom        TEXT        NOT NULL,                -- unit of measure, an enum in Rust
    price      BIGINT      NOT NULL,                -- satang, never negative (checked in Rust)
    detail     TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ
);

-- One active row per seller, name and unit, so a deleted SKU can be added again.
-- Named so the app can map the unique violation to a 409.
CREATE UNIQUE INDEX seller_skus_name_uom_active_uq
    ON seller_skus (seller_id, lower(sku_name), uom) WHERE deleted_at IS NULL;

-- Keyset pagination of one seller's active SKUs: GET /sellers/{id}/skus?after=...
CREATE INDEX seller_skus_seller_id_idx ON seller_skus (seller_id, id) WHERE deleted_at IS NULL;
```

- `seller_skus_name_uom_active_uq` decides duplicates, as `sellers_name_active_uq` does for seller names. The repository maps it (by name) to `RepoError::SkuAlreadyInSeller`.
- Rows stay stored when their seller is soft-deleted. An add that races the deletion answers 201 (row kept, but hidden) or 404 (no row).
- The list uses `LEFT JOIN LATERAL` with the `LIMIT` inside, so it reads one page of `seller_skus_seller_id_idx`. On a seller with 2,000 SKUs, a plain `LEFT JOIN` read and sorted all of them to return 51.

## API

| Method | Path | Behaviour |
|---|---|---|
| POST | `/sellers` | Create. 201 with the seller. 409 if the name is taken in the tenant, 422 if the body is invalid. |
| GET | `/sellers?tenant_id=&after=&limit=` | Active sellers ordered by id, `{items, next_cursor}`. `limit` defaults to 50 and must be 1-100. `tenant_id` is optional. |
| GET | `/sellers/{id}` | One seller. 404 if it is missing or deleted. |
| PUT | `/sellers/{id}` | Replace `name`, `phone` and `address`. 200 with the seller. 404, 409 or 422. |
| DELETE | `/sellers/{id}` | Soft delete. 204, or 404 if it is missing or already deleted. |
| GET | `/sellers/{id}/users?after=&limit=` | The seller's users ordered by `user_id`, `{items, next_cursor}`. `after` is a `user_id`, and `limit` follows the same rules as `GET /sellers`. 200 with empty `items` if the seller has no users. 404 if the seller is missing or deleted. |
| POST | `/sellers/{id}/users` | Add a user. 201 with `{user_id, created_at}`. 404 if the seller is missing or deleted, 409 if the user is already in the seller, 422 if the body is invalid. |
| DELETE | `/sellers/{id}/users/{user_id}` | Remove a user (hard delete). 204, or 404 if the seller is missing or deleted, or the user is not in it. |
| GET | `/sellers/{id}/skus?after=&limit=` | The seller's active SKUs ordered by `id`, `{items, next_cursor}`, paged like `GET /sellers`. 404 if the seller is missing or deleted. |
| POST | `/sellers/{id}/skus` | Add a SKU. 201 with the SKU. 404 if the seller is missing or deleted, 409 if the seller has an active SKU with that name and unit, 422 if the body is invalid. |
| PUT | `/sellers/{id}/skus/{sku_id}` | Replace `price` and `detail`. 200 with the SKU. 404 if the seller is missing or deleted, or the SKU is deleted or not in it. 422 if the body is invalid or has another field. |
| DELETE | `/sellers/{id}/skus/{sku_id}` | Soft delete. 204, or 404 in the same cases as `PUT`. |

A non-UUID `id`, `user_id` or `sku_id` in a path, `tenant_id` or `after` returns 400. A `limit` outside 1-100 returns 422. Every error body is `{"error": "..."}`.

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

`POST /sellers/{id}/users` body:

```json
{ "user_id": "0193b3a4-7c00-7000-8000-00000000000a" }
```

`POST /sellers/{id}/skus` body (`detail` is optional), then the `PUT` body:

```json
{ "sku_name": "โคล่า", "uom": "EA", "price": 1500, "detail": "325 ml" }
```
```json
{ "price": 1800, "detail": null }
```

The response is `id`, `sku_name`, `uom`, `price`, `detail`, `created_at` and `updated_at`.

Validation (errors name the field, e.g. `phone: must have 6-15 digits ...`):
- The body and `address` must be JSON objects. An array returns 422, even when its values are valid and in field order.
- Text fields are trimmed, must be non-blank and must not contain U+0000 (Postgres cannot store it). The maximum length is counted in characters, so Thai text is measured fairly: name 200, `address_line` 500, `sub_district`/`district`/`province` 100, `postal_code` 16.
- `phone`: an optional leading `+`, then digits separated by spaces or `-`. It must have 6-15 digits and at most 32 characters.
- `country`: two ASCII letters, stored upper-case.
- Unknown fields are rejected with 422. This includes `tenant_id` in a `PUT` body, so a client cannot believe it moved a seller to another tenant.
- `user_id` must not be the all-zero UUID, because the list uses that value as its start cursor. It returns 422 in a body and 400 in a path.
- `sku_name` has at most 200 characters, and `detail` at most 2,000. Both follow the text rules above.
- `uom`: exactly one of `EA`, `PC`, `PK`, `BOX`, `CS`, `SET`, `DZ`, `ROL`, `BAG`, `KG`, `G`, `L`, `ML`, in upper case. Each is a unit of its own.
- `price`: an integer in satang, zero or more.

## Code
- `domain.rs`: `Text<MAX>`, a generic non-blank, trimmed text type whose length limit is a const generic. `SellerName`, `AddressLine`, `AreaName` and `PostalCode` are aliases of it. `Phone`, `CountryCode`, `TenantId`, `Address`, `SellerDetails` (the editable fields) and `Seller`. `UserId` is a UUID that is never all-zero, and `SellerUser` is one entry of a seller's user list. `Uom` is an enum, `Price` is a non-negative integer, `Sku` is the add body, `SkuUpdate` is the edit body, and `SellerSku` is the response. The same types validate request JSON (`serde(try_from)`) and rows from Postgres (`sqlx(try_from)`).
- `json_object.rs`: serde's derived code also fills a struct from a JSON array by position. This module accepts an object only. `AppJson` in `routes.rs` uses it for every request body, so a new endpoint that takes `AppJson` needs nothing more. A field that is itself a struct, such as `address`, needs `#[serde(deserialize_with = "json_object::deserialize")]`.
- `repo/mod.rs`: `SellerRepository` (`create`, `list`, `find`, `update`, `soft_delete`, `add_user`, `list_users`, `remove_user`, `add_sku`, `list_skus`, `update_sku`, `soft_delete_sku`) and `RepoError { NameTaken, UserAlreadyInSeller, SkuAlreadyInSeller, Backend }`.
- `repo/postgres.rs`: runtime-checked sqlx queries. `bind_details` binds the editable fields in one place for both insert and update. `joined_items` turns the joined rows of both lists under a seller into "no seller", "no items" or the items.
- `repo/memory.rs`: test-only `RwLock<BTreeMap>` store. The map is sorted by id like the primary key, so listing is a range scan. Each seller's users are a second map inside its row, so they stay when the seller is soft-deleted. SKUs are stored the same way, with their own delete marker.
- `routes.rs`: router, handlers and the API tests. `CreateSellerRequest` lists its fields explicitly instead of using `#[serde(flatten)]`, because flatten drops the field name from error messages and cannot reject unknown fields. All list handlers share `PageSize`, which validates `limit` and builds the `Page` with its `next_cursor`.
- `error.rs`, `config.rs`, `main.rs`: the user-service versions, without password and login code.

## Tests
Unit tests run against the in-memory repository with `tower::ServiceExt::oneshot`, so no database is needed.
- domain: trimming and character-based limits (Thai), U+0000 rejected in every field, phone formats accepted and rejected, country normalisation and default, `TenantId` JSON, `UserId` JSON and all-zero rejection, `SellerDetails` round trip and unknown-field rejection.
- config: `PORT` parsing.
- postgres: unique violations map to `RepoError` by constraint name.
- error: status and body for each variant, internal errors do not leak, `RepoError` conversion.
- routes: create then get; name unique per tenant, ignoring case; invalid bodies (blank name, bad phone, bad country, missing or bad tenant, unknown field) return 422 and create nothing; validation errors name the field; list paginates with `next_cursor` and filters by tenant; bad `limit` returns 422 and bad UUIDs return 400; update replaces fields, keeps `tenant_id` and `created_at`, and bumps `updated_at`; update rejects `tenant_id` and a taken name but allows its own name in another case; delete hides the seller (get, put and delete return 404, list excludes it) and frees the name; unknown and malformed ids.
- routes, users of a seller: an added user is listed, and a seller with no users returns an empty page; a duplicate returns 409; the same user can be in two sellers, and removing it from one leaves the other; a removed user can be added again; the list pages in `user_id` order, with a default of 50 and a maximum of 100; invalid bodies return 422 and add nothing; bad `limit` returns 422 and bad UUIDs return 400; a missing or deleted seller returns 404 on all three endpoints.
- domain, SKUs: the exact unit codes, price bounds, and `detail` optional when adding but required when editing.
- routes, SKUs of a seller: an added SKU is listed; name and unit are unique per seller, ignoring case; an edit changes only price and detail; a deleted SKU is hidden and can be added again with a new id; another seller's SKU returns 404; the list pages in `id` order and skips deleted SKUs; invalid requests return 422 or 400; a missing or deleted seller returns 404 on all four endpoints.
- routes, JSON arrays: an array as the body of each of the five endpoints that take one, or as `address`, returns 422 and changes no seller, user or SKU; broken JSON still returns 400.

## Verification
1. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (48 tests), and `cargo build` with no warnings.
2. Against Postgres 17: the migrations apply on startup. The `/sellers` and `/sellers/{id}` endpoints were checked with `curl`, including Thai data, a 409 on a case-insensitive duplicate, cursor pagination, a 422 for `tenant_id` in a `PUT` body, a 404 after delete, and reuse of a deleted name. `EXPLAIN` shows an index-only scan on `sellers_tenant_id_idx` for the tenant list. The `/sellers/{id}/users` endpoints were checked over HTTP too: in 20 rounds of 10 simultaneous adds of one user, each round gave one 201 and nine 409s. In 200 races between adding a user and deleting the seller, the add answered 201 (row kept) or 404 (no row), and the list answered 404 afterwards. The `/sellers/{id}/skus` endpoints were checked the same way: in 20 rounds of 10 simultaneous adds of one SKU, each round gave one 201 and nine 409s. In 600 races between adding a SKU and deleting the seller, the add answered 201 with one row (240) or 404 with none (360), and the list answered 404 afterwards.
3. Docker: the image builds, logs `seller-service listening` on `PORT`, serves requests against the database, and `docker stop` exits 0 in about 0.3 s, with the shutdown log line.
