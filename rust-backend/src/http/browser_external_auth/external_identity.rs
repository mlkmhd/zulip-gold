use std::path::Path;

use tokio_postgres::{Error, Row, Transaction};

use crate::http::{
    api_key_write::CacheManifest,
    own_profile::ProfileReadRehearsal,
    scim_reads::user_email::{self, AddressAuthority, EmailUpdate, avatar_policy},
};

pub(super) struct Policy {
    method: String,
    profile: ProfileReadRehearsal,
}

pub(super) fn method_name(idp: &str, issuer: &str) -> String {
    format!("oidc:<{idp}>:<{issuer}>")
}

impl Policy {
    pub(super) fn load(method: String, profiles: &Path) -> std::io::Result<Self> {
        Ok(Self {
            method,
            profile: ProfileReadRehearsal::from_pilot_directory(profiles)?,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Bound<'a> {
    pub policy: &'a Policy,
    pub subject: &'a str,
}

impl Bound<'_> {
    pub(super) async fn account(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        subdomain: &str,
        email: &str,
        required_method: Option<&str>,
    ) -> Result<Option<Row>, Error> {
        let method = &self.policy.method;
        let owner = tx
            .query_opt(
                "SELECT user_id FROM zulip.zerver_externalauthid
                 WHERE realm_id=$1 AND external_auth_method_name=$2 AND external_auth_id=$3",
                &[&realm, &method, &self.subject],
            )
            .await?
            .map(|row| row.try_get::<_, i32>(0))
            .transpose()?;
        let Some(account) = tx
            .query_opt(
                "SELECT u.id,u.email,u.delivery_email,u.api_key,u.password,u.enable_login_emails
             FROM zulip.zerver_userprofile u JOIN zulip.zerver_realm r ON r.id=u.realm_id
             WHERE r.id=$1 AND r.string_id=$2 AND NOT r.deactivated AND r.default_language='en'
               AND u.is_active AND NOT u.is_bot AND NOT u.is_deleted AND NOT u.is_mirror_dummy
               AND ($7::text IS NULL OR EXISTS (
                   SELECT FROM zulip.zerver_realmauthenticationmethod enabled
                   WHERE enabled.realm_id=r.id AND enabled.name=$7
               ))
               AND CASE WHEN $4::integer IS NOT NULL THEN u.id=$4 AND EXISTS (
                   SELECT FROM zulip.zerver_externalauthid link
                   WHERE link.user_id=u.id AND link.realm_id=r.id
                     AND link.external_auth_method_name=$5 AND link.external_auth_id=$6
               ) ELSE upper(u.delivery_email::text)=upper($3) END
             FOR NO KEY UPDATE OF u FOR SHARE OF r",
                &[
                    &realm,
                    &subdomain,
                    &email,
                    &owner,
                    &method,
                    &self.subject,
                    &required_method,
                ],
            )
            .await?
        else {
            return Ok(None);
        };
        if owner.is_some() {
            return Ok(Some(account));
        }
        let user: i32 = account.try_get("id")?;
        tx.execute(
            "INSERT INTO zulip.zerver_externalauthid
             (date_created,external_auth_method_name,external_auth_id,realm_id,user_id)
             VALUES (statement_timestamp(),$1,$2,$3,$4) ON CONFLICT DO NOTHING",
            &[&method, &self.subject, &realm, &user],
        )
        .await?;
        // Both the external subject and the account can have only one link
        // for this provider. Recheck which account won a concurrent insert.
        let linked: bool = tx
            .query_one(
                "SELECT EXISTS (SELECT FROM zulip.zerver_externalauthid
                 WHERE realm_id=$1 AND external_auth_method_name=$2 AND external_auth_id=$3 AND user_id=$4)",
                &[&realm, &method, &self.subject, &user],
            )
            .await?
            .try_get(0)?;
        Ok(linked.then_some(account))
    }

    pub(super) async fn email_update(
        &self,
        tx: &Transaction<'_>,
        realm: i32,
        user: i32,
        email: &str,
        current: &str,
        cache: &CacheManifest,
    ) -> Result<Option<EmailUpdate>, Error> {
        if current == email || !user_email::supported_address(email) {
            return Ok(None);
        }
        user_email::prepare(
            tx,
            realm,
            user,
            email,
            avatar_policy(&self.policy.profile, realm).as_ref(),
            AddressAuthority::Directory(cache),
        )
        .await
    }
}
