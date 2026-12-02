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
