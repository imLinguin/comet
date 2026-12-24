use crate::api::handlers::error::MessageHandlingError;
use crate::api::{handlers::context::HandlerContext, structs::DataSource};
use crate::constants::TokenStorage;
use derive_getters::Getters;
use reqwest::Client;
use serde::{Deserialize, Deserializer, Serialize};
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

fn deserialize_json_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    deserializer.deserialize_any(JsonI64Visitor)
}

fn deserialize_optional_json_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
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

#[derive(Deserialize, Debug)]
#[serde(tag = "type")]
#[serde(rename_all = "lowercase")]
pub enum FieldValue {
    Int {
        #[serde(deserialize_with = "deserialize_json_i64")]
        value: i64,
        #[serde(deserialize_with = "deserialize_optional_json_i64")]
        min_value: Option<i64>,
        #[serde(deserialize_with = "deserialize_optional_json_i64")]
        max_value: Option<i64>,
        #[serde(deserialize_with = "deserialize_optional_json_i64")]
        max_change: Option<i64>,
        #[serde(deserialize_with = "deserialize_optional_json_i64")]
        default_value: Option<i64>,
    },
    Float {
        value: f32,
        min_value: Option<f32>,
        max_value: Option<f32>,
        max_change: Option<f32>,
        default_value: Option<f32>,
    },
    Avgrate {
        value: f32,
        min_value: Option<f32>,
        max_value: Option<f32>,
        max_change: Option<f32>,
        default_value: Option<f32>,
    },
}

#[derive(Deserialize, Debug, Getters)]
pub struct Stat {
    stat_id: String,
    stat_key: String,
    window: Option<f64>,
    increment_only: bool,
    #[serde(flatten)]
    values: FieldValue,
}

impl Stat {
    pub fn new(
        stat_id: String,
        stat_key: String,
        window: Option<f64>,
        increment_only: bool,
        values: FieldValue,
    ) -> Self {
        Self {
            stat_id,
            stat_key,
            window,
            increment_only,
            values,
        }
    }
}

#[derive(Deserialize, Debug)]
struct StatsResponse {
    #[allow(dead_code)]
    total_count: u32,
    items: Vec<Stat>,
}

pub async fn fetch_stats(
    token_store: &TokenStorage,
    client_id: &str,
    user_id: &str,
    reqwest_client: &Client,
) -> Result<DataSource<Vec<Stat>>, MessageHandlingError> {
    let token = {
        let lock = token_store.lock().await;
        lock.get(client_id)
            .ok_or(MessageHandlingError::unauthorized())?
            .clone()
    };

    let url = format!(
        "https://gameplay.gog.com/clients/{}/users/{}/stats",
        client_id, user_id
    );
    let response = reqwest_client
        .get(url)
        .bearer_auth(token.access_token)
        .send()
        .await
        .map_err(MessageHandlingError::network)?;

    let stats_data = response
        .json::<StatsResponse>()
        .await
        .map_err(MessageHandlingError::network)?;

    Ok(DataSource::Online(stats_data.items))
}

#[derive(Serialize)]
#[serde(untagged)]
enum UpdateStatRequestValueType {
    Float(f32),
    Int(i64),
}

#[derive(Serialize)]
struct UpdateStatRequest {
    value: UpdateStatRequestValueType,
}

impl UpdateStatRequest {
    pub fn new(value: UpdateStatRequestValueType) -> Self {
        Self { value }
    }
}

pub async fn update_stat(
    context: &HandlerContext,
    reqwest_client: &Client,
    user_id: &str,
    stat: &Stat,
) -> Result<(), MessageHandlingError> {
    let client_id = context
        .client_id()
        .await
        .ok_or(MessageHandlingError::unauthorized())?;
    let token = {
        let lock = context.token_store().lock().await;
        lock.get(&client_id)
            .ok_or(MessageHandlingError::unauthorized())?
            .clone()
    };

    let url = format!(
        "https://gameplay.gog.com/clients/{}/users/{}/stats/{}",
        client_id,
        user_id,
        stat.stat_id()
    );
    let value_type = match stat.values {
        FieldValue::Float { value, .. } | FieldValue::Avgrate { value, .. } => {
            UpdateStatRequestValueType::Float(value)
        }
        FieldValue::Int { value, .. } => UpdateStatRequestValueType::Int(value),
    };
    let payload = UpdateStatRequest::new(value_type);
    let response = reqwest_client
        .post(url)
        .json(&payload)
        .bearer_auth(token.access_token)
        .send()
        .await
        .map_err(MessageHandlingError::network)?;

    response
        .error_for_status()
        .map_err(MessageHandlingError::network)?;

    Ok(())
}

