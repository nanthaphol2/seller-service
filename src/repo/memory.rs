//! In-memory `SellerRepository` used as a test double for handler tests.
//!
//! It mirrors the Postgres semantics the API relies on: case-insensitive name
//! uniqueness among active sellers of the same tenant only, soft delete, keyset
//! pagination ordered by id, SKUs that are unique per seller, name and unit while active,
//! and users and SKUs that stay stored when their seller is deleted.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    ops::Bound,
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{RepoError, RepoResult, SellerRepository};
use crate::domain::{
    Seller, SellerDetails, SellerSku, SellerUser, Sku, SkuUpdate, TenantId, UserId,
};

/// A stored SKU row, with the soft-delete marker hidden from the API.
#[derive(Debug, Clone)]
struct StoredSku {
    sku: SellerSku,
    deleted_at: Option<DateTime<Utc>>,
}

/// A stored seller row with its users and SKUs, and the soft-delete marker hidden from the API.
#[derive(Debug, Clone)]
struct StoredSeller {
    seller: Seller,
    /// Sorted by user id, like the `seller_users` primary key.
    users: BTreeMap<Uuid, SellerUser>,
    /// Sorted by SKU id, deleted rows included.
    skus: BTreeMap<Uuid, StoredSku>,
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

/// The active SKU `sku_id` of the active seller `seller_id`, if there is one.
fn active_sku_mut(
    rows: &mut BTreeMap<Uuid, StoredSeller>,
    seller_id: Uuid,
    sku_id: Uuid,
) -> Option<&mut StoredSku> {
    rows.get_mut(&seller_id)
        .filter(|row| active(row))?
        .skus
        .get_mut(&sku_id)
        .filter(|row| row.deleted_at.is_none())
}

/// The key range "strictly after the cursor", or everything without one.
fn after_cursor(after: Option<Uuid>) -> (Bound<Uuid>, Bound<Uuid>) {
    (
        after.map_or(Bound::Unbounded, Bound::Excluded),
        Bound::Unbounded,
    )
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
            users: BTreeMap::new(),
            skus: BTreeMap::new(),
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
        Ok(self
            .read()
            .range(after_cursor(after))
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

    async fn add_user(&self, seller_id: Uuid, user_id: UserId) -> RepoResult<Option<SellerUser>> {
        let mut rows = self.write();
        let Some(row) = rows.get_mut(&seller_id).filter(|row| active(row)) else {
            return Ok(None);
        };
        // The entry API looks the key up once for both the check and the insert.
        match row.users.entry(user_id.as_uuid()) {
            Entry::Occupied(_) => Err(RepoError::UserAlreadyInSeller),
            Entry::Vacant(slot) => {
                let user = SellerUser {
                    user_id,
                    created_at: Utc::now(),
                };
                Ok(Some(slot.insert(user).clone()))
            }
        }
    }

    async fn list_users(
        &self,
        seller_id: Uuid,
        after: Option<Uuid>,
        limit: u32,
    ) -> RepoResult<Option<Vec<SellerUser>>> {
        Ok(self
            .read()
            .get(&seller_id)
            .filter(|row| active(row))
            .map(|row| {
                row.users
                    .range(after_cursor(after))
                    .take(limit as usize)
                    .map(|(_, user)| user.clone())
                    .collect()
            }))
    }

    async fn remove_user(&self, seller_id: Uuid, user_id: UserId) -> RepoResult<bool> {
        Ok(self
            .write()
            .get_mut(&seller_id)
            .filter(|row| active(row))
            .and_then(|row| row.users.remove(&user_id.as_uuid()))
            .is_some())
    }

    async fn add_sku(&self, seller_id: Uuid, sku: &Sku) -> RepoResult<Option<SellerSku>> {
        let mut rows = self.write();
        let Some(seller) = rows.get_mut(&seller_id).filter(|row| active(row)) else {
            return Ok(None);
        };
        let name = sku.sku_name.as_str().to_lowercase();
        let taken = seller.skus.values().any(|row| {
            row.deleted_at.is_none()
                && row.sku.sku.uom == sku.uom
                && row.sku.sku.sku_name.as_str().to_lowercase() == name
        });
        if taken {
            return Err(RepoError::SkuAlreadyInSeller);
        }
        let now = Utc::now();
        let sku = SellerSku {
            id: Uuid::now_v7(),
            sku: sku.clone(),
            created_at: now,
            updated_at: now,
        };
        let stored = StoredSku {
            sku: sku.clone(),
            deleted_at: None,
        };
        seller.skus.insert(sku.id, stored);
        Ok(Some(sku))
    }

    async fn list_skus(
        &self,
        seller_id: Uuid,
        after: Option<Uuid>,
        limit: u32,
    ) -> RepoResult<Option<Vec<SellerSku>>> {
        Ok(self
            .read()
            .get(&seller_id)
            .filter(|row| active(row))
            .map(|row| {
                row.skus
                    .range(after_cursor(after))
                    .filter(|(_, row)| row.deleted_at.is_none())
                    .take(limit as usize)
                    .map(|(_, row)| row.sku.clone())
                    .collect()
            }))
    }

    async fn update_sku(
        &self,
        seller_id: Uuid,
        sku_id: Uuid,
        update: &SkuUpdate,
    ) -> RepoResult<Option<SellerSku>> {
        Ok(
            active_sku_mut(&mut self.write(), seller_id, sku_id).map(|row| {
                row.sku.sku.price = update.price;
                row.sku.sku.detail = update.detail.clone();
                row.sku.updated_at = Utc::now();
                row.sku.clone()
            }),
        )
    }

    async fn soft_delete_sku(&self, seller_id: Uuid, sku_id: Uuid) -> RepoResult<bool> {
        Ok(active_sku_mut(&mut self.write(), seller_id, sku_id)
            .map(|row| {
                let now = Utc::now();
                row.deleted_at = Some(now);
                row.sku.updated_at = now;
            })
            .is_some())
    }
}
