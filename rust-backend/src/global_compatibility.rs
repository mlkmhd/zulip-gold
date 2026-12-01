use std::{cmp::Ordering, sync::LazyLock};

use regex::Regex;

static ANDROID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bAndroid\b").unwrap());
static NUMERALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]+(?:\.[0-9]+)*)(.*)").unwrap());

// Android 16.2.96 fixed broken notifications when the server removes an old notification.
fn older_android_version(version: &str) -> bool {
    let Some(captures) = NUMERALS.captures(version) else {
        return false;
    };
    let mut parts = captures[1].split('.');
    for minimum in ["16", "2", "96"] {
        let Some(part) = parts.next() else {
            // Decoration makes a comparison with missing numeric parts ambiguous.
            return captures[2].is_empty();
        };
        let part = part.trim_start_matches('0');
        match part.len().cmp(&minimum.len()).then(part.cmp(minimum)) {
            Ordering::Less => return true,
            Ordering::Greater => return false,
            Ordering::Equal => {}
        }
    }
    false
}

pub(crate) fn rejects_client(user_agent: &str, name: &str, version: Option<&str>) -> Option<bool> {
    match name {
        "ZulipInvalid" => Some(true),
        "ZulipMobile" if ANDROID.is_match(user_agent) => Some(older_android_version(version?)),
        _ => Some(false),
    }
}

#[cfg(feature = "python")]
pub(crate) fn desktop_status(
    name: &str,
    version: Option<&str>,
    minimum: &str,
    warning: &str,
) -> Option<(bool, bool, bool)> {
    use crate::user_agent::numeric_version_lt;

    match name {
        "ZulipDesktop" => Some((true, true, true)),
        "ZulipElectron" => {
            let version = version?;
            if numeric_version_lt(version, "4.0.0")? {
                return Some((true, true, true));
            }
            if numeric_version_lt(version, minimum)? {
                return Some((true, true, false));
            }
            Some((numeric_version_lt(version, warning)?, false, false))
        }
        _ => Some((false, false, false)),
    }
}
