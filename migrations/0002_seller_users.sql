-- Which users belong to which seller. user_id refers to user-service, so it has no FK.
-- Rows are hard-deleted, but stay when their seller is soft-deleted.
CREATE TABLE seller_users (
    seller_id  UUID        NOT NULL REFERENCES sellers(id),
    user_id    UUID        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT seller_users_pk PRIMARY KEY (seller_id, user_id)
);
