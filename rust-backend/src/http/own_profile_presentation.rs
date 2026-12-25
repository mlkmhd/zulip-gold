//! Pure presentation choices for the already-authenticated self profile.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

use md5::{Digest, Md5};
use sha2::Sha256;

use crate::avatar_source_plan::{AvatarSourcePlan, select};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AvatarKind {
    SystemBot,
    Stored,
    Default,
}

pub struct ResolvedAvatar<'a> {
    pub user_id: i32,
    pub realm_id: i32,
    pub version: i16,
    pub kind: AvatarKind,
    pub url: Cow<'a, str>,
}

/// Trusted values for this account, never derived from a request. The caller
/// still owns storage, hashing, configuration, and URL construction; the
/// projection will not use an avatar resolved for a different account, version or source.
pub struct Presentation<'a> {
    pub avatar: ResolvedAvatar<'a>,
    pub system_bot_emails: &'a BTreeSet<String>,
    pub timezone_aliases: &'a TimezoneAliases,
}

/// Match Django's registry comparison on the supplied email. Callers use the
/// public account email for bot metadata and the delivery email for avatars.
pub fn system_bot(email: &str, registered: &BTreeSet<String>) -> bool {
    registered.contains(&email.to_lowercase())
}

/// For the self-profile endpoint Django always sets client_gravatar=false.
pub fn avatar_kind(
    delivery_email: &str,
    source: &str,
    registered: &BTreeSet<String>,
) -> AvatarKind {
    if system_bot(delivery_email, registered) {
        AvatarKind::SystemBot
    } else if select(source, false) == AvatarSourcePlan::Stored {
        AvatarKind::Stored
    } else {
        AvatarKind::Default
    }
}

/// Trusted server defaults for small self-profile avatars, refreshed by the
/// caller when its deployment settings change. Static URL lookup and email
/// normalization still use the caller's authoritative sources.
pub struct DefaultAvatarPolicy<'a> {
    pub gravatar_enabled: bool,
    pub gravatar_realm_overrides: &'a BTreeMap<i32, bool>,
    pub default_avatar_uri: Option<&'a str>,
}

impl DefaultAvatarPolicy<'_> {
    pub fn resolve(
        &self,
        realm_id: i32,
        avatar_version: i16,
        delivery_email: &str,
        lower_email: impl FnOnce(&str) -> String,
        static_url: impl FnOnce(&str) -> Option<String>,
    ) -> Option<String> {
        let gravatar = self
            .gravatar_realm_overrides
            .get(&realm_id)
            .copied()
            .unwrap_or(self.gravatar_enabled);
        if gravatar {
            return Some(gravatar_url(
                &lower_email(delivery_email),
                avatar_version,
                None,
            ));
        }
        let url = match self.default_avatar_uri {
            Some(url) => Cow::Borrowed(url),
            None => Cow::Owned(static_url("images/default-avatar.png")?),
        };
        version_default_url(&url, avatar_version)
    }
}

pub(super) fn gravatar_url(lower_email: &str, version: i16, size: Option<u32>) -> String {
    // MD5 is the existing Gravatar wire format, not used as a security primitive.
    let digest = Md5::digest(lower_email.as_bytes());
    let mut url = String::from("https://secure.gravatar.com/avatar/");
    append_hex(&mut url, &digest);
    url.push_str("?d=identicon");
    if let Some(size) = size {
        url.push_str(&format!("&s={size}"));
    }
    url.push_str(&format!("&version={version}"));
    url
}

/// Preserve query and fragment bytes for the supported absolute web and
/// root-relative asset URLs, without normalizing their paths or query values.
pub(super) fn version_default_url(url: &str, version: i16) -> Option<String> {
    if url.chars().any(|ch| ch.is_ascii_control() || ch == ' ') {
        return None;
    }
    let (main, fragment) = url.split_once('#').unwrap_or((url, ""));
    let (base, query) = main.split_once('?').unwrap_or((main, ""));
    if !base.starts_with('/') || base.starts_with("//") {
        let authority = base
            .strip_prefix("https://")
            .or_else(|| base.strip_prefix("http://"))?
            .split('/')
            .next()?;
        if authority.is_empty() {
            return None;
        }
    }
    let mut value = if query.is_empty() {
        format!("{base}?version={version}")
    } else {
        format!("{base}?{query}&version={version}")
    };
    if !fragment.is_empty() {
        value.push('#');
        value.push_str(fragment);
    }
    Some(value)
}

