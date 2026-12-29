use axum::response::Response;

use crate::{account_identity::standard_email, http::invitation_write::confirmation_key};

use super::{ExternalSignIn, external_identity};
use crate::http::user_reads::native_signup::{
    EMAIL_INVITATION, REUSABLE_INVITE, VALID_REALM, oidc_checkpoint,
};

pub struct Policy {
    pub(in crate::http) path: String,
    pub(in crate::http) method: String,
    pub(in crate::http) linked: bool,
    pub(in crate::http) realm: i32,
    pub(in crate::http) provider: &'static str,
    pub(in crate::http) auth_method: Option<&'static str>,
    pub(in crate::http) label: &'static str,
}

impl Policy {
    pub(super) fn new(idp: &str, issuer: &str, linked: bool, realm: i32) -> Self {
        Self {
            path: format!("/accounts/register/social/oidc/{idp}"),
            method: external_identity::method_name(idp, issuer),
            linked,
            realm,
            provider: "oidc",
            auth_method: None,
            label: "OpenID Connect",
        }
    }

    fn for_provider(provider: &'static str, label: &'static str, realm: i32) -> Self {
        Self {
            path: format!("/accounts/register/social/{provider}"),
            method: provider.into(),
            linked: false,
            realm,
            provider,
            auth_method: Some(label),
            label,
        }
    }

    pub(super) fn saml(idp: &str, linked: bool, realm: i32) -> Self {
        Self {
            path: format!("/accounts/register/social/saml/{idp}"),
            method: format!("saml:{idp}"),
            linked,
            realm,
            provider: "saml",
            auth_method: Some("SAML"),
            label: "SAML",
        }
    }

    pub(super) fn google(realm: i32) -> Self {
        Self::for_provider("google", "Google", realm)
    }

    pub(super) fn github(realm: i32) -> Self {
        Self::for_provider("github", "GitHub", realm)
    }

    pub(super) fn gitlab(realm: i32) -> Self {
        Self::for_provider("gitlab", "GitLab", realm)
    }

