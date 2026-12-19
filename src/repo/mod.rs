//! Storage abstraction for sellers.
//!
//! Handlers depend on the `SellerRepository` trait rather than on Postgres
//! directly, so tests can swap in the in-memory implementation.

use std::future::Future;

use uuid::Uuid;

use crate::domain::{Seller, SellerDetails, TenantId};

#[cfg(test)]
pub mod memory;
pub mod postgres;

/// Failures a repository can report.
#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    /// An active seller of the same tenant already has this name (case-insensitive).
    #[error("seller name already taken")]
    NameTaken,
    /// Any other storage failure.
    #[error(transparent)]
    Backend(#[from] anyhow::Error),
}

/// Shorthand for repository results.
pub type RepoResult<T> = Result<T, RepoError>;

/// Persistence operations for sellers.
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
}
