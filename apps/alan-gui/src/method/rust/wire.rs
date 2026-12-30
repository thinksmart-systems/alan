//! Shared by the host and the import-free wasm guest. The decoder consumes
//! one bounded value and never allocates from an unchecked length.
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Text(String),
    List(Vec<Value>),
    Record(BTreeMap<String, Value>),
}

impl Value {
    pub fn write(self, out: &mut Vec<u8>) {
        fn count(n: usize, out: &mut Vec<u8>) {
            out.extend((n as u32).to_le_bytes());
        }
        match self {
            Self::Bool(b) => out.push(u8::from(b)),
            Self::Int(n) => {
                out.push(2);
                out.extend(n.to_le_bytes());
            }
            Self::Text(s) => {
                out.push(3);
                count(s.len(), out);
                out.extend(s.into_bytes());
            }
            Self::List(xs) => {
                out.push(4);
                count(xs.len(), out);
                for x in xs {
                    x.write(out);
                }
            }
            Self::Record(xs) => {
                out.push(5);
                count(xs.len(), out);
                for (k, v) in xs {
                    Self::Text(k).write(out);
                    v.write(out);
                }
            }
        }
    }

    pub fn read(mut input: &[u8]) -> Option<Self> {
        let v = Self::one(&mut input, 0)?;
        input.is_empty().then_some(v)
    }

    fn one(input: &mut &[u8], depth: u8) -> Option<Self> {
        if depth > 24 {
            return None;
        }
        fn count(input: &mut &[u8]) -> Option<usize> {
            let n = u32::from_le_bytes(input.split_off(..4)?.try_into().ok()?) as usize;
            (n <= input.len()).then_some(n)
        }
        Some(match *input.split_off_first()? {
            0 => Self::Bool(false),
            1 => Self::Bool(true),
            2 => Self::Int(i64::from_le_bytes(input.split_off(..8)?.try_into().ok()?)),
            3 => {
                let len = count(input)?;
                Self::Text(
                    std::str::from_utf8(input.split_off(..len)?)
                        .ok()?
                        .to_owned(),
                )
            }
            4 => Self::List(
                (0..count(input)?)
                    .map(|_| Self::one(input, depth + 1))
                    .collect::<Option<_>>()?,
            ),
            5 => {
                let mut fields = BTreeMap::new();
                for _ in 0..count(input)? {
                    let Self::Text(k) = Self::one(input, depth + 1)? else {
                        return None;
                    };
                    if fields.insert(k, Self::one(input, depth + 1)?).is_some() {
                        return None;
                    }
                }
                Self::Record(fields)
            }
            _ => return None,
        })
    }
}
