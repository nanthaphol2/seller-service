-- Sellers on the platform. Soft-deleted rows keep their data but are invisible to the API.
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
    country      TEXT NOT NULL DEFAULT 'TH',   -- ISO 3166-1 alpha-2
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at   TIMESTAMPTZ
);

-- Names are unique per tenant among active sellers, so a deleted seller's name can be reused.
-- Named so the app can map the unique violation to a 409.
CREATE UNIQUE INDEX sellers_name_active_uq
    ON sellers (tenant_id, lower(name)) WHERE deleted_at IS NULL;

-- Keyset pagination of one tenant's active sellers: GET /sellers?tenant_id=...&after=...
CREATE INDEX sellers_tenant_id_idx ON sellers (tenant_id, id) WHERE deleted_at IS NULL;
