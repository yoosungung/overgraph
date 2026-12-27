use std::sync::OnceLock;

use jsonschema::error::{ValidationError, ValidationErrorKind};
use jsonschema::Validator;
use serde_json::Value;

use crate::error::MappingError;

pub const DOCUMENT_SCHEMA_JSON: &str = include_str!("../schema/document.schema.json");

fn validator() -> &'static Validator {
    static VALIDATOR: OnceLock<Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        let schema: Value =
            serde_json::from_str(DOCUMENT_SCHEMA_JSON).expect("document.schema.json must parse");
        jsonschema::draft202012::new(&schema).expect("document.schema.json must compile")
    })
}

pub fn validate_document(body: &Value) -> Result<(), MappingError> {
    if validator().is_valid(body) {
        return Ok(());
    }
    let kind = body.get("kind").and_then(|v| v.as_str());
    let mut parts = Vec::new();
    for err in validator().iter_errors(body) {
        collect_validation_messages(&err, kind, &mut parts);
    }
    if parts.is_empty() {
        parts.push("document does not match table, view, node, or edge".into());
    }
    parts.sort();
    parts.dedup();
    Err(MappingError::Validation(parts.join("; ")))
}

fn collect_validation_messages(
    err: &ValidationError<'_>,
    kind: Option<&str>,
    out: &mut Vec<String>,
) {
    match err.kind() {
        ValidationErrorKind::OneOfNotValid { context } | ValidationErrorKind::AnyOf { context } => {
            let idx = match kind {
                Some("table") => Some(0),
                Some("view") => Some(1),
                Some("node") => Some(2),
                Some("edge") => Some(3),
                _ => None,
            };
            let branch = idx
                .and_then(|i| context.get(i))
                .filter(|errors| !errors.is_empty())
                .or_else(|| context.iter().find(|errors| !errors.is_empty()));
            if let Some(errors) = branch {
                for inner in errors {
                    collect_validation_messages(inner, kind, out);
                }
            } else {
                out.push(leaf_message(err));
            }
        }
        _ => out.push(leaf_message(err)),
    }
}

fn leaf_message(err: &ValidationError<'_>) -> String {
    let path = err.instance_path().to_string();
    let msg = err.masked().to_string();
    if path.is_empty() {
        msg
    } else {
        format!("{path}: {msg}")
    }
}
