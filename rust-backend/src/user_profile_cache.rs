use std::{fs, io, net::SocketAddr, path::Path};

use serde::Deserialize;
use sha1_smol::Sha1;

use crate::{draft_text::is_python_whitespace, memcached};

pub(crate) fn profile_keys(
    user: i32,
    realm: i32,
    email: &str,
    delivery_email: &str,
    api_key: &str,
) -> Vec<String> {
    let email = cache_hash(email);
    let delivery = cache_hash(delivery_email);
    vec![
        format!("user_profile_by_id:{user}"),
        format!("user_profile_narrow_by_id:{user}"),
        format!("user_profile_by_api_key:{api_key}"),
        format!("user_profile:{email}:{realm}"),
        format!("user_profile_by_delivery_email:{delivery}:{realm}"),
    ]
}

fn cache_hash(input: &str) -> sha1_smol::Digest {
    Sha1::from(input.trim_matches(is_python_whitespace)).digest()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    address: SocketAddr,
    key_prefixes: Vec<String>,
    cross_realm_bot_emails: Vec<String>,
}

impl Manifest {
    pub fn load(path: &Path) -> io::Result<Self> {
        let manifest: Self = serde_json::from_slice(&fs::read(path)?)?;
        if manifest.key_prefixes.is_empty() || manifest.key_prefixes.iter().any(String::is_empty) {
            return Err(io::Error::other("Missing profile cache prefixes"));
        }
        for prefix in &manifest.key_prefixes {
            memcached::validate_key(&format!(
                "{prefix}user_profile_by_delivery_email:{}:{}",
                "0".repeat(40),
                i32::MAX
            ))?;
        }
        if !memcached::ping(manifest.address)? {
            return Err(io::Error::other("Profile cache did not respond"));
        }
        Ok(manifest)
    }

    pub fn is_cross_realm_bot(&self, email: &str) -> bool {
        self.cross_realm_bot_emails
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(email))
    }

    #[cfg(feature = "activity-worker")]
    pub fn bot_cache_keys(&self, email: &str) -> Option<[String; 2]> {
        if !self.is_cross_realm_bot(email) {
            return None;
        }
        let mut emails = self.cross_realm_bot_emails.clone();
        emails.sort_unstable();
        emails.dedup();
        Some([
            format!("bot_profile:{}", cache_hash(email)),
            format!(
                "get_cross_realm_dicts:{}",
                Sha1::from(emails.join(",")).digest()
            ),
        ])
    }

    pub async fn invalidate_suffixes(&self, suffixes: &[String]) -> io::Result<()> {
        let address = self.address;
        let keys: Vec<_> = self
            .key_prefixes
            .iter()
            .flat_map(|prefix| {
                suffixes
                    .iter()
                    .map(move |suffix| format!("{prefix}{suffix}"))
            })
            .collect();
        tokio::task::spawn_blocking(move || {
            for batch in keys.chunks(10000) {
                memcached::delete_keys(address, batch)?;
            }
            Ok(())
        })
        .await?
    }
}
