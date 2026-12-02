//! Pure presentation choices for the already-authenticated self profile.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use md5::{Digest, Md5};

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
            // MD5 is the existing Gravatar wire format, not used as a security primitive.
            let digest = Md5::digest(lower_email(delivery_email).as_bytes());
            let mut url = String::from("https://secure.gravatar.com/avatar/");
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for &byte in digest.iter() {
                url.push(char::from(HEX[usize::from(byte >> 4)]));
                url.push(char::from(HEX[usize::from(byte & 15)]));
            }
            url.push_str(&format!("?d=identicon&version={avatar_version}"));
            return Some(url);
        }
        let url = match self.default_avatar_uri {
            Some(url) => Cow::Borrowed(url),
            None => Cow::Owned(static_url("images/default-avatar.png")?),
        };
        version_default_url(&url, avatar_version)
    }
}

/// Preserve query and fragment bytes for the supported absolute web and
/// root-relative asset URLs, without normalizing their paths or query values.
fn version_default_url(url: &str, version: i16) -> Option<String> {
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
