use std::{collections::HashSet, fs::File, io, io::Read, path::Path};

use serde::Deserialize;
use tokio_postgres::{Error, Transaction};

const MAX_DISPOSABLE_DOMAINS_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DisposableDomains {
    domains: HashSet<String>,
}

impl DisposableDomains {
    pub(super) fn load(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other(
                "SCIM requires a disposable email domain file",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_DISPOSABLE_DOMAINS_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_DISPOSABLE_DOMAINS_BYTES {
            return Err(io::Error::other(
                "SCIM disposable email domain file is too large",
            ));
        }
        let blocklist: Self = serde_json::from_slice(&bytes)?;
        if blocklist.domains.is_empty() {
            return Err(io::Error::other(
                "SCIM disposable email domain list is empty",
            ));
        }
        Ok(blocklist)
    }

    fn blocks(&self, domain: &str) -> bool {
        self.domains.contains(domain)
    }
}

async fn domain_allowed(tx: &Transaction<'_>, realm: i32, domain: &str) -> Result<bool, Error> {
    Ok(tx
        .query_opt(
            "SELECT 1 FROM zulip.zerver_realmdomain d
             WHERE d.realm_id = $1 AND (d.domain = $2 OR
                 (d.allow_subdomains AND right($2, length(d.domain) + 1) = '.' || d.domain))
             LIMIT 1",
            &[&realm, &domain],
        )
        .await?
        .is_some())
}

pub(super) enum DomainCheck {
    Allowed,
    Declined,
    Rejected(&'static str),
}

pub(super) async fn check_domain(
    tx: &Transaction<'_>,
    realm: i32,
    address: &str,
    (restricted, disallows_disposable): (bool, bool),
    disposable_domains: Option<&DisposableDomains>,
) -> Result<DomainCheck, Error> {
    let (local, domain) = address
        .split_once('@')
        .expect("validated SCIM email address");
    if restricted {
        if local.contains('+') {
            return Ok(DomainCheck::Rejected(
                "Email address can't contain + characters.",
            ));
        }
        if !domain_allowed(tx, realm, &domain.to_ascii_lowercase()).await? {
            return Ok(DomainCheck::Rejected(
                "This email domain isn't allowed in this organization.",
            ));
        }
    } else if disallows_disposable {
        let Some(blocklist) = disposable_domains else {
            return Ok(DomainCheck::Declined);
        };
        if blocklist.blocks(&domain.to_ascii_lowercase()) {
            return Ok(DomainCheck::Rejected(
                "Disposable email domains are not allowed for this realm.",
            ));
        }
    }
    Ok(DomainCheck::Allowed)
}
