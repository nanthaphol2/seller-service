//! Validated domain types shared by the HTTP layer and the repositories.
//!
//! Request fields are parsed into these newtypes during JSON deserialization
//! (`#[serde(try_from = "String")]`), so a handler can never receive a blank name
//! or a malformed phone number. Rows read back from Postgres go through the same
//! checks (`#[sqlx(try_from = "String")]`).

use std::ops::RangeInclusive;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, de::IntoDeserializer};
use sqlx::{
    Decode, Postgres, Type,
    error::BoxDynError,
    postgres::{PgTypeInfo, PgValueRef},
};
use uuid::Uuid;

use crate::json_object;

/// Maximum length of a seller name in Unicode characters.
const NAME_MAX_LEN: usize = 200;
/// Maximum length of the street part of an address in Unicode characters.
const ADDRESS_LINE_MAX_LEN: usize = 500;
/// Maximum length of a sub-district, district or province name in Unicode characters.
const AREA_MAX_LEN: usize = 100;
/// Maximum length of a postal code in Unicode characters.
const POSTAL_CODE_MAX_LEN: usize = 16;
/// Allowed number of digits in a phone number (E.164 allows at most 15).
const PHONE_DIGITS: RangeInclusive<usize> = 6..=15;
/// Maximum length of a phone number including `+`, spaces and `-`.
const PHONE_MAX_LEN: usize = 32;
/// Maximum length of a SKU name in Unicode characters.
const SKU_NAME_MAX_LEN: usize = 200;
/// Maximum length of a SKU's detail text in Unicode characters.
const SKU_DETAIL_MAX_LEN: usize = 2000;
/// Country used when a request does not send one.
const DEFAULT_COUNTRY: &str = "TH";

/// Reasons a raw value fails domain validation.
///
/// The `Display` text becomes the client-facing error message. axum prefixes it
/// with the JSON path (e.g. `address.province: ...`), so it does not name the field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    /// A text field is blank or longer than `max` characters.
    #[error("must be 1-{max} characters and not blank")]
    Text {
        /// The field's maximum length in characters.
        max: usize,
    },
    /// A text field contains U+0000, which Postgres cannot store in a `TEXT` column.
    #[error("must not contain the NUL character (U+0000)")]
    NulCharacter,
    /// The phone number has a wrong digit count or a disallowed character.
    #[error("must have 6-15 digits, an optional leading '+', and only spaces or '-' between")]
    Phone,
    /// The country is not two ASCII letters.
    #[error("must be a 2-letter ISO 3166-1 country code such as TH")]
    Country,
    /// The user id is the nil UUID, which paging uses as its start cursor.
    #[error("must not be the all-zero UUID")]
    NilUserId,
    /// The price is below zero.
    #[error("must not be negative")]
    NegativePrice,
}

/// Return `value` without surrounding whitespace, reusing its buffer when nothing is trimmed.
fn into_trimmed(value: String) -> String {
    let trimmed = value.trim();
    if trimmed.len() == value.len() {
        value
    } else {
        trimmed.to_owned()
    }
}

/// Non-blank text of at most `MAX` Unicode characters, stored trimmed.
///
/// `MAX` is a const generic: a number that is part of the type, so `Text<100>` and
/// `Text<200>` are different types checked at compile time (Python has no equivalent).
/// Serializes as a plain JSON string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Text<const MAX: usize>(String);

impl<const MAX: usize> Text<MAX> {
    /// Borrow the text as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<const MAX: usize> TryFrom<String> for Text<MAX> {
    type Error = DomainError;

    /// Trim the value and check its length in characters (not bytes, so Thai text
    /// is measured fairly).
    ///
    /// # Errors
    ///
    /// Returns `DomainError::Text` if the trimmed value is empty or longer than `MAX`,
    /// and `DomainError::NulCharacter` if it contains U+0000.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let value = into_trimmed(value);
        if value.is_empty() || value.chars().count() > MAX {
            Err(DomainError::Text { max: MAX })
        } else if value.contains('\0') {
            Err(DomainError::NulCharacter)
        } else {
            Ok(Self(value))
        }
    }
}

