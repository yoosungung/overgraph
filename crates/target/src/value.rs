use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum TargetValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    String(String),
    Date(NaiveDate),
    Timestamp(NaiveDateTime),
    Timestamptz(DateTime<Utc>),
    Uuid(Uuid),
    List(Vec<TargetValue>),
    Map(HashMap<String, TargetValue>),
}

impl TargetValue {
    pub fn as_key_string(&self) -> Option<String> {
        match self {
            Self::Null => None,
            Self::Bool(v) => Some(v.to_string()),
            Self::Int(v) => Some(v.to_string()),
            Self::Float(v) => Some(v.to_string()),
            Self::Decimal(v) => Some(v.to_string()),
            Self::String(v) => Some(v.clone()),
            Self::Date(v) => Some(v.to_string()),
            Self::Timestamp(v) => Some(v.to_string()),
            Self::Timestamptz(v) => Some(v.to_rfc3339()),
            Self::Uuid(v) => Some(v.to_string()),
            Self::List(_) | Self::Map(_) => None,
        }
    }
}