fn append_hex(output: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        output.push(char::from(HEX[usize::from(byte >> 4)]));
        output.push(char::from(HEX[usize::from(byte & 15)]));
    }
}

pub enum AvatarUploadUrls<'a> {
    Local,
    S3 { public_upload_root: &'a str },
}

impl AvatarUploadUrls<'_> {
    /// Preserve the stored object naming convention. The salt must come from
    /// the authorized storage configuration and is never part of the URL.
    pub fn stored(
        &self,
        user_id: i32,
        realm_id: i32,
        version: i16,
        storage_salt: &str,
    ) -> Option<String> {
        if storage_salt.is_empty() {
            return None;
        }
        let base = match self {
            Self::Local => "/user_avatars/",
            Self::S3 { public_upload_root } => {
                let remainder = public_upload_root
                    .strip_prefix("https://")
                    .or_else(|| public_upload_root.strip_prefix("http://"))?;
                let (authority, prefix) = remainder.split_once('/')?;
                if authority.is_empty()
                    || !public_upload_root.ends_with('/')
                    || prefix.contains("//")
                    || prefix.split('/').any(|part| matches!(part, "." | ".."))
                    || remainder.chars().any(|c| {
                        c.is_ascii_whitespace()
                            || c.is_ascii_control()
                            || matches!(c, '#' | '?' | '\\' | '@')
                    })
                {
                    return None;
                }
                public_upload_root
            }
        };
        let mut key = Sha256::new();
        key.update(format!("{user_id}:{version}:").as_bytes());
        key.update(storage_salt.as_bytes());
        let hash = key.finalize();
        let mut url = format!("{base}{realm_id}/");
        append_hex(&mut url, &hash[..20]);
        url.push_str(".png");
        Some(url)
    }
}

/// If an existence check is required, the authoritative asset lookup must
/// distinguish known missing assets from metadata being unavailable.
#[derive(Clone, Copy)]
pub enum BotAssetCheck {
    DevFinder,
    ProductionStorage,
    Unchecked,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BotAsset {
    Url(String),
    Missing,
}

/// Read only the fixed own-profile assets from a trusted deployment manifest.
pub struct ProfileStaticAssets {
    static_url: String,
    static_root: PathBuf,
    assets: BTreeMap<String, String>,
}

impl ProfileStaticAssets {
    pub fn load(manifest: &Path, static_root: &Path, static_url: &str) -> io::Result<Self> {
        #[derive(serde::Deserialize)]
        struct Manifest {
            version: String,
            paths: BTreeMap<String, String>,
        }

        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid own-profile static settings",
            )
        };
        let body: Manifest = serde_json::from_slice(&fs::read(manifest)?).map_err(|_| invalid())?;
        if !matches!(body.version.as_str(), "1.0" | "1.1")
            || !static_root.is_dir()
            || !static_url.ends_with('/')
            || static_url.contains(['?', '#', '\\', '@'])
            || version_default_url(static_url, 0).is_none()
        {
            return Err(invalid());
        }
        let mut assets = BTreeMap::new();
        for path in [
            "images/default-avatar.png",
            "images/static_avatars/welcome-bot.png",
            "images/static_avatars/notification-bot.png",
            "images/static_avatars/emailgateway.png",
            "images/static_avatars/unknown.png",
        ] {
            if let Some(mapped) = body.paths.get(path) {
                let (folder, filename) = mapped.rsplit_once('/').ok_or_else(invalid)?;
                let expected_folder = path.rsplit_once('/').expect("static asset has a folder").0;
                if folder != expected_folder
                    || !filename.ends_with(".png")
                    || !filename
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
                {
                    return Err(invalid());
                }
                assets.insert(path.to_owned(), mapped.clone());
            }
        }
        Ok(Self {
            static_url: static_url.to_owned(),
            static_root: static_root.canonicalize()?,
            assets,
        })
    }

    pub fn lookup(&self, asset: &str, check: BotAssetCheck) -> Option<BotAsset> {
        if !matches!(
            asset,
            "images/default-avatar.png"
                | "images/static_avatars/welcome-bot.png"
                | "images/static_avatars/notification-bot.png"
                | "images/static_avatars/emailgateway.png"
                | "images/static_avatars/unknown.png"
        ) {
            return None;
        }
        match check {
            BotAssetCheck::DevFinder => return None,
            BotAssetCheck::ProductionStorage => match self.static_root.join(asset).try_exists() {
                Ok(false) => return Some(BotAsset::Missing),
                Err(_) => return None,
                Ok(true) => {}
            },
            BotAssetCheck::Unchecked => {}
        }
        Some(BotAsset::Url(format!(
            "{}{}",
            self.static_url,
            self.assets.get(asset)?
        )))
    }
}

