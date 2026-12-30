use chrono::{NaiveDate, NaiveDateTime, TimeZone, Utc};
use overgraph_server::bolt::values::{bolt_to_target, target_to_bolt};
use overgraph_target::TargetValue;
use rust_decimal::Decimal;
use uuid::Uuid;

#[test]
fn packstream_dw_types() {
    let decimal = TargetValue::Decimal("12.50".parse::<Decimal>().unwrap());
    match target_to_bolt(&decimal) {
        boltr::types::BoltValue::String(s) => assert_eq!(s, "12.50"),
        other => panic!("decimal must be string, got {other:?}"),
    }

    let uuid = TargetValue::Uuid(Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap());
    match target_to_bolt(&uuid) {
        boltr::types::BoltValue::String(s) => {
            assert_eq!(s, "550e8400-e29b-41d4-a716-446655440000")
        }
        other => panic!("uuid must be string, got {other:?}"),
    }

    let date = TargetValue::Date(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap());
    match target_to_bolt(&date) {
        boltr::types::BoltValue::Date(d) => assert_eq!(d.days, 20455),
        boltr::types::BoltValue::String(s) => assert_eq!(s, "2026-01-02"),
        other => panic!("date conversion {other:?}"),
    }

    let ts = TargetValue::Timestamp(
        NaiveDateTime::parse_from_str("2026-01-02 03:04:05", "%Y-%m-%d %H:%M:%S").unwrap(),
    );
    match target_to_bolt(&ts) {
        boltr::types::BoltValue::LocalDateTime(_) => {}
        boltr::types::BoltValue::String(s) => assert!(s.contains("2026-01-02")),
        other => panic!("timestamp conversion {other:?}"),
    }

    let tstz = TargetValue::Timestamptz(Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap());
    match target_to_bolt(&tstz) {
        boltr::types::BoltValue::DateTime(_) | boltr::types::BoltValue::DateTimeZoneId(_) => {}
        boltr::types::BoltValue::String(s) => assert!(s.contains("2026-01-02")),
        other => panic!("timestamptz conversion {other:?}"),
    }

    let round = bolt_to_target(&boltr::types::BoltValue::Integer(7)).unwrap();
    assert_eq!(round, TargetValue::Int(7));
}

#[test]
fn bolt_string_params_are_not_guessed_as_decimal_or_uuid() {
    let decimalish = bolt_to_target(&boltr::types::BoltValue::String("1.0".into())).unwrap();
    assert_eq!(decimalish, TargetValue::String("1.0".into()));

    let uuidish = bolt_to_target(&boltr::types::BoltValue::String(
        "550e8400-e29b-41d4-a716-446655440000".into(),
    ))
    .unwrap();
    assert_eq!(
        uuidish,
        TargetValue::String("550e8400-e29b-41d4-a716-446655440000".into())
    );
}
