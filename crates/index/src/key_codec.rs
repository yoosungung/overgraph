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

pub fn decode_key(bytes: &[u8]) -> Result<Vec<TargetValue>, IndexError> {
    let mut i = 0;
    let mut out = Vec::new();
    while i < bytes.len() {
        let tag = bytes[i];
        i += 1;
        match tag {
            TAG_BOOL => {
                out.push(TargetValue::Bool(bytes[i] != 0));
                i += 1;
            }
            TAG_INT => {
                let n = i64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                out.push(TargetValue::Int(n));
                i += 8;
            }
            TAG_FLOAT => {
                let n = f64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                out.push(TargetValue::Float(n));
                i += 8;
            }
            TAG_STRING | TAG_DECIMAL | TAG_DATE | TAG_TIMESTAMP | TAG_TIMESTAMPTZ => {
                let (s, next) = read_str(bytes, i)?;
                i = next;
                out.push(TargetValue::String(s));
            }
            TAG_UUID => {
                let u = uuid_from(&bytes[i..i + 16])?;
                out.push(TargetValue::String(u));
                i += 16;
            }
            _ => return Err(IndexError::Corrupt(format!("unknown key tag {tag}"))),
        }
    }
    Ok(out)
}

fn read_str(bytes: &[u8], i: usize) -> Result<(String, usize), IndexError> {
    let len = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
    let start = i + 4;
    let s = String::from_utf8(bytes[start..start + len].to_vec())
        .map_err(|e| IndexError::Corrupt(e.to_string()))?;
    Ok((s, start + len))
}

fn uuid_from(bytes: &[u8]) -> Result<String, IndexError> {
    if bytes.len() != 16 {
        return Err(IndexError::Corrupt("bad uuid key".into()));
    }
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    ))
}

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
        TargetValue::List(_) | TargetValue::Map(_) => {
            Err(IndexError::validation("list/map values cannot be used as keys"))
        }
    }
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}
