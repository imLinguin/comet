use serde::Deserializer;
use std::fmt;

/// Integer user stats are stored and exchanged with GOG as JSON numbers that
/// can exceed signed 32-bit range (for example `max_value = 100000000000`).
/// Keep the exact `i64` value internally and in SQLite. Values outside `i64`
/// are saturated so a single extreme field cannot fail the whole payload.
pub(crate) fn saturate_i128_to_i64(value: i128) -> i64 {
    value.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

pub(crate) fn saturate_i64_to_protocol_i32(value: i64) -> i32 {
    value.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

fn saturate_json_i64(value: i128, original: &str) -> i64 {
    let saturated = saturate_i128_to_i64(value);
    if i128::from(saturated) != value {
        log::warn!(
            "Saturating integer statistic value {original} to {saturated} to fit signed 64-bit storage"
        );
    }
    saturated
}

fn saturate_f64_to_i64(value: f64) -> Result<i64, String> {
    if !value.is_finite() {
        return Err(format!("non-finite integer statistic value {value}"));
    }
    // i64::MIN is exactly representable in f64; i64::MAX is not and rounds to 2^63.
    if value <= i64::MIN as f64 {
        if value < i64::MIN as f64 {
            log::warn!(
                "Saturating integer statistic value {value} to {} to fit signed 64-bit storage",
                i64::MIN
            );
        }
        return Ok(i64::MIN);
    }
    if value >= i64::MAX as f64 {
        if value > i64::MAX as f64 {
            log::warn!(
                "Saturating integer statistic value {value} to {} to fit signed 64-bit storage",
                i64::MAX
            );
        }
        return Ok(i64::MAX);
    }
    Ok(value.trunc() as i64)
}

struct JsonI64Visitor;

impl<'de> serde::de::Visitor<'de> for JsonI64Visitor {
    type Value = i64;

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("an integer statistic value")
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(value)
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(saturate_json_i64(value as i128, &value.to_string()))
    }

    fn visit_i128<E>(self, value: i128) -> Result<Self::Value, E> {
        Ok(saturate_json_i64(value, &value.to_string()))
    }

    fn visit_u128<E>(self, value: u128) -> Result<Self::Value, E> {
        if value > i64::MAX as u128 {
            log::warn!(
                "Saturating integer statistic value {value} to {} to fit signed 64-bit storage",
                i64::MAX
            );
            Ok(i64::MAX)
        } else {
            Ok(value as i64)
        }
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        saturate_f64_to_i64(value).map_err(E::custom)
    }
}

pub(crate) fn deserialize_json_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(JsonI64Visitor)
}

pub(crate) fn deserialize_optional_json_i64<'de, D>(
    deserializer: D,
) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptionalJsonI64Visitor;

    impl<'de> serde::de::Visitor<'de> for OptionalJsonI64Visitor {
        type Value = Option<i64>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an optional integer statistic value")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserialize_json_i64(deserializer).map(Some)
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            JsonI64Visitor.visit_i64(value).map(Some)
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            JsonI64Visitor.visit_u64(value).map(Some)
        }

        fn visit_i128<E>(self, value: i128) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            JsonI64Visitor.visit_i128(value).map(Some)
        }

        fn visit_u128<E>(self, value: u128) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            JsonI64Visitor.visit_u128(value).map(Some)
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            JsonI64Visitor.visit_f64(value).map(Some)
        }
    }

    deserializer.deserialize_any(OptionalJsonI64Visitor)
}