pub struct BotAvatarPolicy<'a> {
    pub welcome_email: &'a str,
    pub notification_email: &'a str,
    pub gateway_email: &'a str,
    pub check: BotAssetCheck,
}

impl BotAvatarPolicy<'_> {
    /// For an already recognized system bot, resolve the small avatar from
    /// the deployment's own asset names and existence checks.
    pub fn resolve(
        &self,
        email: &str,
        lookup: impl FnOnce(&str, BotAssetCheck) -> Option<BotAsset>,
    ) -> Option<String> {
        let name = if email == self.gateway_email {
            "emailgateway"
        } else if email == self.notification_email {
            "notification-bot"
        } else if email == self.welcome_email {
            "welcome-bot"
        } else {
            "unknown"
        };
        match lookup(&format!("images/static_avatars/{name}.png"), self.check)? {
            BotAsset::Url(url) => Some(url),
            BotAsset::Missing if matches!(self.check, BotAssetCheck::ProductionStorage) => {
                Some("images/default-avatar.png".into())
            }
            BotAsset::Missing => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidAliasLine(pub usize);

pub struct TimezoneAliases(BTreeMap<String, String>);

impl TimezoneAliases {
    /// Parse the same trusted tzdata.zi source used by Django. zic permits
    /// any nonempty prefix of "Link", and the last record for an alias wins.
    pub fn parse(source: &str) -> Result<Self, InvalidAliasLine> {
        let mut aliases = BTreeMap::new();
        for (index, line) in source.lines().enumerate() {
            let mut parts = line.split_whitespace();
            let Some(kind) = parts.next() else { continue };
            if !"link".starts_with(&kind.to_ascii_lowercase()) {
                continue;
            }
            let (Some(name), Some(alias), None) = (parts.next(), parts.next(), parts.next()) else {
                return Err(InvalidAliasLine(index + 1));
            };
            aliases.insert(alias.to_owned(), name.to_owned());
        }
        Ok(Self(aliases))
    }

    pub fn canonical<'a>(&'a self, name: &'a str) -> &'a str {
        self.0.get(name).map_or(name, String::as_str)
    }

    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_follow_django_prefix_duplicate_and_unknown_rules() {
        let aliases = TimezoneAliases::parse(
            "Z Etc/UTC 0 - UTC\nLi Etc/UTC Test/Clock\nLINK Region/Final Test/Clock\n",
        )
        .unwrap();
        assert_eq!(aliases.canonical("Test/Clock"), "Region/Final");
        assert_eq!(aliases.canonical("Unknown/Clock"), "Unknown/Clock");
        assert_eq!(aliases.canonical(""), "");
        assert!(matches!(
            TimezoneAliases::parse("# comment\nl Etc/UTC"),
            Err(InvalidAliasLine(2))
        ));
    }

    #[test]
    fn registered_system_avatar_takes_precedence_over_the_stored_source() {
        let registered = BTreeSet::from(["welcome-bot@example.test".into()]);
        assert_eq!(
            avatar_kind("WELCOME-BOT@example.test", "U", &registered),
            AvatarKind::SystemBot
        );
        assert_eq!(
            avatar_kind("member@example.test", "J", &registered),
            AvatarKind::Stored
        );
        assert_eq!(
            avatar_kind("member@example.test", "G", &registered),
            AvatarKind::Default
        );
    }
}
