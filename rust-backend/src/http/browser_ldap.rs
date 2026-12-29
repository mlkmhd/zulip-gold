//! Authenticate an existing account against a configured TLS LDAP directory.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs, io,
    path::Path,
    time::Duration,
};

use ldap3::{
    Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry, SearchOptions, SearchResult,
    ldap_escape,
};
use native_tls::{Certificate, Protocol, TlsConnector};
use serde::Deserialize;
use tokio_postgres::{Client, Error as DatabaseError, GenericClient, Transaction};
use url::Url;

use super::{
    database::Database,
    password_api_key::{Account, standard_email},
};

pub(super) const BACKEND: &str = "zproject.backends.ZulipLDAPAuthBackend";
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    url: String,
    realm_subdomain: String,
    user_base: String,
    user_filter: String,
    email_attribute: String,
    username_attribute: Option<String>,
    full_name_attribute: Option<String>,
    avatar_attribute: Option<String>,
    name_attributes: Option<NameAttributes>,
    #[serde(default)]
    custom_profile_fields: BTreeMap<String, String>,
    identity_attribute: Option<String>,
    account_status: Option<AccountStatus>,
    groups: Option<Groups>,
    bind: Option<Bind>,
    certificate_authority_pem: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameAttributes {
    first: String,
    last: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountStatus {
    attribute: String,
    format: StatusFormat,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum StatusFormat {
    Boolean,
    ActiveDirectory,
}

impl StatusFormat {
    fn enabled(&self, value: &str) -> Option<bool> {
        match self {
            Self::Boolean => match value.to_ascii_lowercase().as_str() {
                "false" | "no" => Some(true),
                "true" | "yes" => Some(false),
                _ => None,
            },
            // Active Directory uses bit 1 for ACCOUNTDISABLE.
            Self::ActiveDirectory => value.parse::<u32>().ok().map(|flags| flags & 2 == 0),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Groups {
    base: String,
    filter: String,
    name_attribute: String,
    member_attribute: String,
    names: BTreeSet<String>,
    #[serde(default)]
    nested: bool,
}

impl Groups {
    const SEARCH_BATCH: usize = 32;
    const MAX_GROUPS: usize = 1000;

    async fn memberships(
        &self,
        ldap: &mut Ldap,
        user: String,
    ) -> Result<BTreeSet<String>, Box<dyn Error + Send + Sync>> {
        let mut members = vec![user];
        let mut visited = BTreeSet::new();
        let mut memberships = BTreeSet::new();
        while !members.is_empty() {
            let mut next = Vec::new();
            for batch in members.chunks(Self::SEARCH_BATCH) {
                for group in self.find_parent_groups(ldap, batch).await? {
                    let Some(name) = one_attribute(&group, &self.name_attribute) else {
                        return Err(
                            io::Error::other("LDAP group name is missing or ambiguous").into()
                        );
                    };
                    if self.names.contains(name) {
                        memberships.insert(name.to_owned());
                    }
                    if self.nested && visited.insert(group.dn.clone()) {
                        if visited.len() > Self::MAX_GROUPS {
                            return Err(io::Error::other("LDAP nested group limit exceeded").into());
                        }
                        next.push(group.dn);
                    }
                }
            }
            members = next;
        }
        Ok(memberships)
    }

    async fn find_parent_groups(
        &self,
        ldap: &mut Ldap,
        member_dns: &[String],
    ) -> Result<Vec<SearchEntry>, Box<dyn Error + Send + Sync>> {
        use std::fmt::Write as _;

        let mut filter = format!("(&{}(|", self.filter);
        for dn in member_dns {
            write!(filter, "({}={})", self.member_attribute, ldap_escape(dn))
                .expect("writing an LDAP filter to a string");
        }
        filter.push(')');
        if !self.nested {
            filter.push_str("(|");
            for name in &self.names {
                write!(filter, "({}={})", self.name_attribute, ldap_escape(name))
                    .expect("writing an LDAP filter to a string");
            }
            filter.push(')');
        }
        filter.push(')');
        let (entries, result) = ldap
            .with_search_options(SearchOptions::new().sizelimit(Self::MAX_GROUPS as i32))
            .with_timeout(REQUEST_TIMEOUT)
            .search(
                &self.base,
                Scope::Subtree,
                &filter,
                vec![self.name_attribute.as_str()],
            )
            .await
            .map_err(directory_error)?
            .success()
            .map_err(directory_error)?;
        if !result.refs.is_empty() {
            return Err(io::Error::other("LDAP group search returned a referral").into());
        }
        Ok(entries.into_iter().map(SearchEntry::construct).collect())
    }

    fn valid(&self) -> bool {
        !self.base.trim().is_empty()
            && self.filter.starts_with('(')
            && self.filter.ends_with(')')
            && attribute_name(&self.name_attribute)
            && attribute_name(&self.member_attribute)
            && !self.names.is_empty()
            && self.names.len() <= 100
            && self
                .names
                .iter()
                .all(|name| super::group_metadata_write::supported_name(name))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bind {
    dn: String,
    password: String,
}

pub(super) struct Directory {
    policy: Policy,
    settings: LdapConnSettings,
    slots: tokio::sync::Semaphore,
}

pub(super) struct Identity {
    pub email: String,
    pub directory_id: Option<String>,
    pub full_name: Option<String>,
}

fn directory_error(_: ldap3::LdapError) -> io::Error {
    // A directory can include credential material in its result diagnostics.
    io::Error::other("LDAP directory request failed")
}

fn attribute_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn one_attribute<'a>(entry: &'a SearchEntry, name: &str) -> Option<&'a str> {
    let mut values = entry
        .attrs
        .iter()
        .filter(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
        .flat_map(|(_, values)| values.iter().map(String::as_str));
    let value = values.next().filter(|value| !value.is_empty())?;
    values.next().is_none().then_some(value)
}

impl Directory {
    pub(super) fn load(path: &Path, realm_subdomain: &str) -> Result<Self, Box<dyn Error>> {
        let policy: Policy = serde_json::from_slice(&fs::read(path)?)?;
        let url = Url::parse(&policy.url)?;
        if policy.realm_subdomain != realm_subdomain
            || !matches!(url.scheme(), "ldap" | "ldaps")
            || !url.has_host()
            || !url.username().is_empty()
            || url.password().is_some()
            || !matches!(url.path(), "" | "/")
            || url.query().is_some()
            || url.fragment().is_some()
            || policy.user_base.trim().is_empty()
            || !policy.user_filter.starts_with('(')
            || !policy.user_filter.ends_with(')')
            || !attribute_name(&policy.email_attribute)
            || policy
                .username_attribute
                .as_deref()
                .is_some_and(|name| !attribute_name(name))
            || policy
                .full_name_attribute
                .as_deref()
                .is_some_and(|name| !attribute_name(name))
            || policy
                .avatar_attribute
                .as_deref()
                .is_some_and(|name| !attribute_name(name))
            || policy.name_attributes.as_ref().is_some_and(|names| {
                policy.full_name_attribute.is_some()
                    || !attribute_name(&names.first)
                    || !attribute_name(&names.last)
            })
            || policy
                .custom_profile_fields
                .iter()
                .any(|(field, attribute)| {
                    field.is_empty()
                        || field.trim() != field
                        || field.contains('\0')
                        || !attribute_name(attribute)
                })
            || policy
                .identity_attribute
                .as_deref()
                .is_some_and(|name| !attribute_name(name))
            || policy
                .account_status
                .as_ref()
                .is_some_and(|status| !attribute_name(&status.attribute))
            || policy.groups.as_ref().is_some_and(|groups| !groups.valid())
            || policy
                .bind
                .as_ref()
                .is_some_and(|bind| bind.dn.trim().is_empty() || bind.password.is_empty())
        {
            return Err(io::Error::other("Invalid native LDAP configuration").into());
        }

        let mut connector = TlsConnector::builder();
        connector.min_protocol_version(Some(Protocol::Tlsv12));
        if let Some(pem) = &policy.certificate_authority_pem {
            connector.add_root_certificate(Certificate::from_pem(pem.as_bytes())?);
        }
        let settings = LdapConnSettings::new()
            .set_conn_timeout(CONNECTION_TIMEOUT)
            .set_starttls(url.scheme() == "ldap")
            .set_connector(connector.build()?);
        Ok(Self {
            policy,
            settings,
            slots: tokio::sync::Semaphore::new(8),
        })
    }

    pub(super) fn configured_for(&self, realm_subdomain: &str) -> bool {
        self.policy.realm_subdomain == realm_subdomain
    }

    pub(super) fn allows_usernames(&self) -> bool {
        self.policy.username_attribute.is_some()
    }

    pub(super) fn maps_full_name(&self) -> bool {
        self.policy.full_name_attribute.is_some() || self.policy.name_attributes.is_some()
    }

    fn name_attributes(&self) -> impl Iterator<Item = &str> {
        self.policy
            .full_name_attribute
            .as_deref()
            .into_iter()
            .chain(
                self.policy
                    .name_attributes
                    .as_ref()
                    .into_iter()
                    .flat_map(|names| [names.first.as_str(), names.last.as_str()]),
            )
    }

    fn full_name(&self, entry: &SearchEntry) -> Option<String> {
        if let Some(attribute) = self.policy.full_name_attribute.as_deref() {
            return one_attribute(entry, attribute).map(str::to_owned);
        }
        let names = self.policy.name_attributes.as_ref()?;
        let first = one_attribute(entry, &names.first)?;
        let last = one_attribute(entry, &names.last)?;
        Some(format!("{first} {last}"))
    }

    fn add_status_attribute<'a>(&'a self, attributes: &mut Vec<&'a str>) {
        if let Some(status) = &self.policy.account_status
            && !attributes
                .iter()
                .any(|name| status.attribute.eq_ignore_ascii_case(name))
        {
            attributes.push(&status.attribute);
        }
    }

    fn status(&self, entry: &SearchEntry) -> Option<bool> {
        let status = self.policy.account_status.as_ref()?;
        status
            .format
            .enabled(one_attribute(entry, &status.attribute)?)
    }

    fn allowed_by_status(&self, entry: &SearchEntry) -> bool {
        self.policy.account_status.is_none() || self.status(entry) == Some(true)
    }

    pub(super) fn maps_linked_account_status(&self) -> bool {
        self.policy.account_status.is_some() && self.policy.identity_attribute.is_some()
    }

    pub(super) async fn account_status(
        &self,
        linked_id: &str,
    ) -> Result<Option<bool>, Box<dyn Error + Send + Sync>> {
        Ok(self
            .linked_profile_entry(linked_id, Vec::new())
            .await?
            .and_then(|entry| self.status(&entry)))
    }

    pub(super) fn maps_linked_identity(&self) -> bool {
        self.policy.identity_attribute.is_some()
    }

    pub(super) async fn linked_delivery_email(
        &self,
        linked_id: &str,
    ) -> Result<Option<String>, Box<dyn Error + Send + Sync>> {
        let attribute = self.policy.email_attribute.as_str();
        Ok(self
            .linked_profile_entry(linked_id, vec![attribute])
            .await?
            .filter(|entry| self.allowed_by_status(entry))
            .and_then(|entry| one_attribute(&entry, attribute).map(str::to_owned)))
    }

    async fn linked_profile_entry<'a>(
        &'a self,
        linked_id: &str,
        mut attributes: Vec<&'a str>,
    ) -> Result<Option<SearchEntry>, Box<dyn Error + Send + Sync>> {
        let Some(identity) = self.policy.identity_attribute.as_deref() else {
            return Ok(None);
        };
        if linked_id.is_empty() {
            return Ok(None);
        }
        let _slot = self.slots.try_acquire()?;
        let mut ldap = self.connect().await?;
        let is_dn = identity.eq_ignore_ascii_case("dn");
        if !is_dn
            && !attributes
                .iter()
                .any(|name| identity.eq_ignore_ascii_case(name))
        {
            attributes.push(identity);
        }
        self.add_status_attribute(&mut attributes);
        let search = if is_dn {
            ldap.with_timeout(REQUEST_TIMEOUT)
                .search(linked_id, Scope::Base, &self.policy.user_filter, attributes)
                .await
                .map_err(directory_error)?
        } else {
            self.search(&mut ldap, identity, linked_id, attributes, 2)
                .await?
        };
        let _ = ldap.with_timeout(REQUEST_TIMEOUT).unbind().await;
        // A missing DN or a non-unique match cannot identify a linked account.
        if matches!(search.1.rc, 4 | 32) {
            return Ok(None);
        }
        let (mut entries, result) = search.success().map_err(directory_error)?;
        if entries.len() != 1 || !result.refs.is_empty() {
            return Ok(None);
        }
        let entry = SearchEntry::construct(entries.pop().expect("single LDAP search entry"));
        let found = if is_dn {
            Some(entry.dn.as_str())
        } else {
            one_attribute(&entry, identity)
        };
        Ok((found == Some(linked_id)).then_some(entry))
    }

    pub(super) async fn profile_full_name(
        &self,
        email: &str,
        linked_id: Option<&str>,
    ) -> Result<Option<String>, Box<dyn Error + Send + Sync>> {
        if !self.maps_full_name() {
            return Ok(None);
        }
        let entry = self
            .profile_entry(email, linked_id, self.name_attributes().collect())
            .await?;
        Ok(entry
            .filter(|entry| self.allowed_by_status(entry))
            .and_then(|entry| self.full_name(&entry)))
    }

    pub(super) fn maps_avatar(&self) -> bool {
        self.policy.avatar_attribute.is_some()
    }

    pub(super) async fn profile_avatar(
        &self,
        email: &str,
        linked_id: Option<&str>,
    ) -> Result<Option<Vec<u8>>, Box<dyn Error + Send + Sync>> {
        let Some(attribute) = self.policy.avatar_attribute.as_deref() else {
            return Ok(None);
        };
        let entry = match linked_id {
            Some(linked_id) => {
                self.linked_profile_entry(linked_id, vec![attribute])
                    .await?
            }
            None => self.profile_entry(email, None, vec![attribute]).await?,
        };
        Ok(entry
            .filter(|entry| self.allowed_by_status(entry))
            .and_then(|entry| {
                entry
                    .bin_attrs
                    .into_iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(attribute))
                    .and_then(|(_, values)| values.into_iter().next())
            }))
    }

    pub(super) fn synchronized_group_names(&self) -> Option<&BTreeSet<String>> {
        Some(&self.policy.groups.as_ref()?.names)
    }

    pub(super) async fn profile_groups(
        &self,
        email: &str,
        linked_id: Option<&str>,
    ) -> Result<Option<BTreeSet<String>>, Box<dyn Error + Send + Sync>> {
        let Some(groups) = &self.policy.groups else {
            return Ok(None);
        };
        let entry = if let Some(linked_id) = linked_id {
            self.linked_profile_entry(linked_id, vec!["1.1"]).await?
        } else {
            self.profile_entry(email, None, Vec::new()).await?
        };
        let Some(entry) = entry.filter(|entry| self.allowed_by_status(entry)) else {
            return Ok(None);
        };
        let _slot = self.slots.try_acquire()?;
        let mut ldap = self.connect().await?;
        let memberships = tokio::time::timeout(
            Duration::from_secs(60),
            groups.memberships(&mut ldap, entry.dn),
        )
        .await;
        let _ = ldap.with_timeout(REQUEST_TIMEOUT).unbind().await;
        Ok(Some(memberships??))
    }

    pub(super) fn maps_custom_profile_fields(&self) -> bool {
        !self.policy.custom_profile_fields.is_empty()
    }

    pub(super) async fn custom_profile_fields(
        &self,
        email: &str,
        linked_id: Option<&str>,
    ) -> Result<Vec<(&str, String)>, Box<dyn Error + Send + Sync>> {
        let attributes = self
            .policy
            .custom_profile_fields
            .values()
            .map(String::as_str)
            .collect();
        let Some(entry) = self
            .profile_entry(email, linked_id, attributes)
            .await?
            .filter(|entry| self.allowed_by_status(entry))
        else {
            return Ok(Vec::new());
        };
        Ok(self
            .policy
            .custom_profile_fields
            .iter()
            .filter_map(|(name, attribute)| {
                Some((name.as_str(), one_attribute(&entry, attribute)?.to_owned()))
            })
            .collect())
    }

    async fn profile_entry<'a>(
        &'a self,
        email: &str,
        linked_id: Option<&str>,
        mut attributes: Vec<&'a str>,
    ) -> Result<Option<SearchEntry>, Box<dyn Error + Send + Sync>> {
        let _slot = self.slots.try_acquire()?;
        let mut ldap = self.connect().await?;
        if !attributes
            .iter()
            .any(|name| self.policy.email_attribute.eq_ignore_ascii_case(name))
        {
            attributes.push(&self.policy.email_attribute);
        }
        if let Some(identity) = self.policy.identity_attribute.as_deref()
            && !identity.eq_ignore_ascii_case("dn")
            && !attributes
                .iter()
                .any(|name| identity.eq_ignore_ascii_case(name))
        {
            attributes.push(identity);
        }
        self.add_status_attribute(&mut attributes);
        let search = self
            .search(
                &mut ldap,
                &self.policy.email_attribute,
                email,
                attributes,
                2,
            )
            .await?;
        let _ = ldap.with_timeout(REQUEST_TIMEOUT).unbind().await;
        if search.1.rc == 4 {
            return Ok(None);
        }
        let (mut entries, result) = search.success().map_err(directory_error)?;
        if entries.len() != 1 || !result.refs.is_empty() {
            return Ok(None);
        }
        let entry = SearchEntry::construct(entries.pop().expect("single LDAP search entry"));
        if !one_attribute(&entry, &self.policy.email_attribute)
            .is_some_and(|address| address.eq_ignore_ascii_case(email))
        {
            return Ok(None);
        }
        let identity = self
            .policy
            .identity_attribute
            .as_deref()
            .and_then(|attribute| {
                if attribute.eq_ignore_ascii_case("dn") {
                    Some(entry.dn.as_str())
                } else {
                    one_attribute(&entry, attribute)
                }
            });
        if identity != linked_id || self.policy.identity_attribute.is_some() && identity.is_none() {
            return Ok(None);
        }
        Ok(Some(entry))
    }

    pub(super) async fn session_email(
        &self,
        database: &Client,
        realm: i32,
        user: i32,
    ) -> Result<Option<String>, DatabaseError> {
        database
            .query_opt(
                "SELECT u.delivery_email FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE u.id=$1 AND r.id=$2 AND r.string_id=$3 AND NOT r.deactivated
               AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
               AND EXISTS (SELECT FROM zulip.zerver_realmauthenticationmethod method
                           WHERE method.realm_id=r.id AND method.name='LDAP')",
                &[&user, &realm, &self.policy.realm_subdomain],
            )
            .await?
            .map(|row| row.try_get(0))
            .transpose()
    }

    pub(super) async fn authenticate_account(
        &self,
        database: &Client,
        linking: Option<&Database>,
        realm: i32,
        username: &str,
        password: &str,
    ) -> Result<Option<(Account, Identity)>, Box<dyn Error + Send + Sync>> {
        if !enabled(database, realm).await? {
            return Ok(None);
        }
        let Some(identity) = self.authenticate(username, password).await? else {
            return Ok(None);
        };
        let account = match (
            account(database, realm, &self.policy.realm_subdomain, &identity).await?,
            linking,
            identity.directory_id.as_deref(),
        ) {
            (None, Some(database), Some(directory_id)) => {
                link_account(
                    database,
                    realm,
                    &self.policy.realm_subdomain,
                    &identity,
                    directory_id,
                )
                .await?
            }
            (account, _, _) => account,
        };
        Ok(account.map(|account| (account, identity)))
    }

    pub(super) async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<Option<Identity>, Box<dyn Error + Send + Sync>> {
        if password.is_empty() {
            return Ok(None);
        }
        let is_email = standard_email(username);
        let attribute = if is_email {
            self.policy.email_attribute.as_str()
        } else if let Some(attribute) = self.policy.username_attribute.as_deref() {
            attribute
        } else {
            return Ok(None);
        };
        let _slot = self.slots.try_acquire()?;
        let mut ldap = self.connect().await?;
        let mut attributes = vec![self.policy.email_attribute.as_str()];
        if let Some(name) = self.policy.identity_attribute.as_deref()
            && !name.eq_ignore_ascii_case("dn")
            && !name.eq_ignore_ascii_case(&self.policy.email_attribute)
        {
            attributes.push(name);
        }
        for name in self.name_attributes() {
            if !attributes
                .iter()
                .any(|attribute| name.eq_ignore_ascii_case(attribute))
            {
                attributes.push(name);
            }
        }
        self.add_status_attribute(&mut attributes);
        let search = self
            .search(&mut ldap, attribute, username, attributes, 2)
            .await?;
        // LDAP size-limit exceeded. More than one match cannot identify a user.
        if search.1.rc == 4 {
            return Ok(None);
        }
        let (mut entries, result) = search.success().map_err(directory_error)?;
        if entries.len() != 1 || !result.refs.is_empty() {
            return Ok(None);
        }
        let entry = SearchEntry::construct(entries.pop().expect("single LDAP search entry"));
        let Some(address) = one_attribute(&entry, &self.policy.email_attribute).filter(|address| {
            standard_email(address) && (!is_email || address.eq_ignore_ascii_case(username))
        }) else {
            return Ok(None);
        };
        let directory_id = match self.policy.identity_attribute.as_deref() {
            Some(name) if name.eq_ignore_ascii_case("dn") => Some(entry.dn.clone()),
            Some(name) => {
                let Some(identity) = one_attribute(&entry, name) else {
                    return Ok(None);
                };
                Some(identity.to_owned())
            }
            None => None,
        };
        if entry.dn.is_empty() {
            return Ok(None);
        }
        let bind = ldap
            .with_timeout(REQUEST_TIMEOUT)
            .simple_bind(&entry.dn, password)
            .await
            .map_err(directory_error)?;
        let _ = ldap.with_timeout(REQUEST_TIMEOUT).unbind().await;
        // Invalid credentials. Preserve other failures as service errors.
        if bind.rc == 49 {
            return Ok(None);
        }
        bind.success().map_err(directory_error)?;
        if !self.allowed_by_status(&entry) {
            return Ok(None);
        }
        let full_name = self.full_name(&entry);
        Ok(Some(Identity {
            email: address.to_owned(),
            directory_id,
            full_name,
        }))
    }
    pub(super) async fn manages_password(
        &self,
        database: &(impl GenericClient + Sync),
        realm: i32,
        email: &str,
    ) -> Result<bool, Box<dyn Error + Send + Sync>> {
        let eligible: bool = database
            .query_one(
                "SELECT EXISTS(SELECT FROM zulip.zerver_realmauthenticationmethod method
               JOIN zulip.zerver_realm realm ON realm.id=method.realm_id
               WHERE realm.id=$1 AND realm.string_id=$2 AND NOT realm.deactivated
                 AND method.name='LDAP')",
                &[&realm, &self.policy.realm_subdomain],
            )
            .await?
            .try_get(0)?;
        if !eligible {
            return Ok(false);
        }
        let _slot = self.slots.try_acquire()?;
        let mut ldap = self.connect().await?;
        let search = self
            .search(
                &mut ldap,
                &self.policy.email_attribute,
                email,
                vec!["1.1"],
                1,
            )
            .await?;
        let _ = ldap.with_timeout(REQUEST_TIMEOUT).unbind().await;
        // An ambiguous address still belongs to the directory.
        if search.1.rc == 4 {
            return Ok(true);
        }
        let (entries, result) = search.success().map_err(directory_error)?;
        if entries.is_empty() && !result.refs.is_empty() {
            return Err(io::Error::other("Incomplete LDAP account lookup").into());
        }
        Ok(!entries.is_empty())
    }

    async fn connect(&self) -> io::Result<Ldap> {
        let (connection, mut ldap) =
            LdapConnAsync::with_settings(self.settings.clone(), &self.policy.url)
                .await
                .map_err(directory_error)?;
        tokio::spawn(async move {
            let _ = connection.drive().await;
        });

        if let Some(bind) = &self.policy.bind {
            ldap.with_timeout(REQUEST_TIMEOUT)
                .simple_bind(&bind.dn, &bind.password)
                .await
                .and_then(|result| result.success())
                .map_err(directory_error)?;
        }
        Ok(ldap)
    }

    async fn search(
        &self,
        ldap: &mut Ldap,
        attribute: &str,
        value: &str,
        attributes: Vec<&str>,
        maximum: i32,
    ) -> io::Result<SearchResult> {
        let filter = format!(
            "(&{}({}={}))",
            self.policy.user_filter,
            attribute,
            ldap_escape(value),
        );
        ldap.with_search_options(SearchOptions::new().sizelimit(maximum))
            .with_timeout(REQUEST_TIMEOUT)
            .search(&self.policy.user_base, Scope::Subtree, &filter, attributes)
            .await
            .map_err(directory_error)
    }
}

async fn enabled(database: &Client, realm: i32) -> Result<bool, DatabaseError> {
    database
        .query_one(
            "SELECT EXISTS(SELECT FROM zulip.zerver_realmauthenticationmethod method
           JOIN zulip.zerver_realm realm ON realm.id=method.realm_id
           WHERE realm.id=$1 AND NOT realm.deactivated AND method.name='LDAP')",
            &[&realm],
        )
        .await?
        .try_get(0)
}

