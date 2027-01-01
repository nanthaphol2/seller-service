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
