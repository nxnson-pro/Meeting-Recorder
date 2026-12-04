//! Lenient serde helpers for LLM output, which often bends the schema:
//! `null` instead of `[]`/`""`, a single string instead of a list, or a
//! plain string instead of an action-item object.

use serde::{Deserialize, Deserializer};

#[derive(Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    Many(Vec<T>),
    One(T),
}

/// `null` -> `[]`, `x` -> `[x]`, `[..]` -> `[..]`.
pub(crate) fn list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(match Option::<OneOrMany<T>>::deserialize(d)? {
        None => Vec::new(),
        Some(OneOrMany::Many(v)) => v,
        Some(OneOrMany::One(x)) => vec![x],
    })
}

/// `null` -> `""`, `"x"` -> `"x"`, `["a","b"]` -> `"a b"`.
pub(crate) fn string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match Option::<OneOrMany<String>>::deserialize(d)? {
        None => String::new(),
        Some(OneOrMany::One(s)) => s,
        Some(OneOrMany::Many(v)) => v.join(" "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize, Debug, PartialEq)]
    struct T {
        #[serde(default, deserialize_with = "list")]
        l: Vec<String>,
        #[serde(default, deserialize_with = "string")]
        s: String,
    }

    #[test]
    fn variants() {
        let p = |j: &str| serde_json::from_str::<T>(j).ok();
        let t = |l: &[&str], s: &str| {
            Some(T {
                l: l.iter().map(|x| x.to_string()).collect(),
                s: s.into(),
            })
        };
        assert_eq!(p(r#"{}"#), t(&[], ""));
        assert_eq!(p(r#"{"l":null,"s":null}"#), t(&[], ""));
        assert_eq!(p(r#"{"l":"a","s":["x","y"]}"#), t(&["a"], "x y"));
        assert_eq!(p(r#"{"l":["a","b"],"s":"z"}"#), t(&["a", "b"], "z"));
        assert_eq!(p(r#"{"l":42}"#), None);
    }
}
