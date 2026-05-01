use http::HeaderMap;
use std::collections::HashMap;

const AGENT_HEADER: &str = "spendwall-agent";
const TAG_PREFIX: &str = "spendwall-tag-";

#[derive(Debug, Default, Clone)]
pub struct SpendwallMetadata {
    pub agent_id: Option<String>,
    pub tags: HashMap<String, String>,
}

pub fn extract_spendwall_metadata(headers: &HeaderMap) -> SpendwallMetadata {
    let mut meta = SpendwallMetadata::default();
    for (k, v) in headers {
        let name = k.as_str().to_ascii_lowercase();
        let Ok(val) = v.to_str() else { continue };
        if name == AGENT_HEADER {
            meta.agent_id = Some(val.to_string());
        } else if let Some(suffix) = name.strip_prefix(TAG_PREFIX) {
            // Tag keys are lowercase; preserve.
            meta.tags.insert(suffix.to_string(), val.to_string());
        }
    }
    meta
}

pub fn strip_spendwall_headers(headers: &mut HeaderMap) {
    let to_remove: Vec<_> = headers
        .keys()
        .filter(|k| {
            let n = k.as_str().to_ascii_lowercase();
            n == AGENT_HEADER || n.starts_with(TAG_PREFIX)
        })
        .cloned()
        .collect();
    for k in to_remove {
        headers.remove(k);
    }
}
