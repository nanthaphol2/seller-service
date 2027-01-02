//! Reads a struct from a JSON object only.
//!
//! The code that `#[derive(Deserialize)]` generates for a struct also accepts an array and
//! fills the fields by position, so `[7, null]` would be a valid `SkuUpdate`. Nothing in
//! serde turns that off, and `deny_unknown_fields` does not apply to it.

use std::{fmt, marker::PhantomData};

use serde::{
    Deserialize, Deserializer,
    de::{
        Error, IgnoredAny, MapAccess, SeqAccess, Unexpected, Visitor, value::MapAccessDeserializer,
    },
};

/// A `T` read from a JSON object, or the fact that the JSON was an array.
///
/// An array is a value here, not an error, so that the caller can finish reading the input
/// first. Broken JSON such as `[7] x` is then still reported as broken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectOrArray<T> {
    /// The JSON was an object that is a valid `T`.
    Object(T),
    /// The JSON was an array. Its elements are not kept.
    Array,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for ObjectOrArray<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ObjectOrArrayVisitor(PhantomData))
    }
}

/// Read a struct field from a JSON object and nothing else.
///
/// Use it on every request field that is itself a struct:
/// `#[serde(deserialize_with = "json_object::deserialize")]`.
///
/// # Errors
///
/// Returns the deserializer's error if the value is not an object, or not a valid `T`.
pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    match ObjectOrArray::deserialize(deserializer)? {
        ObjectOrArray::Object(value) => Ok(value),
        ObjectOrArray::Array => Err(Error::invalid_type(Unexpected::Seq, &"a JSON object")),
    }
}

/// serde calls the `visit_*` method that matches the JSON it finds. A kind without one here,
/// such as a string, is an "invalid type" error.
///
/// `PhantomData` is a zero-size field: Rust rejects a type parameter that no field uses.
struct ObjectOrArrayVisitor<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectOrArrayVisitor<T> {
    type Value = ObjectOrArray<T>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        // Wraps the object so that the derived code of `T` can read it as input.
        T::deserialize(MapAccessDeserializer::new(map)).map(ObjectOrArray::Object)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut elements: A) -> Result<Self::Value, A::Error> {
        // serde_json reports unread elements as a syntax error, which would be a 400.
        while elements.next_element::<IgnoredAny>()?.is_some() {}
        Ok(ObjectOrArray::Array)
    }
}