    pub(super) async fn create(
        &self,
        state: &ExternalSignIn,
        email: &str,
        subject: Option<&str>,
        redirect: &str,
        invitation: Option<&str>,
        full_name: Option<&str>,
    ) -> Result<Option<Response>, Box<dyn std::error::Error + Send + Sync>> {
        if self.realm != state.realm_id || email.len() > 254 || !standard_email(email) {
            return Ok(None);
        }
        let mut writer = state.database.writer().await?;
        let tx = writer.transaction().await?;
        let realm = state.realm_id;
        // Share the per-address lock with password registration.
        tx.query_one(
            "SELECT pg_advisory_xact_lock($1,hashtext(lower($2::text)))",
            &[&realm, &email],
        )
        .await?;
        let Some(eligibility) = tx.query_opt(
            &format!(
                "SELECT t.id, r.invite_required FROM zulip.zerver_realm r CROSS JOIN zulip.django_content_type t
                 WHERE r.id=$1 AND r.string_id=$4 AND {VALID_REALM}
                   AND t.app_label='zerver' AND t.model='preregistrationuser'
                   AND ($3::text IS NULL OR EXISTS (
                       SELECT FROM zulip.zerver_realmauthenticationmethod m
                       WHERE m.realm_id=r.id AND m.name=$3))
                   AND NOT EXISTS (SELECT FROM zulip.zerver_userprofile u
                                   WHERE u.realm_id=r.id AND upper(u.delivery_email)=upper($2))
                 FOR SHARE OF r"
            ),
            &[&realm, &email, &self.auth_method, &state.realm_subdomain],
        ).await? else {
            return Ok(None);
        };
        let content_type: i32 = eligibility.try_get(0)?;
        let direct = tx
            .query_opt(EMAIL_INVITATION, &[&realm, &email, &None::<i64>])
            .await?;
        let (invite_id, direct_id, inviter, role, include_defaults, notify): (
            Option<i64>,
            Option<i64>,
            Option<i32>,
            i16,
            bool,
            bool,
        ) = if let Some(invitation) = invitation {
            if direct.is_some() {
                return Ok(None);
            }
            let Some(invite) = tx
                .query_opt(REUSABLE_INVITE, &[&realm, &invitation, &None::<i64>])
                .await?
            else {
                return Ok(None);
            };
            (
                Some(invite.try_get("id")?),
                None,
                None,
                invite.try_get("invited_as")?,
                invite.try_get("include_realm_default_subscriptions")?,
                false,
            )
        } else if let Some(direct) = direct {
            if !direct.try_get::<_, bool>("supported")? {
                return Ok(None);
            }
            (
                None,
                Some(direct.try_get("id")?),
                direct.try_get("referred_by_id")?,
                direct.try_get("invited_as")?,
                direct.try_get("include_realm_default_subscriptions")?,
                direct.try_get("notify_referrer_on_join")?,
            )
        } else {
            if eligibility.try_get::<_, bool>("invite_required")? {
                return Ok(None);
            }
            (None, None, None, 400, true, false)
        };
        let subject = subject.filter(|subject| self.linked && !subject.is_empty());
        if self.linked && subject.is_none() {
            return Ok(None);
        }
        if let Some(subject) = subject
            && tx
                .query_opt(
                    "SELECT 1 FROM zulip.zerver_externalauthid
                 WHERE realm_id=$1 AND external_auth_method_name=$2 AND external_auth_id=$3",
                    &[&realm, &self.method, &subject],
                )
                .await?
                .is_some()
        {
            return Ok(None);
        }
        let previous = tx
            .query_opt(
                "SELECT c.id, p.id AS signup FROM zulip.confirmation_confirmation c
             JOIN zulip.zerver_preregistrationuser p ON p.id=c.object_id AND p.realm_id=c.realm_id
             WHERE c.realm_id=$1 AND c.type=1 AND c.content_type_id=$2
               AND upper(p.email)=upper($3) AND p.status=0 AND p.created_user_id IS NULL
               AND NOT p.realm_creation AND NOT p.password_required
               AND p.referred_by_id IS NOT DISTINCT FROM $9 AND p.notify_referrer_on_join=$10
               AND p.multiuse_invite_id IS NOT DISTINCT FROM $6
               AND p.invited_as=$7 AND p.include_realm_default_subscriptions=$8
               AND p.external_auth_method_name=$4 AND p.external_auth_id IS NOT DISTINCT FROM $5
               AND ($11::bigint IS NULL OR EXISTS (SELECT FROM zulip.native_external_signup_invitation link
                    WHERE link.signup_id=p.id AND link.invitation_id=$11))
             ORDER BY c.id DESC LIMIT 1 FOR UPDATE OF c,p",
                &[
                    &realm,
                    &content_type,
                    &email,
                    &self.method,
                    &subject,
                    &invite_id,
                    &role,
                    &include_defaults,
                    &inviter,
                    &notify,
                    &direct_id,
                ],
            )
            .await?;
        let key = confirmation_key();
        let verified = full_name.is_some();
        let full_name = full_name.unwrap_or_default();
        if let Some(previous) = previous {
            let id: i64 = previous.try_get(0)?;
            let signup: i64 = previous.try_get("signup")?;
            tx.execute(
                "UPDATE zulip.zerver_preregistrationuser SET full_name=$1,full_name_validated=$2 WHERE id=$3",
                &[&full_name, &verified, &signup],
            ).await?;
            tx.execute(
                "UPDATE zulip.confirmation_confirmation SET confirmation_key=$1,
                    date_sent=transaction_timestamp(), expiry_date=transaction_timestamp()+interval '15 minutes'
                 WHERE id=$2",
                &[&key, &id],
            ).await?;
        } else {
            let id: i64 = tx.query_one(
                "INSERT INTO zulip.zerver_preregistrationuser
                    (email,full_name,full_name_validated,notify_referrer_on_join,invited_at,
                     realm_creation,password_required,status,invited_as,include_realm_default_subscriptions,
                     realm_id,is_realm_importer,external_auth_method_name,external_auth_id,multiuse_invite_id,referred_by_id)
                 VALUES ($1,$10,$11,$9,transaction_timestamp(),false,false,0,$5,$6,$2,false,$3,$4,$7,$8)
                 RETURNING id",
                &[&email, &realm, &self.method, &subject, &role, &include_defaults, &invite_id,
                  &inviter, &notify, &full_name, &verified],
            ).await?.try_get(0)?;
            tx.execute(
                "INSERT INTO zulip.confirmation_confirmation
                    (object_id,date_sent,confirmation_key,content_type_id,type,realm_id,expiry_date)
                 VALUES ($1,transaction_timestamp(),$2,$3,1,$4,transaction_timestamp()+interval '15 minutes')",
                &[&id, &key, &content_type, &realm],
            ).await?;
            if let Some(direct_id) = direct_id {
                tx.execute(
                    "INSERT INTO zulip.native_external_signup_invitation (signup_id,invitation_id) VALUES ($1,$2)",
                    &[&id, &direct_id],
                ).await?;
                tx.execute(
                    "INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id,stream_id)
                     SELECT $1, stream_id FROM zulip.zerver_preregistrationuser_streams WHERE preregistrationuser_id=$2",
                    &[&id, &direct_id],
                ).await?;
            }
            if let Some(invite_id) = invite_id {
                tx.execute(
                    "INSERT INTO zulip.zerver_preregistrationuser_streams (preregistrationuser_id,stream_id)
                     SELECT $1, stream_id FROM zulip.zerver_multiuseinvite_streams WHERE multiuseinvite_id=$2",
                    &[&id, &invite_id],
                ).await?;
            }
        }
        tx.commit().await?;
        let next = redirect.strip_prefix(&state.origin).unwrap_or("/");
        Ok(Some(oidc_checkpoint(self.provider, &key, next)))
    }
}
