//! Request-time realm and legacy login flags for public server settings.

use std::{collections::HashSet, io};

use serde::Deserialize;
use tokio_postgres::Client;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackendMethod {
    pub name: String,
    pub root_supported: bool,
    pub realm_supported: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginPolicy {
    pub root_landing_page: bool,
    pub ldap_allows_non_email_usernames: bool,
    pub methods: Vec<BackendMethod>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResolvedLogin {
    InvalidSubdomain,
    SubdomainRequired,
    Available(LoginFlags),
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct LoginFlags {
    pub realm_id: Option<i32>,
    pub authentication_methods: Vec<(String, bool)>,
    pub email_auth_enabled: bool,
    pub require_email_format_usernames: bool,
}

/// Resolve the stored realm and enabled method rows in one consistent query.
/// No login decision is made here: these are advertised public flags only.
pub async fn read_login_flags(
    db: &Client,
    subdomain: &str,
    policy: &LoginPolicy,
) -> io::Result<ResolvedLogin> {
    let row = db
        .query_opt(
            "SELECT realm.id, ARRAY(
                 SELECT method.name::text
                 FROM zulip.zerver_realmauthenticationmethod method
                 WHERE method.realm_id = realm.id
             ) AS methods
             FROM zulip.zerver_realm realm WHERE realm.string_id = $1",
            &[&subdomain],
        )
        .await
        .map_err(io::Error::other)?;
    if let Some(row) = row {
        let realm_id = row.try_get("id").map_err(io::Error::other)?;
        let methods: Vec<String> = row.try_get("methods").map_err(io::Error::other)?;
        return policy
            .advertise(Some((realm_id, methods)))
            .map(ResolvedLogin::Available);
    }
    if !subdomain.is_empty() {
        Ok(ResolvedLogin::InvalidSubdomain)
    } else if policy.root_landing_page {
        Ok(ResolvedLogin::SubdomainRequired)
    } else {
        policy.advertise(None).map(ResolvedLogin::Available)
    }
}

impl LoginPolicy {
    fn advertise(&self, realm: Option<(i32, Vec<String>)>) -> io::Result<LoginFlags> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid login flag policy");
        let known: HashSet<_> = self
            .methods
            .iter()
            .map(|method| method.name.as_str())
            .collect();
        let lower_names: HashSet<_> = known.iter().map(|name| name.to_ascii_lowercase()).collect();
        if lower_names.len() != self.methods.len()
            || !known.contains("Email")
            || !known.contains("LDAP")
            || self.methods.iter().any(|method| {
                method.name.is_empty()
                    || method.name.len() > 80
                    || method.name.trim() != method.name
                    || method.name.eq_ignore_ascii_case("password")
                    || !method
                        .name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b' ')
                    || (method.realm_supported && !method.root_supported)
            })
        {
            return Err(invalid());
        }
        let realm_methods = realm
            .as_ref()
            .map(|(_, methods)| methods.iter().map(String::as_str).collect::<HashSet<_>>());
        if realm_methods
            .as_ref()
            .is_some_and(|methods| !methods.is_subset(&known))
        {
            return Err(invalid());
        }
        let mut email = false;
        let mut ldap = false;
        let mut authentication_methods = Vec::with_capacity(self.methods.len() + 1);
        authentication_methods.push(("password".to_owned(), false));
        for method in &self.methods {
            let enabled = realm_methods
                .as_ref()
                .map_or(method.root_supported, |actual| {
                    method.realm_supported && actual.contains(method.name.as_str())
                });
            match method.name.as_str() {
                "Email" => email = enabled,
                "LDAP" => ldap = enabled,
                _ => {}
            }
            authentication_methods.push((method.name.to_ascii_lowercase(), enabled));
        }
        authentication_methods[0].1 = email || ldap;
        Ok(LoginFlags {
            realm_id: realm.map(|(realm_id, _)| realm_id),
            authentication_methods,
            email_auth_enabled: email,
            require_email_format_usernames: !(ldap && self.ldap_allows_non_email_usernames),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrandingPolicy {
    pub root_domain_uri: String,
    pub external_host: String,
    pub external_uri_scheme: String,
    pub realm_hosts: std::collections::BTreeMap<String, String>,
    pub markdown_version: i32,
    pub default_description: String,
    pub web_public_streams_enabled: bool,
    pub limited_plan: i32,
    pub enable_gravatar: bool,
    pub default_icon_url: String,
    pub public_upload_base: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub struct PublicBranding {
    pub realm_url: String,
    pub realm_name: Option<String>,
    pub realm_icon: Option<String>,
    pub realm_description: Option<String>,
    pub realm_web_public_access_enabled: bool,
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
pub enum BrandingRead {
    Available(PublicBranding),
    MissingRealm,
    RenderInDjango,
}

/// Resolve branding for the selected realm. The stored rendering is reused
/// only when Django would reuse it; it is not a new Markdown renderer.
pub async fn read_public_branding(
    db: &Client,
    realm_id: Option<i32>,
    policy: &BrandingPolicy,
) -> io::Result<BrandingRead> {
    let Some(realm_id) = realm_id else {
        return Ok(BrandingRead::Available(PublicBranding {
            realm_url: policy.root_domain_uri.clone(),
            realm_name: None,
            realm_icon: None,
            realm_description: None,
            realm_web_public_access_enabled: false,
        }));
    };
    let row = db
        .query_opt(
            "SELECT realm.string_id, realm.name, realm.icon_source::text, realm.icon_version::integer,
                    realm.rendered_description, realm.rendered_description_version::integer,
                    ($2 AND realm.plan_type::integer <> $3 AND realm.enable_spectator_access
                     AND EXISTS (
                        SELECT 1 FROM zulip.zerver_stream stream
                        WHERE stream.realm_id = realm.id AND stream.is_web_public
                        AND NOT stream.invite_only AND stream.history_public_to_subscribers
                     )) AS web_public
             FROM zulip.zerver_realm realm WHERE realm.id = $1",
            &[
                &realm_id,
                &policy.web_public_streams_enabled,
                &policy.limited_plan,
            ],
        )
        .await
        .map_err(io::Error::other)?;
    let Some(row) = row else {
        return Ok(BrandingRead::MissingRealm);
    };
    let rendered: Option<String> = row
        .try_get("rendered_description")
        .map_err(io::Error::other)?;
    let version: Option<i32> = row
        .try_get("rendered_description_version")
        .map_err(io::Error::other)?;
    let Some((rendered, _)) = rendered
        .zip(version)
        .filter(|(_, version)| *version >= policy.markdown_version)
    else {
        return Ok(BrandingRead::RenderInDjango);
    };

    let subdomain: String = row.try_get("string_id").map_err(io::Error::other)?;
    let host = if subdomain.is_empty() {
        policy.external_host.clone()
    } else {
        policy
            .realm_hosts
            .get(&subdomain)
            .cloned()
            .unwrap_or_else(|| format!("{subdomain}.{}", policy.external_host))
    };
    let source: String = row.try_get("icon_source").map_err(io::Error::other)?;
    let icon = if source == "U" {
        let version: i32 = row.try_get("icon_version").map_err(io::Error::other)?;
        let base = policy
            .public_upload_base
            .as_deref()
            .unwrap_or("/user_avatars/");
        if !base.ends_with('/') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid public icon base",
            ));
        }
        format!("{base}{realm_id}/realm/icon.png?version={version}")
    } else if policy.enable_gravatar {
        use md5::{Digest, Md5};

        let digest = Md5::digest(subdomain.to_lowercase().as_bytes());
        format!(
            "https://secure.gravatar.com/avatar/{:032x}?d=identicon",
            u128::from_be_bytes(digest.into())
        )
    } else {
        policy.default_icon_url.clone()
    };

    Ok(BrandingRead::Available(PublicBranding {
        realm_url: format!("{}{host}", policy.external_uri_scheme),
        realm_name: Some(row.try_get("name").map_err(io::Error::other)?),
        realm_icon: Some(icon),
        realm_description: Some(if rendered.is_empty() {
            policy.default_description.clone()
        } else {
            rendered
        }),
        realm_web_public_access_enabled: row.try_get("web_public").map_err(io::Error::other)?,
    }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderEntry {
    pub backend: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub limit_to_subdomains: Option<Vec<String>>,
    pub advertisement: ProviderAdvertisement,
}

#[derive(Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAdvertisement {
    pub name: String,
    pub display_name: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub display_icon: Option<String>,
    pub login_url: String,
    pub signup_url: String,
}

/// Apply current enabled backends and identity-provider scopes without
/// altering catalogue order or making authentication decisions.
pub fn external_provider_advertisements<'a>(
    entries: &'a [ProviderEntry],
    flags: &LoginFlags,
    selected_subdomain: Option<&str>,
) -> io::Result<Vec<&'a ProviderAdvertisement>> {
    let mut selected = Vec::new();
    for entry in entries {
        let enabled = flags
            .authentication_methods
            .iter()
            .find(|(method, _)| method == &entry.backend)
            .map(|(_, enabled)| *enabled)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unknown advertised login backend",
                )
            })?;
        let in_scope = entry.limit_to_subdomains.as_ref().is_none_or(|scope| {
            selected_subdomain.is_some_and(|subdomain| scope.iter().any(|name| name == subdomain))
        });
        if enabled && in_scope {
            selected.push(&entry.advertisement);
        }
    }
    Ok(selected)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPolicy {
    format: u32,
    pub zulip_version: String,
    pub zulip_merge_base: String,
    pub zulip_feature_level: u32,
    pub push_notifications_enabled: bool,
    pub root_subdomain_aliases: Vec<String>,
    pub login: LoginPolicy,
    pub branding: BrandingPolicy,
    pub external_providers: Vec<ProviderEntry>,
}

impl SettingsPolicy {
    pub fn from_export(contents: &[u8]) -> io::Result<Self> {
        let config: Self = serde_json::from_slice(contents).map_err(io::Error::other)?;
        if config.format != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported public settings export",
            ));
        }
        Ok(config)
    }
}
