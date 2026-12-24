//! Which kernel series kex publishes, decided from kernel.org's
//! `releases.json`.
//!
//! The answer is Linus's `master` plus the newest release of every longterm
//! series that kernel.org does not mark as end of life.

use crate::json::{self, Value};

/// The repository a ref is fetched from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remote {
    /// `torvalds/linux.git`.
    Mainline,
    /// `stable/linux.git`, which carries the `vX.Y.Z` tags.
    Stable,
}

/// One series and the ref that is its newest state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The name the series is published under, such as `master` or `6.12`.
    pub series: String,
    /// A full ref name, such as `refs/tags/v6.12.123`.
    pub refname: String,
    pub remote: Remote,
}

/// Splits `6.12.123` or `6.12` into the series `6.12`. Every component must
/// be a decimal number without a sign or a leading zero.
fn series_of(version: &str) -> Option<&str> {
    let parts: Vec<&str> = version.split('.').collect();
    let number = |p: &&str| {
        !p.is_empty()
            && p.len() <= 6
            && p.bytes().all(|b| b.is_ascii_digit())
            && (*p == "0" || !p.starts_with('0'))
    };
    if !matches!(parts.len(), 2 | 3) || !parts.iter().all(number) {
        return None;
    }
    Some(&version[..parts[0].len() + 1 + parts[1].len()])
}

/// Chooses the targets from the text of `releases.json`.
///
/// `with_stable` adds the current stable series, which is not longterm.
/// Fails when the document has no usable longterm release, so that a change
/// in kernel.org's format cannot silently drop every series.
pub fn select(releases: &str, with_stable: bool) -> Result<Vec<Target>, String> {
    let document =
        json::parse(releases).map_err(|at| format!("releases.json: bad JSON at byte {at}"))?;
    let list = document
        .get("releases")
        .and_then(Value::as_array)
        .ok_or("releases.json: no \"releases\" array")?;
    let mut targets = vec![Target {
        series: "master".into(),
        refname: "refs/heads/master".into(),
        remote: Remote::Mainline,
    }];
    let mut longterm = 0;
    for release in list {
        let field = |name: &str| {
            release
                .get(name)
                .ok_or_else(|| format!("releases.json: a release has no \"{name}\""))
        };
        let moniker = field("moniker")?
            .as_str()
            .ok_or("releases.json: \"moniker\" is not a string")?;
        let wanted = match moniker {
            "longterm" => true,
            "stable" => with_stable,
            _ => false,
        };
        if !wanted {
            continue;
        }
        let version = field("version")?
            .as_str()
            .ok_or("releases.json: \"version\" is not a string")?;
        let eol = field("iseol")?
            .as_bool()
            .ok_or_else(|| format!("releases.json: \"iseol\" of {version} is not a boolean"))?;
        if eol {
            continue;
        }
        let series = series_of(version)
            .ok_or_else(|| format!("releases.json: unexpected version {version:?}"))?;
        if targets.iter().any(|t| t.series == series) {
            return Err(format!("releases.json: series {series} is listed twice"));
        }
        longterm += usize::from(moniker == "longterm");
        targets.push(Target {
            series: series.into(),
            refname: format!("refs/tags/v{version}"),
            remote: Remote::Stable,
        });
    }
    if longterm == 0 {
        return Err("releases.json: no maintained longterm release".into());
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of kernel.org's document on 2026-12-24, cut to the fields
    /// that matter plus one that does not.
    const RELEASES: &str = r#"{
      "latest_stable": {"version": "7.4"},
      "releases": [
        {"moniker": "mainline", "version": "7.4", "iseol": false, "released": {"isodate": "2026-12-20"}},
        {"moniker": "stable", "version": "7.3.11", "iseol": false},
        {"moniker": "longterm", "version": "6.18.71", "iseol": false},
        {"moniker": "longterm", "version": "6.12.123", "iseol": false},
        {"moniker": "longterm", "version": "6.6.166", "iseol": false},
        {"moniker": "longterm", "version": "6.1.196", "iseol": false},
        {"moniker": "longterm", "version": "5.15.227", "iseol": true},
        {"moniker": "longterm", "version": "5.10.276", "iseol": true},
        {"moniker": "linux-next", "version": "next-20261221", "iseol": false}
      ]
    }"#;

    fn names(targets: &[Target]) -> Vec<(&str, &str)> {
        targets
            .iter()
            .map(|t| (t.series.as_str(), t.refname.as_str()))
            .collect()
    }

    #[test]
    fn selects_master_and_maintained_longterm_series() {
        let targets = select(RELEASES, false).unwrap();
        assert_eq!(
            names(&targets),
            [
                ("master", "refs/heads/master"),
                ("6.18", "refs/tags/v6.18.71"),
                ("6.12", "refs/tags/v6.12.123"),
                ("6.6", "refs/tags/v6.6.166"),
                ("6.1", "refs/tags/v6.1.196"),
            ]
        );
        assert_eq!(targets[0].remote, Remote::Mainline);
        assert!(targets[1..].iter().all(|t| t.remote == Remote::Stable));
    }

    #[test]
    fn adds_the_stable_series_on_request() {
        let targets = select(RELEASES, true).unwrap();
        assert_eq!(names(&targets)[1], ("7.3", "refs/tags/v7.3.11"));
        assert_eq!(targets.len(), 6);
    }

    #[test]
    fn accepts_a_series_before_its_first_point_release() {
        let text = r#"{"releases":[{"moniker":"longterm","version":"7.4","iseol":false}]}"#;
        assert_eq!(
            names(&select(text, false).unwrap())[1],
            ("7.4", "refs/tags/v7.4")
        );
    }

    #[test]
    fn rejects_documents_it_cannot_trust() {
        let one = |release: &str| format!("{{\"releases\":[{release}]}}");
        for text in [
            "{}".to_string(),
            "not json".to_string(),
            one(r#"{"moniker":"stable","version":"7.3.11","iseol":false}"#),
            one(r#"{"moniker":"longterm","version":"6.12.123","iseol":true}"#),
            one(r#"{"moniker":"longterm","version":"6.12.123"}"#),
            one(r#"{"moniker":"longterm","version":"6.12.123","iseol":"no"}"#),
            one(r#"{"moniker":"longterm","version":"6.12-rc1","iseol":false}"#),
            one(r#"{"moniker":"longterm","version":"6.12.1 --upload-pack=x","iseol":false}"#),
            one(r#"{"moniker":"longterm","version":"6.012.1","iseol":false}"#),
            one(r#"{"moniker":"longterm","version":"6","iseol":false}"#),
            one(r#"{"version":"6.12.1","iseol":false}"#),
            one(
                r#"{"moniker":"longterm","version":"6.12.1","iseol":false},{"moniker":"longterm","version":"6.12.2","iseol":false}"#,
            ),
        ] {
            assert!(select(&text, true).is_err(), "{text}");
        }
    }
}