pub async fn delete_stats(
    context: &HandlerContext,
    reqwest_client: &Client,
    user_id: &str,
) -> Result<(), MessageHandlingError> {
    let client_id = context
        .client_id()
        .await
        .ok_or(MessageHandlingError::unauthorized())?;
    let token = {
        let lock = context.token_store().lock().await;
        lock.get(&client_id)
            .ok_or(MessageHandlingError::unauthorized())?
            .clone()
    };

    let url = format!(
        "https://gameplay.gog.com/clients/{}/users/{}/stats",
        client_id, user_id,
    );

    let response = reqwest_client
        .delete(url)
        .bearer_auth(token.access_token)
        .send()
        .await
        .map_err(MessageHandlingError::network)?;

    response
        .error_for_status()
        .map_err(MessageHandlingError::network)?;

    Ok(())
}

#[cfg(test)]
pub(crate) fn parse_stats_response_json(payload: &str) -> Result<Vec<Stat>, serde_json::Error> {
    let response: StatsResponse = serde_json::from_str(payload)?;
    Ok(response.items)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int_stat_json(fields: &str) -> String {
        format!(
            r#"{{
                "total_count": 1,
                "items": [{{
                    "stat_id": "1",
                    "stat_key": "score",
                    "window": null,
                    "increment_only": false,
                    "type": "int",
                    {fields}
                }}]
            }}"#
        )
    }

    fn parse_int_fields(fields: &str) -> (i64, Option<i64>, Option<i64>, Option<i64>, Option<i64>) {
        let stats =
            parse_stats_response_json(&int_stat_json(fields)).expect("stats JSON should parse");
        match stats[0].values() {
            FieldValue::Int {
                value,
                min_value,
                max_value,
                max_change,
                default_value,
            } => (*value, *min_value, *max_value, *max_change, *default_value),
            other => panic!("expected int stat, got {other:?}"),
        }
    }

    #[test]
    fn parses_in_range_int_stat_fields() {
        let parsed = parse_int_fields(
            r#""value": 12,
               "min_value": -5,
               "max_value": 2147483647,
               "max_change": 3,
               "default_value": 0"#,
        );
        assert_eq!(parsed, (12, Some(-5), Some(2147483647), Some(3), Some(0)));
    }

    #[test]
    fn preserves_reported_max_value_as_i64() {
        let parsed = parse_int_fields(
            r#""value": 0,
               "min_value": 0,
               "max_value": 100000000000,
               "max_change": null,
               "default_value": 0"#,
        );
        assert_eq!(parsed.2, Some(100000000000));
        assert_eq!(parsed.0, 0);
    }

    #[test]
    fn preserves_integer_fields_inside_i64_range() {
        let parsed = parse_int_fields(&format!(
            r#""value": {},
               "min_value": {},
               "max_value": {},
               "max_change": {},
               "default_value": {}"#,
            i32::MAX as i64 + 1,
            i32::MIN as i64 - 1,
            u32::MAX,
            i64::MAX,
            i64::MIN
        ));
        assert_eq!(
            parsed,
            (
                i32::MAX as i64 + 1,
                Some(i32::MIN as i64 - 1),
                Some(u32::MAX as i64),
                Some(i64::MAX),
                Some(i64::MIN)
            )
        );
    }

    #[test]
    fn saturates_integer_fields_outside_i64_range() {
        let parsed = parse_int_fields(&format!(
            r#""value": {},
               "min_value": {},
               "max_value": {},
               "max_change": null,
               "default_value": 0"#,
            u64::MAX,
            i64::MIN,
            u64::MAX
        ));
        assert_eq!(parsed.0, i64::MAX);
        assert_eq!(parsed.1, Some(i64::MIN));
        assert_eq!(parsed.2, Some(i64::MAX));
    }

    #[test]
    fn keeps_i32_min_and_negative_values() {
        let parsed = parse_int_fields(
            r#""value": -2147483648,
               "min_value": -2147483648,
               "max_value": -1,
               "max_change": 0,
               "default_value": -20"#,
        );
        assert_eq!(
            parsed,
            (
                i32::MIN as i64,
                Some(i32::MIN as i64),
                Some(-1),
                Some(0),
                Some(-20)
            )
        );
    }

    #[test]
    fn accepts_integral_floats_and_saturates_beyond_i64() {
        let parsed = parse_int_fields(
            r#""value": 7.0,
               "min_value": 0.0,
               "max_value": 100000000000.0,
               "max_change": null,
               "default_value": 1.9"#,
        );
        assert_eq!(parsed, (7, Some(0), Some(100000000000), None, Some(1)));

        let overflow = parse_int_fields(
            r#""value": 1e20,
               "min_value": -1e20,
               "max_value": 10,
               "max_change": null,
               "default_value": 0"#,
        );
        assert_eq!(overflow.0, i64::MAX);
        assert_eq!(overflow.1, Some(i64::MIN));
    }

    #[test]
    fn one_large_stat_does_not_drop_sibling_stats() {
        let payload = r#"{
            "total_count": 2,
            "items": [
                {
                    "stat_id": "1",
                    "stat_key": "ok",
                    "window": null,
                    "increment_only": true,
                    "type": "int",
                    "value": 4,
                    "min_value": 0,
                    "max_value": 10,
                    "max_change": null,
                    "default_value": 0
                },
                {
                    "stat_id": "2",
                    "stat_key": "overflow",
                    "window": null,
                    "increment_only": false,
                    "type": "int",
                    "value": 1,
                    "min_value": 0,
                    "max_value": 100000000000,
                    "max_change": null,
                    "default_value": 0
                }
            ]
        }"#;
        let stats = parse_stats_response_json(payload).expect("payload should parse");
        assert_eq!(stats.len(), 2);
        match stats[1].values() {
            FieldValue::Int { max_value, .. } => assert_eq!(*max_value, Some(100000000000)),
            other => panic!("expected int stat, got {other:?}"),
        }
    }

    #[test]
    fn still_parses_float_and_avgrate_stats() {
        let payload = r#"{
            "total_count": 2,
            "items": [
                {
                    "stat_id": "3",
                    "stat_key": "ratio",
                    "window": null,
                    "increment_only": false,
                    "type": "float",
                    "value": 1.5,
                    "min_value": 0.0,
                    "max_value": 10.0,
                    "max_change": null,
                    "default_value": 0.0
                },
                {
                    "stat_id": "4",
                    "stat_key": "rate",
                    "window": 60.0,
                    "increment_only": false,
                    "type": "avgrate",
                    "value": 2.25,
                    "min_value": null,
                    "max_value": null,
                    "max_change": null,
                    "default_value": 0.0
                }
            ]
        }"#;
        let stats = parse_stats_response_json(payload).expect("float stats should parse");
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[1].window(), &Some(60.0));
    }

    #[test]
    fn outbound_int_stat_update_serializes_full_i64_value() {
        let payload = UpdateStatRequest::new(UpdateStatRequestValueType::Int(100000000000));
        let json = serde_json::to_value(&payload).expect("update payload should serialize");
        assert_eq!(json["value"], 100000000000i64);
    }

    #[test]
    fn protocol_i32_clamp_happens_only_for_ipc() {
        assert_eq!(saturate_i64_to_protocol_i32(100000000000), i32::MAX);
        assert_eq!(saturate_i64_to_protocol_i32(-100000000000), i32::MIN);
        assert_eq!(saturate_i64_to_protocol_i32(42), 42);
    }
}
