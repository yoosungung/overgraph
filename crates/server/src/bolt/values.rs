use boltr::types::{BoltDate, BoltDateTime, BoltLocalDateTime, BoltValue};
use chrono::{TimeZone, Utc};
use overgraph_engine::Cell;
use overgraph_target::TargetValue;

pub fn cell_to_bolt(cell: &Cell) -> BoltValue {
    match cell {
        Cell::Null => BoltValue::Null,
        Cell::Bool(v) => BoltValue::Boolean(*v),
        Cell::Int(v) => BoltValue::Integer(*v),
        Cell::Float(v) => BoltValue::Float(*v),
        Cell::String(v) => BoltValue::String(v.clone()),
        Cell::Decimal(v) => BoltValue::String(v.to_string()),
        Cell::Date(_)
        | Cell::Timestamp(_)
        | Cell::Timestamptz(_)
        | Cell::Uuid(_)
        | Cell::List(_) => target_to_bolt(&cell_as_target(cell)),
    }
}

fn cell_as_target(cell: &Cell) -> TargetValue {
    match cell {
        Cell::Null => TargetValue::Null,
        Cell::Bool(v) => TargetValue::Bool(*v),
        Cell::Int(v) => TargetValue::Int(*v),
        Cell::Float(v) => TargetValue::Float(*v),
        Cell::Decimal(v) => TargetValue::Decimal(*v),
        Cell::String(v) => TargetValue::String(v.clone()),
        Cell::Date(v) => TargetValue::Date(*v),
        Cell::Timestamp(v) => TargetValue::Timestamp(*v),
        Cell::Timestamptz(v) => TargetValue::Timestamptz(*v),
        Cell::Uuid(v) => TargetValue::Uuid(*v),
        Cell::List(items) => TargetValue::List(items.iter().map(cell_as_target).collect()),
    }
}

pub fn target_to_bolt(value: &TargetValue) -> BoltValue {
    match value {
        TargetValue::Null => BoltValue::Null,
        TargetValue::Bool(v) => BoltValue::Boolean(*v),
        TargetValue::Int(v) => BoltValue::Integer(*v),
        TargetValue::Float(v) => BoltValue::Float(*v),
        TargetValue::Decimal(v) => BoltValue::String(v.to_string()),
        TargetValue::String(v) => BoltValue::String(v.clone()),
        TargetValue::Date(v) => {
            let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            BoltValue::Date(BoltDate {
                days: v.signed_duration_since(epoch).num_days(),
            })
        }
        TargetValue::Timestamp(v) => BoltValue::LocalDateTime(BoltLocalDateTime {
            seconds: v.and_utc().timestamp(),
            nanoseconds: v.and_utc().timestamp_subsec_nanos() as i64,
        }),
        TargetValue::Timestamptz(v) => BoltValue::DateTime(BoltDateTime {
            seconds: v.timestamp(),
            nanoseconds: v.timestamp_subsec_nanos() as i64,
            tz_offset_seconds: 0,
        }),
        TargetValue::Uuid(v) => BoltValue::String(v.to_string()),
        TargetValue::List(items) => BoltValue::List(items.iter().map(target_to_bolt).collect()),
        TargetValue::Map(map) => BoltValue::Dict(
            map.iter()
                .map(|(k, v)| (k.clone(), target_to_bolt(v)))
                .collect(),
        ),
    }
}

pub fn bolt_to_target(value: &BoltValue) -> Result<TargetValue, String> {
    Ok(match value {
        BoltValue::Null => TargetValue::Null,
        BoltValue::Boolean(v) => TargetValue::Bool(*v),
        BoltValue::Integer(v) => TargetValue::Int(*v),
        BoltValue::Float(v) => TargetValue::Float(*v),
        BoltValue::String(v) => TargetValue::String(v.clone()),
        BoltValue::Date(d) => {
            let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            TargetValue::Date(epoch + chrono::Duration::days(d.days))
        }
        BoltValue::LocalDateTime(v) => {
            let dt = Utc
                .timestamp_opt(v.seconds, v.nanoseconds as u32)
                .single()
                .ok_or_else(|| "invalid local datetime".to_string())?;
            TargetValue::Timestamp(dt.naive_utc())
        }
        BoltValue::DateTime(v) => {
            let dt = Utc
                .timestamp_opt(v.seconds, v.nanoseconds as u32)
                .single()
                .ok_or_else(|| "invalid datetime".to_string())?;
            TargetValue::Timestamptz(dt)
        }
        BoltValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(bolt_to_target(item)?);
            }
            TargetValue::List(out)
        }
        BoltValue::Dict(map) => {
            let mut out = std::collections::HashMap::new();
            for (k, v) in map {
                out.insert(k.clone(), bolt_to_target(v)?);
            }
            TargetValue::Map(out)
        }
        other => {
            return Err(format!("unsupported parameter type {other:?}"));
        }
    })
}
