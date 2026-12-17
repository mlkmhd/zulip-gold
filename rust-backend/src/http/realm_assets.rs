use std::{fmt::Write, io, path::Path};

use md5::{Digest, Md5};
use serde::Deserialize;
use tokio_postgres::{Client, Error};

const LIMITED_PLAN: i16 = 2;

pub(super) const ICON_PATH: &str = "/api/v1/realm/icon";
pub(super) const ICON_SESSION_PATH: &str = "/json/realm/icon";
pub(super) const LOGO_PATH: &str = "/api/v1/realm/logo";
pub(super) const LOGO_SESSION_PATH: &str = "/json/realm/logo";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    enable_gravatar: bool,
    default_icon_url: String,
    default_logo_url: String,
    public_upload_base: String,
}

impl Policy {
    pub(super) fn default_icon(&self, realm: i32, subdomain: &str) -> String {
        icon_url(
            realm,
            subdomain,
            "G",
            0,
            self.enable_gravatar,
            &self.default_icon_url,
            &self.public_upload_base,
        )
    }

    pub(super) fn is_local(&self) -> bool {
        self.public_upload_base == "/user_avatars/"
    }

    pub(super) fn uploaded(&self, realm: i32, asset: &str, version: i16) -> String {
        uploaded_url(&self.public_upload_base, realm, asset, i32::from(version))
    }

    pub(super) fn default_logo(&self) -> &str {
        &self.default_logo_url
    }

    pub fn from_file(path: &Path) -> io::Result<Self> {
        let policy: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        if !valid_base(&policy.public_upload_base)
            || !valid_url(&policy.default_icon_url)
            || !valid_url(&policy.default_logo_url)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid realm asset URL",
            ));
        }
        Ok(policy)
    }
}

fn valid_url(url: &str) -> bool {
    let supported = url.starts_with('/')
        || ["https://", "http://", "ftp://"].iter().any(|prefix| {
            url.strip_prefix(prefix)
                .is_some_and(|tail| !tail.is_empty() && !tail.starts_with(['/', '?', '#']))
        });
    supported && !url.chars().any(|ch| ch.is_control() || ch == '\\')
}

fn valid_base(url: &str) -> bool {
    url.ends_with('/') && !url.contains(['?', '#']) && valid_url(url)
}

#[derive(Clone, Copy)]
pub(super) enum Asset {
    Icon,
    Logo { night: bool },
}

pub(super) fn icon_url(
    realm_id: i32,
    subdomain: &str,
    source: &str,
    version: i32,
    enable_gravatar: bool,
    default_url: &str,
    upload_base: &str,
) -> String {
    if source == "U" {
        uploaded_url(upload_base, realm_id, "icon", version)
    } else if enable_gravatar {
        let digest = Md5::digest(subdomain.to_lowercase().as_bytes());
        format!(
            "https://secure.gravatar.com/avatar/{:032x}?d=identicon",
            u128::from_be_bytes(digest.into())
        )
    } else {
        default_url.to_owned()
    }
}

fn uploaded_url(base: &str, realm_id: i32, asset: &str, version: i32) -> String {
    format!("{base}{realm_id}/realm/{asset}.png?version={version}")
}

pub(super) async fn redirect_url(
    database: &Client,
    realm: i32,
    asset: Asset,
    policy: &Policy,
    query: Option<&str>,
) -> Result<Option<String>, Error> {
    let row = database
        .query_opt(
            "SELECT string_id, plan_type, icon_source, icon_version,
                logo_source, logo_version, night_logo_source, night_logo_version
         FROM zulip.zerver_realm WHERE id = $1 AND NOT deactivated",
            &[&realm],
        )
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let url = match asset {
        Asset::Icon => icon_url(
            realm,
            row.try_get("string_id")?,
            row.try_get("icon_source")?,
            i32::from(row.try_get::<_, i16>("icon_version")?),
            policy.enable_gravatar,
            &policy.default_icon_url,
            &policy.public_upload_base,
        ),
        Asset::Logo { night } => {
            let (source, version, asset) = if night {
                ("night_logo_source", "night_logo_version", "night_logo")
            } else {
                ("logo_source", "logo_version", "logo")
            };
            if row.try_get::<_, i16>("plan_type")? != LIMITED_PLAN
                && row.try_get::<_, &str>(source)? == "U"
            {
                let version = i32::from(row.try_get::<_, i16>(version)?);
                uploaded_url(&policy.public_upload_base, realm, asset, version)
            } else {
                policy.default_logo_url.clone()
            }
        }
    };
    Ok(Some(location(&url, query.unwrap_or(""))))
}

fn location(url: &str, query: &str) -> String {
    let (url, fragment) = url.split_once('#').unwrap_or((url, ""));
    let (path, original) = url.split_once('?').unwrap_or((url, ""));
    let mut location = path.to_owned();
    if !original.is_empty() || !query.is_empty() {
        location.push('?');
        location.push_str(original);
        if !original.is_empty() && !query.is_empty() {
            location.push('&');
        }
        location.push_str(query);
    }
    if !fragment.is_empty() {
        location.push('#');
        location.push_str(fragment);
    }

    // HttpResponseRedirect converts the IRI to URI without re-encoding %xx.
    let mut encoded = String::new();
    for byte in location.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/#%[]=:;$&()+,!?*@'".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            write!(encoded, "%{byte:02X}").expect("writing to a string");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_keeps_raw_query_duplicates_and_inserts_them_before_fragment() {
        assert_eq!(
            location("https://example.test/لوگو?x=1#hi there", "x=2&x=%2f+y"),
            "https://example.test/%D9%84%D9%88%DA%AF%D9%88?x=1&x=2&x=%2f+y#hi%20there"
        );
        assert_eq!(location("/logo?#", ""), "/logo");
        assert_eq!(location("/icon#top", "night=true"), "/icon?night=true#top");
    }
}
