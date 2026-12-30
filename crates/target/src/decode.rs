use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use rust_decimal::Decimal;
use sqlx::sqlite::SqliteRow;
use sqlx::{Column, Row, TypeInfo};
use uuid::Uuid;

use crate::error::TargetError;
use crate::value::TargetValue;

pub fn decode_sqlite_row(
    row: &SqliteRow,
    columns: &[String],
) -> Result<Vec<TargetValue>, TargetError> {
    let mut out = Vec::with_capacity(columns.len());
    for (i, _) in columns.iter().enumerate() {
        out.push(decode_sqlite_cell(row, i)?);
    }
    Ok(out)
}

fn decode_sqlite_cell(row: &SqliteRow, i: usize) -> Result<TargetValue, TargetError> {
    let col = row.column(i);
    let type_name = col.type_info().name().to_ascii_uppercase();
    if let Ok(v) = row.try_get::<Option<i64>, _>(i) {
        if v.is_none() && type_name.contains("INT") {
            return Ok(TargetValue::Null);
        }
        if let Some(n) = v {
            if type_name.contains("INT") || type_name == "INTEGER" {
                return Ok(TargetValue::Int(n));
            }
        }
    }
    if type_name.contains("BOOL") {
        return Ok(opt_or_null(
            row.try_get::<Option<bool>, _>(i).ok().flatten(),
            TargetValue::Bool,
        ));
    }
    if type_name.contains("NUM") || type_name.contains("DEC") {
        if let Ok(Some(s)) = row.try_get::<Option<String>, _>(i) {
            if let Ok(v) = s.parse::<Decimal>() {
                return Ok(TargetValue::Decimal(v));
            }
        }
        if let Ok(Some(n)) = row.try_get::<Option<f64>, _>(i) {
            if let Ok(v) = Decimal::try_from(n) {
                return Ok(TargetValue::Decimal(v));
            }
        }
    }
    if type_name.contains("UUID") {
        if let Ok(Some(v)) = row.try_get::<Option<Uuid>, _>(i) {
            return Ok(TargetValue::Uuid(v));
        }
    }
    if type_name.contains("DATE") && !type_name.contains("TIME") {
        if let Ok(Some(v)) = row.try_get::<Option<NaiveDate>, _>(i) {
            return Ok(TargetValue::Date(v));
        }
    }
    if type_name.contains("TIMESTAMP") || type_name.contains("DATETIME") {
        if type_name.contains("TZ") || type_name.contains("ZONE") {
            if let Ok(Some(v)) = row.try_get::<Option<DateTime<Utc>>, _>(i) {
                return Ok(TargetValue::Timestamptz(v));
            }
        }
        if let Ok(Some(v)) = row.try_get::<Option<NaiveDateTime>, _>(i) {
            return Ok(TargetValue::Timestamp(v));
        }
    }
    if let Ok(v) = row.try_get::<Option<f64>, _>(i) {
        return Ok(match v {
            Some(n)
                if type_name.contains("REAL")
                    || type_name.contains("FLOA")
                    || type_name.contains("DOUB") =>
            {
                TargetValue::Float(n)
            }
            Some(_) | None => decode_sqlite_fallback(row, i)?,
        });
    }
    decode_sqlite_fallback(row, i)
}

fn decode_sqlite_fallback(row: &SqliteRow, i: usize) -> Result<TargetValue, TargetError> {
    if let Ok(v) = row.try_get::<Option<i64>, _>(i) {
        return Ok(match v {
            Some(n) => TargetValue::Int(n),
            None => TargetValue::Null,
        });
    }
    if let Ok(v) = row.try_get::<Option<f64>, _>(i) {
        return Ok(match v {
            Some(n) => TargetValue::Float(n),
            None => TargetValue::Null,
        });
    }
    if let Ok(v) = row.try_get::<Option<String>, _>(i) {
        return Ok(match v {
            Some(s) => TargetValue::String(s),
            None => TargetValue::Null,
        });
    }
    Err(TargetError::Query(format!(
        "cannot decode sqlite column {i}"
    )))
}

fn opt_or_null<T>(v: Option<T>, f: impl FnOnce(T) -> TargetValue) -> TargetValue {
    match v {
        Some(x) => f(x),
        None => TargetValue::Null,
    }
}

pub fn decode_pg_row(
    row: &sqlx::postgres::PgRow,
    columns: &[String],
) -> Result<Vec<TargetValue>, TargetError> {
    let mut out = Vec::with_capacity(columns.len());
    for i in 0..columns.len() {
        out.push(decode_pg_cell(row, i)?);
    }
    Ok(out)
}

fn decode_pg_cell(row: &sqlx::postgres::PgRow, i: usize) -> Result<TargetValue, TargetError> {
    let type_name = row.column(i).type_info().name().to_ascii_uppercase();
    macro_rules! try_opt {
        ($t:ty, $wrap:expr) => {
            if let Ok(v) = row.try_get::<Option<$t>, _>(i) {
                return Ok(match v {
                    Some(x) => $wrap(x),
                    None => TargetValue::Null,
                });
            }
        };
    }
    match type_name.as_str() {
        "BOOL" => try_opt!(bool, TargetValue::Bool),
        "INT2" | "INT4" | "INT8" => try_opt!(i64, TargetValue::Int),
        "FLOAT4" | "FLOAT8" => try_opt!(f64, TargetValue::Float),
        "NUMERIC" => try_opt!(Decimal, TargetValue::Decimal),
        "UUID" => try_opt!(Uuid, TargetValue::Uuid),
        "DATE" => try_opt!(NaiveDate, TargetValue::Date),
        "TIMESTAMP" => try_opt!(NaiveDateTime, TargetValue::Timestamp),
        "TIMESTAMPTZ" => try_opt!(DateTime<Utc>, TargetValue::Timestamptz),
        _ => {}
    }
    if let Ok(v) = row.try_get::<Option<String>, _>(i) {
        return Ok(match v {
            Some(s) => TargetValue::String(s),
            None => TargetValue::Null,
        });
    }
    Err(TargetError::Query(format!(
        "cannot decode postgres column {i} type {type_name}"
    )))
}
