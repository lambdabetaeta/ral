//! The arguments that a tool's `inputSchema` marks to be sent as headers too
//! (`x-mcp-header`), and how a value is spelled in a header.

use super::reply::said;
use ral_core::data::Bytes;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

/// The keywords whose members are named schemas.
const NAMED: [&str; 5] = [
    "properties",
    "$defs",
    "definitions",
    "patternProperties",
    "dependentSchemas",
];

/// The headers of a call with `arguments`, or why the tool cannot be called so. Where they are
/// null, the marks of `schema` alone are judged.
pub(super) fn headers(schema: &str, arguments: &Value) -> Result<HeaderMap, String> {
    let schema = serde_json::from_str(schema)
        .map_err(|why| format!("its inputSchema cannot be read: {}", said(&why.to_string())))?;
    let mut marks = Vec::new();
    collect(&schema, true, arguments, &mut marks)?;
    let mut headers = HeaderMap::new();
    for (header, given) in marks {
        let value = match given {
            Value::Null => continue,
            Value::String(text) => spelled(text),
            Value::Bool(given) => spelled(&given.to_string()),
            // What every reader of JSON keeps exactly.
            Value::Number(n) if n.as_i64().is_some_and(|n| n.unsigned_abs() < 1 << 53) => {
                spelled(&n.to_string())
            }
            other => {
                return Err(said(&format!(
                    "the argument that is sent as the header {header} too is a Str, a Bool, or \
                     an Int within 2^53 - 1, not {other}"
                )));
            }
        };
        headers.insert(header, value);
    }
    Ok(headers)
}

/// The marks in `schema`, each with its argument in `given`. They stand where `properties` alone
/// lead: there a schema is `reached`.
fn collect<'a>(
    schema: &Value,
    reached: bool,
    given: &'a Value,
    marks: &mut Vec<(HeaderName, &'a Value)>,
) -> Result<(), String> {
    let members = match schema {
        Value::Array(items) => {
            return (items.iter()).try_for_each(|item| collect(item, false, given, marks));
        }
        Value::Object(members) => members,
        _ => return Ok(()),
    };
    if let Some(name) = members.get("x-mcp-header") {
        let kind = members.get("type").and_then(Value::as_str);
        let scalar = matches!(kind, Some("string" | "integer" | "boolean"));
        let header = (name
            .as_str()
            .filter(|name| reached && scalar && !name.is_empty()))
        .and_then(|name| HeaderName::from_bytes(format!("mcp-param-{name}").as_bytes()).ok())
        .filter(|header| marks.len() < 64 && marks.iter().all(|(other, _)| other != header))
        .ok_or_else(|| {
            format!(
                "its x-mcp-header {} is not taken: each names a header of its own, for a \
                 string, an integer or a boolean that `properties` alone lead to, at most 64",
                said(&name.to_string())
            )
        })?;
        marks.push((header, given));
    }
    members.iter().try_for_each(|(key, below)| match below {
        // What these hold is data and no schema.
        _ if matches!(&**key, "default" | "examples" | "const" | "enum") => Ok(()),
        // Their members are names, which may be spelled like a keyword.
        Value::Object(named) if NAMED.contains(&&**key) => {
            (named.iter()).try_for_each(|(name, schema)| {
                let given = given.get(name).unwrap_or(&Value::Null);
                collect(schema, reached && key == "properties", given, marks)
            })
        }
        _ => collect(below, false, given, marks),
    })
}

/// `value` as it stands where a header can hold it so that it reads back, else in base64.
pub(super) fn spelled(value: &str) -> HeaderValue {
    let plain = value.bytes().all(|byte| matches!(byte, b' '..=b'~'))
        && value.trim() == value
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    let spelled = if plain {
        value.to_owned()
    } else {
        format!("=?base64?{}?=", Bytes::from(value.as_bytes()).to_base64())
    };
    HeaderValue::try_from(spelled).expect("printable ASCII")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_mark_stands_on_a_scalar_property_and_nowhere_else() {
        let a = r#"{"type":"string","x-mcp-header":"A"}"#;
        let many = (0..65).map(|n| format!(r#""{n}":{}"#, a.replace('A', &n.to_string())));
        let many = many.collect::<Vec<_>>().join(",");
        for (schema, stands) in [
            (r#"{"properties":{"a":@}}"#, true),
            (
                r#"{"properties":{"properties":{"properties":{"a":@}}}}"#,
                true,
            ),
            (r#"{"properties":{"x-mcp-header":{"type":"string"}}}"#, true),
            (
                r#"{"$defs":{"x-mcp-header":{}},"default":{"x-mcp-header":1}}"#,
                true,
            ),
            (r#"{"properties":{"a":{"items":@}}}"#, false),
            (r#"{"anyOf":[{"properties":{"a":@}}]}"#, false),
            (r#"{"$defs":{"d":@}}"#, false),
            (r#"{"$defs":{"default":@}}"#, false),
            (
                r#"{"properties":{"a":{"items":{"x-mcp-header":false}}}}"#,
                false,
            ),
            (r#"{"items":{"properties":{"x-mcp-header":true}}}"#, true),
            (
                r#"{"properties":{"a":{"type":"number","x-mcp-header":"A"}}}"#,
                false,
            ),
            (
                r#"{"properties":{"a":{"type":"string","x-mcp-header":1}}}"#,
                false,
            ),
            (
                r#"{"properties":{"a":{"type":"string","x-mcp-header":"a b"}}}"#,
                false,
            ),
            (
                r#"{"properties":{"a":{"type":"string","x-mcp-header":""}}}"#,
                false,
            ),
            (
                r#"{"properties":{"a":@,"b":{"type":"string","x-mcp-header":"a"}}}"#,
                false,
            ),
            (&format!(r#"{{"properties":{{{many}}}}}"#), false),
        ] {
            let judged = headers(&schema.replace('@', a), &Value::Null);
            assert_eq!(judged.is_ok(), stands, "{schema}: {judged:?}");
        }
    }

    #[test]
    fn a_value_has_one_spelling_in_a_header() {
        let schema =
            r#"{"properties":{"o":{"properties":{"a":{"type":"integer","x-mcp-header":"A"}}}}}"#;
        let sent = |a: Value| {
            let headers = headers(schema, &json!({"o": {"a": a}})).ok()?;
            Some(
                headers
                    .get("mcp-param-a")
                    .map(|a| a.to_str().unwrap().to_owned()),
            )
        };
        for (value, spelled) in [
            (json!("eu west"), "eu west"),
            (json!(""), ""),
            (json!(" a"), "=?base64?IGE=?="),
            (json!("a "), "=?base64?YSA=?="),
            (json!("é"), "=?base64?w6k=?="),
            (json!("a\tb"), "=?base64?YQli?="),
            (json!("=?base64?x?="), "=?base64?PT9iYXNlNjQ/eD89?="),
            (json!(true), "true"),
            (json!(-(1_i64 << 53) + 1), "-9007199254740991"),
        ] {
            assert_eq!(sent(value), Some(Some(spelled.into())));
        }
        assert_eq!(sent(Value::Null), Some(None));
        for wrong in [json!(1_i64 << 53), json!(i64::MIN), json!(1.5), json!([])] {
            assert_eq!(sent(wrong), None);
        }
    }
}