// The two impls below let sqlx read `Option<Text<MAX>>` from a nullable column, which
// `#[sqlx(try_from = "String")]` cannot do. They apply the same checks.
impl<const MAX: usize> Type<Postgres> for Text<MAX> {
    fn type_info() -> PgTypeInfo {
        <String as Type<Postgres>>::type_info()
    }
}

impl<'r, const MAX: usize> Decode<'r, Postgres> for Text<MAX> {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        Ok(Self::try_from(<String as Decode<Postgres>>::decode(
            value,
        )?)?)
    }
}

/// Seller display name. Unique per tenant among active sellers, ignoring case.
pub type SellerName = Text<NAME_MAX_LEN>;
/// Street part of an address: house number, building, road.
pub type AddressLine = Text<ADDRESS_LINE_MAX_LEN>;
/// Sub-district, district or province name.
pub type AreaName = Text<AREA_MAX_LEN>;
/// Postal code. Free-form so non-Thai codes such as `SW1A 1AA` fit.
pub type PostalCode = Text<POSTAL_CODE_MAX_LEN>;
/// SKU name. Unique per seller and unit among active SKUs, ignoring case.
pub type SkuName = Text<SKU_NAME_MAX_LEN>;
/// Free-form description of a SKU.
pub type SkuDetail = Text<SKU_DETAIL_MAX_LEN>;

/// A contact phone number such as `+66 81-234-5678` or `021234567`, stored trimmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Phone(String);

impl Phone {
    /// Borrow the phone number as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Phone {
    type Error = DomainError;

    /// Check the format: an optional leading `+`, then digits separated by spaces or `-`.
    ///
    /// # Errors
    ///
    /// Returns `DomainError::Phone` if the value is too long, has another
    /// character, or does not have 6-15 digits.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let value = into_trimmed(value);
        let number = value.strip_prefix('+').unwrap_or(&value);
        let mut digits = 0;
        // `all` stops at the first byte the closure rejects; the closure also counts digits.
        let allowed = number.bytes().all(|byte| match byte {
            b'0'..=b'9' => {
                digits += 1;
                true
            }
            b' ' | b'-' => true,
            _ => false,
        });
        if allowed && value.len() <= PHONE_MAX_LEN && PHONE_DIGITS.contains(&digits) {
            Ok(Self(value))
        } else {
            Err(DomainError::Phone)
        }
    }
}

/// ISO 3166-1 alpha-2 country code, stored upper-case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct CountryCode(String);

impl CountryCode {
    /// Borrow the code as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for CountryCode {
    /// Thailand (`TH`), the platform's home country.
    fn default() -> Self {
        Self(DEFAULT_COUNTRY.to_owned())
    }
}

impl TryFrom<String> for CountryCode {
    type Error = DomainError;

    /// Accept two ASCII letters in any case and store them upper-case.
    ///
    /// # Errors
    ///
    /// Returns `DomainError::Country` for anything else.
    fn try_from(value: String) -> Result<Self, Self::Error> {
        let mut value = into_trimmed(value);
        if value.len() == 2 && value.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            value.make_ascii_uppercase();
            Ok(Self(value))
        } else {
            Err(DomainError::Country)
        }
    }
}

/// Identifier of the tenant a seller belongs to. Serialized as a plain UUID string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, sqlx::Type)]
#[serde(transparent)]
#[sqlx(transparent)]
pub struct TenantId(pub Uuid);

/// Identifier of a user in user-service. Serialized as a plain UUID string.
///
/// It is never the nil UUID. This service does not check that the user exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Uuid")]
pub struct UserId(Uuid);

