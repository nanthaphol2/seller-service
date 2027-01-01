//! Storage abstraction for sellers, their users and their SKUs.
//!
//! Handlers depend on the `SellerRepository` trait rather than on Postgres
//! directly, so tests can swap in the in-memory implementation.

use std::future::Future;

use uuid::Uuid;

use crate::domain::{
    Seller, SellerDetails, SellerSku, SellerUser, Sku, SkuUpdate, TenantId, UserId,
};

#[cfg(test)]
pub mod memory;
pub mod postgres;

/// Failures a repository can report.
#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    /// An active seller of the same tenant already has this name (case-insensitive).
    #[error("seller name already taken")]
    NameTaken,
    /// The user already belongs to the seller.
    #[error("user already in seller")]
    UserAlreadyInSeller,
    /// The seller already has an active SKU with this name (case-insensitive) and unit.
    #[error("sku already in seller")]
    SkuAlreadyInSeller,
    /// Any other storage failure.
    #[error(transparent)]
    Backend(#[from] anyhow::Error),
}

/// Shorthand for repository results.
pub type RepoResult<T> = Result<T, RepoError>;

/// Persistence operations for sellers, their users and their SKUs.
///
/// Every method ignores soft-deleted sellers: to callers they do not exist.
///
/// Methods return `impl Future<...> + Send` instead of being written as
/// `async fn`. That form lets the trait require the futures to be `Send`, which
/// axum needs to run handlers across threads. Implementations can still be
/// written with `async fn`.
pub trait SellerRepository: Send + Sync + 'static {
    /// Insert a new seller of `tenant_id`.
    ///
    /// # Errors
    ///
    /// Returns `RepoError::NameTaken` if an active seller of the tenant has the name.
    fn create(
        &self,
        tenant_id: TenantId,
        details: &SellerDetails,
    ) -> impl Future<Output = RepoResult<Seller>> + Send;

    /// List active sellers ordered by id, starting after `after` (keyset pagination).
    ///
    /// # Arguments
    ///
    /// * `tenant_id` - Return only sellers of this tenant, or of every tenant if `None`.
    /// * `after` - Return only sellers with an id greater than this.
    /// * `limit` - Maximum number of sellers to return.
    fn list(
        &self,
        tenant_id: Option<TenantId>,
        after: Option<Uuid>,
        limit: u32,
    ) -> impl Future<Output = RepoResult<Vec<Seller>>> + Send;

    /// Find an active seller by id.
    fn find(&self, id: Uuid) -> impl Future<Output = RepoResult<Option<Seller>>> + Send;

    /// Replace an active seller's editable fields and refresh `updated_at`.
    ///
    /// Returns `Ok(None)` if the seller does not exist.
    ///
    /// # Errors
    ///
    /// Returns `RepoError::NameTaken` if another active seller of the same tenant
    /// has the name.
    fn update(
        &self,
        id: Uuid,
        details: &SellerDetails,
    ) -> impl Future<Output = RepoResult<Option<Seller>>> + Send;

    /// Soft-delete an active seller. Returns `false` if the seller does not exist.
    fn soft_delete(&self, id: Uuid) -> impl Future<Output = RepoResult<bool>> + Send;

    /// Add a user to an active seller.
    ///
    /// Returns `Ok(None)` if the seller does not exist.
    ///
    /// # Errors
    ///
    /// Returns `RepoError::UserAlreadyInSeller` if the user already belongs to the seller.
    fn add_user(
        &self,
        seller_id: Uuid,
        user_id: UserId,
    ) -> impl Future<Output = RepoResult<Option<SellerUser>>> + Send;

    /// List an active seller's users ordered by user id (keyset pagination).
    ///
    /// Returns `Ok(None)` if the seller does not exist, and an empty list if it has
    /// no users after the cursor.
    ///
    /// # Arguments
    ///
    /// * `seller_id` - The seller whose users to return.
    /// * `after` - Return only users with an id greater than this.
    /// * `limit` - Maximum number of users to return.
    fn list_users(
        &self,
        seller_id: Uuid,
        after: Option<Uuid>,
        limit: u32,
    ) -> impl Future<Output = RepoResult<Option<Vec<SellerUser>>>> + Send;

    /// Remove a user from an active seller. The row is deleted, not marked.
    ///
    /// Returns `false` if the seller does not exist or the user is not in it.
    fn remove_user(
        &self,
        seller_id: Uuid,
        user_id: UserId,
    ) -> impl Future<Output = RepoResult<bool>> + Send;

    /// Add a SKU to an active seller, always as a new row.
    ///
    /// Returns `Ok(None)` if the seller does not exist.
    ///
    /// # Errors
    ///
    /// Returns `RepoError::SkuAlreadyInSeller` if the seller already has an active SKU
    /// with the same name and unit.
    fn add_sku(
        &self,
        seller_id: Uuid,
        sku: &Sku,
    ) -> impl Future<Output = RepoResult<Option<SellerSku>>> + Send;

    /// List an active seller's active SKUs ordered by id (keyset pagination).
    ///
    /// Returns `Ok(None)` if the seller does not exist, and an empty list if it has
    /// no SKUs after the cursor.
    ///
    /// # Arguments
    ///
    /// * `seller_id` - The seller whose SKUs to return.
    /// * `after` - Return only SKUs with an id greater than this.
    /// * `limit` - Maximum number of SKUs to return.
    fn list_skus(
        &self,
        seller_id: Uuid,
        after: Option<Uuid>,
        limit: u32,
    ) -> impl Future<Output = RepoResult<Option<Vec<SellerSku>>>> + Send;

    /// Replace an active SKU's editable fields and refresh `updated_at`.
    ///
    /// Returns `Ok(None)` if the seller does not exist or the SKU is not in it.
    fn update_sku(
        &self,
        seller_id: Uuid,
        sku_id: Uuid,
        update: &SkuUpdate,
    ) -> impl Future<Output = RepoResult<Option<SellerSku>>> + Send;

    /// Soft-delete an active SKU.
    ///
    /// Returns `false` if the seller does not exist or the SKU is not in it.
    fn soft_delete_sku(
        &self,
        seller_id: Uuid,
        sku_id: Uuid,
    ) -> impl Future<Output = RepoResult<bool>> + Send;
}
