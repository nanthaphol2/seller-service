//! Postgres implementation of `SellerRepository` using runtime-checked sqlx queries.

use sqlx::{PgPool, Postgres, postgres::PgArguments, query::QueryAs};
use uuid::Uuid;

use super::{RepoError, RepoResult, SellerRepository};
use crate::domain::{Seller, SellerDetails, TenantId};

/// Unique index on active seller names per tenant (see `migrations/0001_init.sql`).
const NAME_UNIQUE: &str = "sellers_name_active_uq";

/// Columns that make up a `Seller`. A macro (not a `const`) because `concat!`
/// only accepts literals, and that lets every query be a `&'static str`.
macro_rules! seller_columns {
    () => {
        "id, tenant_id, name, phone, address_line, sub_district, district, province, \
         postal_code, country, created_at, updated_at"
    };
}

/// Keyset page of active sellers. `$1` is the cursor: the nil UUID when there is
/// none, which sorts before every v7 id. A plain `id > $1` (rather than
/// `$1 IS NULL OR id > $1`) lets Postgres start the index scan at the cursor.
macro_rules! list_sql {
    ($filter:literal, $limit:literal) => {
        concat!(
            "SELECT ",
            seller_columns!(),
            " FROM sellers WHERE deleted_at IS NULL AND id > $1",
            $filter,
            " ORDER BY id LIMIT ",
            $limit
        )
    };
}

impl From<sqlx::Error> for RepoError {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db_error) = &error
            && db_error.is_unique_violation()
            && db_error.constraint() == Some(NAME_UNIQUE)
        {
            return Self::NameTaken;
        }
        Self::Backend(error.into())
    }
}

/// A query returning `Seller` rows, with the editable fields bound as `$2`-`$9`
/// after `id` as `$1`. Shared by insert and update so the bind order is defined once.
fn bind_details<'q>(
    sql: &'static str,
    id: Uuid,
    details: &'q SellerDetails,
) -> QueryAs<'q, Postgres, Seller, PgArguments> {
    let address = &details.address;
    sqlx::query_as(sql)
        .bind(id)
        .bind(details.name.as_str())
        .bind(details.phone.as_str())
        .bind(address.address_line.as_str())
        .bind(address.sub_district.as_str())
        .bind(address.district.as_str())
        .bind(address.province.as_str())
        .bind(address.postal_code.as_str())
        .bind(address.country.as_str())
}

/// Repository backed by a Postgres connection pool.
#[derive(Debug, Clone)]
pub struct PgSellerRepository {
    pool: PgPool,
}

impl PgSellerRepository {
    /// Wrap an existing pool. `PgPool` is internally reference-counted, so this is cheap.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl SellerRepository for PgSellerRepository {
    async fn create(&self, tenant_id: TenantId, details: &SellerDetails) -> RepoResult<Seller> {
        let sql = concat!(
            "INSERT INTO sellers (id, name, phone, address_line, sub_district, district, \
             province, postal_code, country, tenant_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING ",
            seller_columns!()
        );
        Ok(bind_details(sql, Uuid::now_v7(), details)
            .bind(tenant_id)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn list(
        &self,
        tenant_id: Option<TenantId>,
        after: Option<Uuid>,
        limit: u32,
    ) -> RepoResult<Vec<Seller>> {
        let cursor = after.unwrap_or(Uuid::nil());
        let limit = i64::from(limit);
        // Two fixed statements instead of `$2 IS NULL OR tenant_id = $2`, so each
        // prepared plan uses the right index (`sellers_tenant_id_idx` or the primary key).
        let query = match tenant_id {
            Some(tenant_id) => sqlx::query_as(list_sql!(" AND tenant_id = $2", "$3"))
                .bind(cursor)
                .bind(tenant_id),
            None => sqlx::query_as(list_sql!("", "$2")).bind(cursor),
        };
        Ok(query.bind(limit).fetch_all(&self.pool).await?)
    }

    async fn find(&self, id: Uuid) -> RepoResult<Option<Seller>> {
        Ok(sqlx::query_as(concat!(
            "SELECT ",
            seller_columns!(),
            " FROM sellers WHERE id = $1 AND deleted_at IS NULL"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn update(&self, id: Uuid, details: &SellerDetails) -> RepoResult<Option<Seller>> {
        let sql = concat!(
            "UPDATE sellers SET name = $2, phone = $3, address_line = $4, sub_district = $5, \
             district = $6, province = $7, postal_code = $8, country = $9, updated_at = now() \
             WHERE id = $1 AND deleted_at IS NULL RETURNING ",
            seller_columns!()
        );
        Ok(bind_details(sql, id, details)
            .fetch_optional(&self.pool)
            .await?)
    }

    async fn soft_delete(&self, id: Uuid) -> RepoResult<bool> {
        let result = sqlx::query(
            "UPDATE sellers SET deleted_at = now(), updated_at = now() \
             WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