impl UserId {
    /// Return the plain UUID, for example to bind it to a query.
    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl TryFrom<Uuid> for UserId {
    type Error = DomainError;

    /// Accept every UUID except the nil one.
    ///
    /// # Errors
    ///
    /// Returns `DomainError::NilUserId` for the nil (all-zero) UUID.
    fn try_from(value: Uuid) -> Result<Self, Self::Error> {
        if value.is_nil() {
            Err(DomainError::NilUserId)
        } else {
            Ok(Self(value))
        }
    }
}

/// A seller's postal address, nested as `address` in JSON.
///
/// `deny_unknown_fields` turns a misspelled field into a 422 instead of silently
/// dropping it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Address {
    /// House number, building and road.
    #[sqlx(try_from = "String")]
    pub address_line: AddressLine,
    /// Sub-district (tambon / khwaeng).
    #[sqlx(try_from = "String")]
    pub sub_district: AreaName,
    /// District (amphoe / khet).
    #[sqlx(try_from = "String")]
    pub district: AreaName,
    /// Province (changwat).
    #[sqlx(try_from = "String")]
    pub province: AreaName,
    /// Postal code.
    #[sqlx(try_from = "String")]
    pub postal_code: PostalCode,
    /// Country code; `TH` when omitted from a request.
    #[serde(default)]
    #[sqlx(try_from = "String")]
    pub country: CountryCode,
}

/// The editable fields of a seller: the body of `PUT /sellers/{id}`, and part of
/// the body of `POST /sellers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct SellerDetails {
    /// Display name.
    #[sqlx(try_from = "String")]
    pub name: SellerName,
    /// Contact phone number.
    #[sqlx(try_from = "String")]
    pub phone: Phone,
    /// Postal address. `flatten` reads it from the same row's columns.
    #[serde(deserialize_with = "json_object::deserialize")]
    #[sqlx(flatten)]
    pub address: Address,
}

/// A seller as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct Seller {
    /// Time-ordered UUID v7.
    pub id: Uuid,
    /// Tenant the seller belongs to. Set at creation and never changed.
    pub tenant_id: TenantId,
    /// Editable fields, flattened into the top-level JSON object.
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub details: SellerDetails,
    /// When the seller was created.
    pub created_at: DateTime<Utc>,
    /// When the seller was last modified.
    pub updated_at: DateTime<Utc>,
}

/// A user's membership of a seller, as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct SellerUser {
    /// The user, owned by user-service.
    #[sqlx(try_from = "Uuid")]
    pub user_id: UserId,
    /// When the user was added to the seller.
    pub created_at: DateTime<Utc>,
}

/// Unit of measure of a SKU. Every code is a unit of its own.
///
/// The variants are the exact upper-case codes in JSON (`"EA"`) and in the `uom`
/// column. The derives generate both conversions, so the list exists only here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, sqlx::Type)]
#[serde(rename_all = "UPPERCASE")]
#[sqlx(type_name = "text", rename_all = "UPPERCASE")]
pub enum Uom {
    /// Each.
    Ea,
    /// Piece.
    Pc,
    /// Pack.
    Pk,
    /// Box.
    Box,
    /// Case.
    Cs,
    /// Set.
    Set,
    /// Dozen.
    Dz,
    /// Roll.
    Rol,
    /// Bag.
    Bag,
    /// Kilogram.
    Kg,
    /// Gram.
    G,
    /// Litre.
    L,
    /// Millilitre.
    Ml,
}

/// Read a `Uom` from a JSON string and nothing else.
///
/// The derived `Deserialize` also takes serde's map form of an enum (`{"EA": null}`), and
/// serde_json reports any other type as a syntax error, which axum answers with a 400.
/// Reading a string first makes both an ordinary type error, which is a 422.
///
/// # Errors
///
/// Returns the deserializer's error if the value is not a string, or not one of the codes.
fn uom_from_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Uom, D::Error> {
    // `into_deserializer` wraps the string so that the derived code can read it as input.
    Uom::deserialize(String::deserialize(deserializer)?.into_deserializer())
}

/// A price in satang (1/100 baht), never negative. Serialized as a plain JSON integer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i64")]
pub struct Price(i64);

impl Price {
    /// Return the amount in satang, for example to bind it to a query.
    pub fn satang(self) -> i64 {
        self.0
    }
}

impl TryFrom<i64> for Price {
    type Error = DomainError;

    /// Accept zero and every positive amount.
    ///
    /// # Errors
    ///
    /// Returns `DomainError::NegativePrice` for an amount below zero.
    fn try_from(value: i64) -> Result<Self, Self::Error> {
        if value < 0 {
            Err(DomainError::NegativePrice)
        } else {
            Ok(Self(value))
        }
    }
}

