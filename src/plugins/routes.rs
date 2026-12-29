//! Which requests a plugin answers.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use percent_encoding::percent_decode_str;

/// Paths that the Studio plugin needs.
const TAKEN: [&str; 2] = ["api", "evi"];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Text(String),
    /// `:name`, which stands for anything up to the next slash.
    Param(String),
    /// `*` at the end, which stands for whatever is left.
    Rest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern(Vec<Segment>);

impl Pattern {
    pub fn parse(path: &str) -> Result<Self> {
        let Some(path_segments) = path.strip_prefix('/') else {
            bail!("the path \"{path}\" has to start with a slash");
        };
        let mut segments = Vec::new();
        let mut rest = path_segments.split('/').peekable();
        while let Some(segment) = rest.next() {
            segments.push(match segment.strip_prefix(':') {
                Some("") => bail!("the path \"{path}\" has a colon without a name"),
                Some(name) => Segment::Param(name.to_string()),
                None if segment == "*" && rest.peek().is_some() => {
                    bail!("the path \"{path}\" can only have a * at the end")
                }
                None if segment == "*" => Segment::Rest,
                None => Segment::Text(segment.to_string()),
            });
        }
        if let Some(Segment::Text(first)) = segments.first()
            && TAKEN.contains(&first.as_str())
        {
            bail!("the path \"{path}\" is taken, because evi itself uses /{first}");
        }
        Ok(Self(segments))
    }

    /// What the parameters stand for in `path`, if it matches. The rest is in `*`.
    pub fn matches(&self, path: &str) -> Option<BTreeMap<String, String>> {
        let mut params = BTreeMap::new();
        let mut left = Some(path.strip_prefix('/')?);
        for segment in &self.0 {
            let rest = left?;
            if *segment == Segment::Rest {
                params.insert("*".to_string(), decode(rest));
                return Some(params);
            }
            let (text, after) = match rest.split_once('/') {
                Some((text, after)) => (text, Some(after)),
                None => (rest, None),
            };
            // Decoded after the split, so that a slash in a value stays in it.
            let text = decode(text);
            match segment {
                Segment::Text(expected) if *expected == text => {}
                Segment::Param(name) if !text.is_empty() => {
                    params.insert(name.clone(), text);
                }
                _ => return None,
            }
            left = after;
        }
        left.is_none().then_some(params)
    }
}

fn decode(text: &str) -> String {
    percent_decode_str(text).decode_utf8_lossy().into_owned()
}

/// The values of a query string such as `a=1&b=2`.
pub fn query(query: Option<&str>) -> BTreeMap<String, String> {
    query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let decode = |text: &str| decode(&text.replace('+', " "));
            (decode(name), decode(value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(pattern: &str, path: &str) -> Option<Vec<(String, String)>> {
        let matched = Pattern::parse(pattern).unwrap().matches(path)?;
        Some(matched.into_iter().collect())
    }

    fn pair(name: &str, value: &str) -> (String, String) {
        (name.to_string(), value.to_string())
    }

    #[test]
    fn a_path_matches_as_a_whole() {
        assert_eq!(params("/status", "/status"), Some(vec![]));
        assert_eq!(params("/", "/"), Some(vec![]));
        for path in ["/", "/status/", "/status/a", "/statusa"] {
            assert_eq!(params("/status", path), None, "{path}");
        }
    }

    #[test]
    fn parameters_are_decoded_after_the_split() {
        assert_eq!(
            params("/data/:store/:key", "/data/Coins/a%2Fb%20c"),
            Some(vec![pair("key", "a/b c"), pair("store", "Coins")])
        );
        assert_eq!(params("/data/:key", "/data/"), None);
        assert_eq!(params("/data/:key", "/data/a/b"), None);
    }

    #[test]
    fn a_star_takes_the_rest() {
        assert_eq!(
            params("/files/*", "/files/a/b.png"),
            Some(vec![pair("*", "a/b.png")])
        );
        assert_eq!(params("/files/*", "/files/"), Some(vec![pair("*", "")]));
        assert_eq!(params("/files/*", "/files"), None);
    }

    #[test]
    fn paths_that_cant_work_are_refused() {
        for path in ["status", "/a/:", "/*/a", "/api/rojo", "/evi/:x"] {
            assert!(Pattern::parse(path).is_err(), "{path}");
        }
        assert!(Pattern::parse("/apis").is_ok());
    }

    #[test]
    fn queries_are_decoded() {
        let values = query(Some("limit=5&name=a%26b+c&flag"));
        let values: Vec<_> = values.into_iter().collect();
        assert_eq!(
            values,
            vec![pair("flag", ""), pair("limit", "5"), pair("name", "a&b c")]
        );
        assert!(query(None).is_empty());
    }
}
