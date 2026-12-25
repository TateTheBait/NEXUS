//! Is there a newer NEXUS? Asks GitHub for the latest published release, only when the user
//! wants that. It never downloads or runs anything: until releases are signed, NEXUS could not
//! tell a real installer from a swapped one, so the user gets it from the release page.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::web::Http;
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

pub const RELEASES: &str = "https://github.com/TateTheBait/NEXUS/releases";
const LATEST: &str = "/repos/TateTheBait/NEXUS/releases/latest";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    pub current: String,
    /// The newer version, or `None` if this one is the latest.
    pub newer: Option<String>,
}

/// `v0.5.0` or `0.5.0`. Anything else, such as a pre-release, is not offered.
fn version(s: &str) -> Option<[u32; 3]> {
    let mut parts = s.strip_prefix('v').unwrap_or(s).split('.').map(|p| p.parse().ok());
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

fn newer(current: &str, tag: &str) -> Option<String> {
    let v = version(tag)?;
    (v > version(current)?).then(|| v.map(|n| n.to_string()).join("."))
}

/// Blocking.
pub fn check(current: &str) -> NexusResult<Update> {
    let failed = |why: String| NexusError::new(ErrorKind::Unavailable, "Couldn't check for a newer version.").with_detail(why).op("update_check").hint("Check your network, then try again.");
    let http = Arc::new(Http::new("api.github.com", 443, true).map_err(|e| failed(e.to_string()))?);
    let a = http.call("GET", LATEST, &[("Accept", "application/vnd.github+json")], &[]).map_err(|e| failed(e.to_string()))?;
    let found = match a.status {
        200 => {
            let v: Value = serde_json::from_str(&a.text(1 << 20).map_err(|e| failed(e.to_string()))?).map_err(|e| failed(e.to_string()))?;
            newer(current, v["tag_name"].as_str().unwrap_or(""))
        }
        // Nothing has been published yet.
        404 => None,
        403 | 429 => return Err(failed("GitHub gets too many questions from this network right now".into()).hint("Try again in an hour.")),
        s => return Err(failed(format!("GitHub answered with status {s}"))),
    };
    Ok(Update { current: current.into(), newer: found })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_release_is_offered() {
        assert_eq!(newer("0.4.0", "v0.5.0").as_deref(), Some("0.5.0"));
        assert_eq!(newer("0.9.9", "0.10.0").as_deref(), Some("0.10.0"));
        for tag in ["v0.4.0", "v0.3.9", "v0.5.0-beta.1", "v1", "v1.2.3.4", "", "latest", "v1.2.x\u{202e}"] {
            assert_eq!(newer("0.4.0", tag), None, "{tag}");
        }
    }

    /// Needs the internet.
    #[test]
    #[ignore]
    fn github_answers() {
        assert_eq!(check("999.0.0").unwrap().newer, None);
    }
}