/// What a seller offers: the body of `POST /sellers/{id}/skus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub struct Sku {
    /// Name of the product.
    #[sqlx(try_from = "String")]
    pub sku_name: SkuName,
    /// Unit that the price is for.
    #[serde(deserialize_with = "uom_from_string")]
    pub uom: Uom,
    /// Price of one unit.
    #[sqlx(try_from = "i64")]
    pub price: Price,
    /// Optional description; `None` when omitted from a request.
    pub detail: Option<SkuDetail>,
}

/// The editable fields of a SKU: the body of `PUT /sellers/{id}/skus/{sku_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkuUpdate {
    /// New price of one unit.
    pub price: Price,
    /// New description, or `None` to clear it.
    ///
    /// serde treats a missing `Option` field as `None`. Naming the deserializer turns
    /// that off, so a request that leaves `detail` out fails instead of clearing it.
    #[serde(deserialize_with = "Option::deserialize")]
    pub detail: Option<SkuDetail>,
}

/// One SKU of a seller, as returned by the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, sqlx::FromRow)]
pub struct SellerSku {
    /// Time-ordered UUID v7.
    pub id: Uuid,
    /// Name, unit, price and detail, flattened into the top-level JSON object.
    #[serde(flatten)]
    #[sqlx(flatten)]
    pub sku: Sku,
    /// When the SKU was added to the seller.
    pub created_at: DateTime<Utc>,
    /// When the SKU was last modified.
    pub updated_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn text_is_trimmed_and_bounded_in_characters() {
        let name = SellerName::try_from("  ร้านค้า  ".to_owned()).expect("valid");
        assert_eq!(name.as_str(), "ร้านค้า");
        // 200 Thai characters are 600 bytes but still within the character limit.
        assert!(SellerName::try_from("ก".repeat(NAME_MAX_LEN)).is_ok());
        for raw in ["", "   ", &"a".repeat(NAME_MAX_LEN + 1)] {
            assert_eq!(
                SellerName::try_from(raw.to_owned()),
                Err(DomainError::Text { max: NAME_MAX_LEN }),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn text_rejects_nul_characters() {
        for raw in ["\0", "a\0b", "\0a", "a\0"] {
            assert_eq!(
                SellerName::try_from(raw.to_owned()),
                Err(DomainError::NulCharacter),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn phone_accepts_common_formats() {
        for raw in ["0812345678", "+66 81-234-5678", " 02-123-4567 ", "123456"] {
            let phone = Phone::try_from(raw.to_owned()).expect(raw);
            assert_eq!(phone.as_str(), raw.trim());
        }
    }

    #[test]
    fn phone_rejects_bad_formats() {
        for raw in [
            "",
            "12345",
            "1234567890123456",
            "08-1234-abcd",
            "66+812345678",
            "++66812345678",
            "(02) 123 4567",
            &format!("0812345678{}", "-".repeat(PHONE_MAX_LEN)),
        ] {
            assert_eq!(
                Phone::try_from(raw.to_owned()),
                Err(DomainError::Phone),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn country_is_upper_cased_and_defaults_to_th() {
        let country = CountryCode::try_from(" jp ".to_owned()).expect("valid");
        assert_eq!(country.as_str(), "JP");
        assert_eq!(CountryCode::default().as_str(), DEFAULT_COUNTRY);
        for raw in ["", "T", "THA", "1A", "ไท"] {
            assert_eq!(
                CountryCode::try_from(raw.to_owned()),
                Err(DomainError::Country),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn tenant_id_is_a_plain_json_string() {
        let raw = "0193b3a4-7c00-7000-8000-000000000001";
        let tenant: TenantId = serde_json::from_value(json!(raw)).expect("valid");
        assert_eq!(tenant.0.to_string(), raw);
        assert_eq!(
            serde_json::to_value(tenant).expect("serializable"),
            json!(raw)
        );
    }

    #[test]
    fn user_id_is_a_plain_json_string_and_never_nil() {
        let raw = "0193b3a4-7c00-7000-8000-000000000001";
        let user: UserId = serde_json::from_value(json!(raw)).expect("valid");
        assert_eq!(user.as_uuid().to_string(), raw);
        assert_eq!(
            serde_json::to_value(user).expect("serializable"),
            json!(raw)
        );

        assert_eq!(UserId::try_from(Uuid::nil()), Err(DomainError::NilUserId));
        for bad in [json!(Uuid::nil()), json!("not-a-uuid"), json!(1)] {
            assert!(
                serde_json::from_value::<UserId>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn uom_accepts_exactly_the_listed_codes() {
        for code in [
            "EA", "PC", "PK", "BOX", "CS", "SET", "DZ", "ROL", "BAG", "KG", "G", "L", "ML",
        ] {
            let uom: Uom = serde_json::from_value(json!(code)).expect(code);
            assert_eq!(
                serde_json::to_value(uom).expect("serializable"),
                json!(code)
            );
        }
        for bad in [json!("CASE"), json!("ea"), json!(""), json!(null), json!(1)] {
            assert!(serde_json::from_value::<Uom>(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn price_is_a_whole_number_of_satang_and_never_negative() {
        for satang in [0, 1500, i64::MAX] {
            let price: Price = serde_json::from_value(json!(satang)).expect("valid");
            assert_eq!(price.satang(), satang);
            assert_eq!(serde_json::to_value(price).expect("serializable"), satang);
        }
        assert_eq!(Price::try_from(-1), Err(DomainError::NegativePrice));
        for bad in [json!(-1), json!(15.5), json!("1500"), json!(u64::MAX)] {
            assert!(
                serde_json::from_value::<Price>(bad.clone()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn sku_detail_may_be_omitted_only_when_adding() {
        let sku: Sku = serde_json::from_value(json!({
            "sku_name": " โคล่า ", "uom": "EA", "price": 1500
        }))
        .expect("valid");
        assert_eq!(sku.sku_name.as_str(), "โคล่า");
        assert_eq!(sku.detail, None);

        assert!(serde_json::from_value::<SkuUpdate>(json!({ "price": 1 })).is_err());
        let update: SkuUpdate =
            serde_json::from_value(json!({ "price": 1, "detail": null })).expect("valid");
        assert_eq!(update.detail, None);
    }

    #[test]
    fn seller_details_round_trip_with_default_country() {
        let input = json!({
            "name": "Shop",
            "phone": "0812345678",
            "address": {
                "address_line": "1 Sukhumvit Rd",
                "sub_district": "Khlong Toei",
                "district": "Khlong Toei",
                "province": "Bangkok",
                "postal_code": "10110"
            }
        });
        let details: SellerDetails = serde_json::from_value(input.clone()).expect("valid");
        assert_eq!(details.address.country, CountryCode::default());
        let mut expected = input;
        expected["address"]["country"] = json!(DEFAULT_COUNTRY);
        assert_eq!(
            serde_json::to_value(&details).expect("serializable"),
            expected
        );
    }

    #[test]
    fn seller_details_reject_nul_in_every_field() {
        let valid = json!({
            "name": "Shop",
            "phone": "0812345678",
            "address": {
                "address_line": "1", "sub_district": "a", "district": "b",
                "province": "c", "postal_code": "10110", "country": "TH"
            }
        });
        assert!(serde_json::from_value::<SellerDetails>(valid.clone()).is_ok());
        // JSON pointers: `pointer_mut` borrows the nested value so it can be replaced in place.
        for field in [
            "/name",
            "/phone",
            "/address/address_line",
            "/address/sub_district",
            "/address/district",
            "/address/province",
            "/address/postal_code",
            "/address/country",
        ] {
            let mut input = valid.clone();
            let value = input.pointer_mut(field).expect("field exists");
            *value = json!(format!("{}\0", value.as_str().expect("field is a string")));
            assert!(
                serde_json::from_value::<SellerDetails>(input).is_err(),
                "{field}"
            );
        }
    }

    #[test]
    fn seller_details_reject_unknown_fields() {
        let input = json!({
            "name": "Shop",
            "phone": "0812345678",
            "tenant_id": "0193b3a4-7c00-7000-8000-000000000001",
            "address": {
                "address_line": "1", "sub_district": "a", "district": "b",
                "province": "c", "postal_code": "10110"
            }
        });
        assert!(serde_json::from_value::<SellerDetails>(input).is_err());
    }
}
