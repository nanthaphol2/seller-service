//! Postgres implementation of `SellerRepository` using runtime-checked sqlx queries.

use sqlx::{FromRow, PgPool, Postgres, Row, postgres::PgArguments, query::QueryAs};
use uuid::Uuid;

use super::{RepoError, RepoResult, SellerRepository};
use crate::domain::{Seller, SellerDetails, SellerUser, TenantId, UserId};

/// Unique index on active seller names per tenant (see `migrations/0001_init.sql`).
const NAME_UNIQUE: &str = "sellers_name_active_uq";
/// Primary key of `seller_users` (see `migrations/0002_seller_users.sql`).
const SELLER_USERS_PK: &str = "seller_users_pk";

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
        {
            match db_error.constraint() {
                Some(NAME_UNIQUE) => return Self::NameTaken,
                Some(SELLER_USERS_PK) => return Self::UserAlreadyInSeller,
                Some(_) | None => {}
            }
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

    async fn add_user(&self, seller_id: Uuid, user_id: UserId) -> RepoResult<Option<SellerUser>> {
        // Selecting from `sellers` inserts nothing when the seller is missing or deleted.
        Ok(sqlx::query_as(
            "INSERT INTO seller_users (seller_id, user_id) \
             SELECT id, $2 FROM sellers WHERE id = $1 AND deleted_at IS NULL \
             RETURNING user_id, created_at",
        )
        .bind(seller_id)
        .bind(user_id.as_uuid())
        .fetch_optional(&self.pool)
        .await?)
    }

    async fn list_users(
        &self,
        seller_id: Uuid,
        after: Option<Uuid>,
        limit: u32,
    ) -> RepoResult<Option<Vec<SellerUser>>> {
        // The LEFT JOIN keeps the seller's row when no user matches, so one statement
        // tells "no such seller" (no rows) from "no users" (one row of NULLs).
        let rows = sqlx::query(
            "SELECT su.user_id, su.created_at FROM sellers s \
             LEFT JOIN seller_users su ON su.seller_id = s.id AND su.user_id > $2 \
             WHERE s.id = $1 AND s.deleted_at IS NULL ORDER BY su.user_id LIMIT $3",
        )
        .bind(seller_id)
        .bind(after.unwrap_or(Uuid::nil()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        // Slice patterns match on the number of rows, like `case []` / `case [row]` in Python.
        Ok(match rows.as_slice() {
            [] => None,
            [row] if row.try_get::<Option<Uuid>, _>("user_id")?.is_none() => Some(Vec::new()),
            // Collecting into a `Result` stops at the first row that fails to decode.
            rows => Some(
                rows.iter()
                    .map(SellerUser::from_row)
                    .collect::<Result<_, _>>()?,
            ),
        })
    }

    async fn remove_user(&self, seller_id: Uuid, user_id: UserId) -> RepoResult<bool> {
        let result = sqlx::query(
            "DELETE FROM seller_users su USING sellers s \
             WHERE su.seller_id = $1 AND su.user_id = $2 \
             AND s.id = su.seller_id AND s.deleted_at IS NULL",
        )
        .bind(seller_id)
        .bind(user_id.as_uuid())
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}

#[cfg(test)]
mod tests {
    use std::{error::Error, fmt};

    use sqlx::error::{DatabaseError, ErrorKind};

    use super::*;

    /// A unique violation of the named constraint, as Postgres would report it.
    #[derive(Debug)]
    struct UniqueViolation(&'static str);

    impl fmt::Display for UniqueViolation {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str(self.message())
        }
    }

    impl Error for UniqueViolation {}

    impl DatabaseError for UniqueViolation {
        fn message(&self) -> &str {
            "duplicate key value violates unique constraint"
        }

        fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
            self
        }

        fn constraint(&self) -> Option<&str> {
            Some(self.0)
        }

        fn kind(&self) -> ErrorKind {
            ErrorKind::UniqueViolation
        }
    }

    fn repo_error(constraint: &'static str) -> RepoError {
        sqlx::Error::Database(Box::new(UniqueViolation(constraint))).into()
    }

    #[test]
    fn unique_violations_map_by_constraint_name() {
        assert!(matches!(
            repo_error("sellers_name_active_uq"),
            RepoError::NameTaken
        ));
        assert!(matches!(
            repo_error("seller_users_pk"),
            RepoError::UserAlreadyInSeller
        ));
        assert!(matches!(repo_error("sellers_pkey"), RepoError::Backend(_)));
    }
}
