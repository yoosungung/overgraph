use overgraph_target::TargetValue;

use crate::error::IndexError;

pub type CanonicalKey = Vec<u8>;

const TAG_BOOL: u8 = 1;
const TAG_INT: u8 = 2;
const TAG_FLOAT: u8 = 3;
const TAG_DECIMAL: u8 = 4;
const TAG_STRING: u8 = 5;
const TAG_DATE: u8 = 6;
const TAG_TIMESTAMP: u8 = 7;
const TAG_TIMESTAMPTZ: u8 = 8;
const TAG_UUID: u8 = 9;

pub fn encode_key(values: &[TargetValue]) -> Result<CanonicalKey, IndexError> {
    let mut out = Vec::new();
    for v in values {
        encode_component(v, &mut out)?;
    }
    Ok(out)
}

fn encode_component(v: &TargetValue, out: &mut Vec<u8>) -> Result<(), IndexError> {
    match v {
        TargetValue::Null => Err(IndexError::validation("NULL key component rejected")),
        TargetValue::Bool(b) => {
            out.push(TAG_BOOL);
            out.push(u8::from(*b));
            Ok(())
        }
        TargetValue::Int(n) => {
            out.push(TAG_INT);
            out.extend_from_slice(&n.to_le_bytes());
            Ok(())
        }
        TargetValue::Float(n) => {
            out.push(TAG_FLOAT);
            out.extend_from_slice(&n.to_le_bytes());
            Ok(())
        }
        TargetValue::Decimal(n) => {
            out.push(TAG_DECIMAL);
            write_bytes(out, n.to_string().as_bytes());
            Ok(())
        }
        TargetValue::String(s) => {
            out.push(TAG_STRING);
            write_bytes(out, s.as_bytes());
            Ok(())
        }
        TargetValue::Date(d) => {
            out.push(TAG_DATE);
            write_bytes(out, d.to_string().as_bytes());
            Ok(())
        }
        TargetValue::Timestamp(t) => {
            out.push(TAG_TIMESTAMP);
            write_bytes(out, t.to_string().as_bytes());
            Ok(())
        }
        TargetValue::Timestamptz(t) => {
            out.push(TAG_TIMESTAMPTZ);
            write_bytes(out, t.to_rfc3339().as_bytes());
            Ok(())
        }
        TargetValue::Uuid(u) => {
            out.push(TAG_UUID);
            out.extend_from_slice(u.as_bytes());
            Ok(())
        }
    }
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}
