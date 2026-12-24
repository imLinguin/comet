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
