//! In-memory `SellerRepository` used as a test double for handler tests.
//!
//! It mirrors the Postgres semantics the API relies on: case-insensitive name
//! uniqueness among active sellers of the same tenant only, soft delete, and
//! keyset pagination ordered by id.

use std::{
    collections::BTreeMap,
    ops::Bound,
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{RepoError, RepoResult, SellerRepository};
use crate::domain::{Seller, SellerDetails, TenantId};

/// A stored seller row, including the soft-delete marker hidden from the API.
#[derive(Debug, Clone)]
struct StoredSeller {
    seller: Seller,
    deleted_at: Option<DateTime<Utc>>,
}

/// Thread-safe in-memory seller store.
///
/// A `BTreeMap` keeps rows sorted by id, like the primary key index, so listing
/// is a range scan instead of a sort.
#[derive(Debug, Default)]
pub struct InMemoryRepo {
    sellers: RwLock<BTreeMap<Uuid, StoredSeller>>,
}

impl InMemoryRepo {
    fn read(&self) -> RwLockReadGuard<'_, BTreeMap<Uuid, StoredSeller>> {
        self.sellers
            .read()
            .expect("test repo lock poisoned by a panicking test")
    }

    fn write(&self) -> RwLockWriteGuard<'_, BTreeMap<Uuid, StoredSeller>> {
        self.sellers
            .write()
            .expect("test repo lock poisoned by a panicking test")
    }
}

/// Active sellers only.
fn active(row: &StoredSeller) -> bool {
    row.deleted_at.is_none()
}

/// Whether an active seller of `tenant_id`, other than `except`, already has `name`.
fn name_taken(
    rows: &BTreeMap<Uuid, StoredSeller>,
    tenant_id: TenantId,
    name: &str,
    except: Option<Uuid>,
) -> bool {
    let name = name.to_lowercase();
    rows.values().any(|row| {
        active(row)
            && row.seller.tenant_id == tenant_id
            && Some(row.seller.id) != except
            && row.seller.details.name.as_str().to_lowercase() == name
    })
}

impl SellerRepository for InMemoryRepo {
    async fn create(&self, tenant_id: TenantId, details: &SellerDetails) -> RepoResult<Seller> {
        let mut rows = self.write();
        if name_taken(&rows, tenant_id, details.name.as_str(), None) {
            return Err(RepoError::NameTaken);
        }
        let now = Utc::now();
        let seller = Seller {
            id: Uuid::now_v7(),
            tenant_id,
            details: details.clone(),
            created_at: now,
            updated_at: now,
        };
        let stored = StoredSeller {
            seller: seller.clone(),
            deleted_at: None,
        };
        rows.insert(seller.id, stored);
        Ok(seller)
    }

    async fn list(
        &self,
        tenant_id: Option<TenantId>,
        after: Option<Uuid>,
        limit: u32,
    ) -> RepoResult<Vec<Seller>> {
        // `(Excluded, Unbounded)` is the range "strictly after the cursor".
        let range = (
            after.map_or(Bound::Unbounded, Bound::Excluded),
            Bound::Unbounded,
        );
        Ok(self
            .read()
            .range(range)
            .map(|(_, row)| row)
            .filter(|row| active(row) && tenant_id.is_none_or(|id| row.seller.tenant_id == id))
            .take(limit as usize)
            .map(|row| row.seller.clone())
            .collect())
    }

    async fn find(&self, id: Uuid) -> RepoResult<Option<Seller>> {
        Ok(self
            .read()
            .get(&id)
            .filter(|row| active(row))
            .map(|row| row.seller.clone()))
    }

    async fn update(&self, id: Uuid, details: &SellerDetails) -> RepoResult<Option<Seller>> {
        let mut rows = self.write();
        let Some(tenant_id) = rows
            .get(&id)
            .filter(|row| active(row))
            .map(|row| row.seller.tenant_id)
        else {
            return Ok(None);
        };
        if name_taken(&rows, tenant_id, details.name.as_str(), Some(id)) {
            return Err(RepoError::NameTaken);
        }
        let seller = &mut rows
            .get_mut(&id)
            .expect("row was found under the same write lock")
            .seller;
        seller.details = details.clone();
        seller.updated_at = Utc::now();
        Ok(Some(seller.clone()))
    }

    async fn soft_delete(&self, id: Uuid) -> RepoResult<bool> {
        Ok(self
            .write()
            .get_mut(&id)
            .filter(|row| active(row))
            .map(|row| {
                let now = Utc::now();
                row.deleted_at = Some(now);
                row.seller.updated_at = now;
            })
            .is_some())
    }
}