pub(super) async fn insert_link(
    transaction: &Transaction<'_>,
    realm: i32,
    user: i32,
    directory_id: &str,
) -> Result<bool, DatabaseError> {
    Ok(transaction
        .execute(
            "INSERT INTO zulip.zerver_externalauthid
             (date_created, external_auth_method_name, external_auth_id, realm_id, user_id)
             VALUES (statement_timestamp(), 'ldap', $1, $2, $3) ON CONFLICT DO NOTHING",
            &[&directory_id, &realm, &user],
        )
        .await?
        == 1)
}

async fn link_account(
    database: &Database,
    realm: i32,
    subdomain: &str,
    identity: &Identity,
    directory_id: &str,
) -> Result<Option<Account>, Box<dyn Error + Send + Sync>> {
    let mut writer = database.writer().await?;
    let transaction = writer.transaction().await?;
    let Some(row) = transaction
        .query_opt(
            "SELECT u.id FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.id=$1 AND r.string_id=$3 AND NOT r.deactivated
               AND upper(u.delivery_email::text)=upper($2)
               AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy AND NOT u.is_deleted
               AND EXISTS (SELECT FROM zulip.zerver_realmauthenticationmethod method
                           WHERE method.realm_id=r.id AND method.name='LDAP')
             FOR NO KEY UPDATE OF u",
            &[&realm, &identity.email, &subdomain],
        )
        .await?
    else {
        return Ok(None);
    };
    let user: i32 = row.try_get(0)?;
    insert_link(&transaction, realm, user, directory_id).await?;
    // A concurrent login can create the same link. A conflicting link
    // must never issue credentials for the account found by email.
    let linked = account(&transaction, realm, subdomain, identity)
        .await?
        .filter(|account| account.id == user);
    if linked.is_some() {
        transaction.commit().await?;
    }
    Ok(linked)
}

