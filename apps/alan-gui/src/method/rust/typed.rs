use super::wire::Value;
use serde_json::Value as Json;

fn from_json(v: &Json) -> Option<Value> {
    Some(match v {
        Json::Number(n) => Value::Int(n.as_i64()?),
        Json::Bool(b) => Value::Bool(*b),
        Json::String(s) => Value::Text(s.clone()),
        Json::Array(xs) => Value::List(xs.iter().map(from_json).collect::<Option<_>>()?),
        Json::Object(m) => Value::Record(
            m.iter()
                .map(|(k, v)| Some((k.clone(), from_json(v)?)))
                .collect::<Option<_>>()?,
        ),
        Json::Null => return None,
    })
}

fn to_json(v: Value) -> Json {
    match v {
        Value::Int(i) => i.into(),
        Value::Bool(b) => b.into(),
        Value::Text(s) => s.into(),
        Value::List(xs) => Json::Array(xs.into_iter().map(to_json).collect()),
        Value::Record(m) => Json::Object(m.into_iter().map(|(k, v)| (k, to_json(v))).collect()),
    }
}

pub(super) fn encode(v: &Json) -> Option<Vec<u8>> {
    let mut out = vec![];
    from_json(v)?.write(&mut out);
    Some(out)
}

pub(super) fn decode(bytes: &[u8]) -> Option<Json> {
    Value::read(bytes).map(to_json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_values_and_malformed_replies() {
        let v = serde_json::json!({"x":[false,true,"♥\n",i64::MIN,i64::MAX,[]]});
        let mut bytes = encode(&v).unwrap();
        assert_eq!(decode(&bytes), Some(v));
        for n in 0..bytes.len() {
            assert_eq!(decode(&bytes[..n]), None);
        }
        bytes.push(0);
        assert_eq!(decode(&bytes), None);
        assert_eq!(decode(&[4, 255, 255, 255, 255]), None);
        assert_eq!(
            decode(&[5, 2, 0, 0, 0, 3, 0, 0, 0, 0, 0, 3, 0, 0, 0, 0, 1]),
            None
        );
        assert_eq!(decode(&[4, 1, 0, 0, 0].repeat(32)), None);
    }
}