async fn account(
    database: &(impl GenericClient + Sync),
    realm: i32,
    subdomain: &str,
    identity: &Identity,
) -> Result<Option<Account>, DatabaseError> {
    let Some(row) = database.query_opt(
        "SELECT u.id, u.delivery_email, u.api_key, u.password
         FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
         WHERE r.id=$1 AND r.string_id=$4 AND NOT r.deactivated
           AND u.is_active AND NOT u.is_bot AND NOT u.is_mirror_dummy
           AND EXISTS (SELECT FROM zulip.zerver_realmauthenticationmethod method
                       WHERE method.realm_id=r.id AND method.name='LDAP')
           AND CASE WHEN $3::text IS NULL THEN upper(u.delivery_email::text)=upper($2) AND NOT EXISTS (
               SELECT FROM zulip.zerver_externalauthid external
               WHERE external.realm_id=u.realm_id AND external.user_id=u.id AND external.external_auth_method_name='ldap'
           ) ELSE EXISTS (
               SELECT FROM zulip.zerver_externalauthid external
               WHERE external.realm_id=u.realm_id AND external.user_id=u.id
                 AND external.external_auth_method_name='ldap' AND external.external_auth_id=$3
           ) END",
        &[&realm, &identity.email, &identity.directory_id, &subdomain],
    ).await? else {
        return Ok(None);
    };
    Ok(Some(Account {
        id: row.try_get("id")?,
        email: row.try_get("delivery_email")?,
        api_key: row.try_get("api_key")?,
        password_hash: row.try_get("password")?,
    }))
}
