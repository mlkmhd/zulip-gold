use super::{ApiError, Form, FormError, HeaderValue, RateLimit, Sessions, UserReads};
use crate::http::{
    browser_login::DEFAULT_SESSION_AGE, password_api_key, session::EMAIL_BACKEND,
    user_create_profile::hash_password,
};

const MANAGED_PASSWORD: &str = "Your Zulip password is managed in LDAP";

pub(super) const FIELDS: &[&str] = &["old_password", "new_password"];

impl UserReads {
    pub(super) async fn change_native_password(
        &self,
        database: &tokio_postgres::Client,
        account: (i32, i32),
        form: &Form,
        session: Option<&Sessions>,
        rate_limit: &mut Option<RateLimit>,
    ) -> Result<Option<HeaderValue>, ApiError> {
        let (user_id, realm_id) = account;
        let old_password = form
            .post_value("old_password")
            .ok_or(ApiError::Form(FormError::Missing("old_password")))?;
        let new_password = form
            .post_value("new_password")
            .ok_or(ApiError::Form(FormError::Missing("new_password")))?;
        if old_password.is_empty() || old_password.len() > 4096 {
            return Err(ApiError::BadRequest("Wrong password!"));
        }
        if !(8..=100).contains(&new_password.chars().count())
            || new_password.chars().any(char::is_control)
        {
            return Err(ApiError::BadRequest("New password is too weak!"));
        }
        let policy = self
            .password_api_key_policy
            .as_ref()
            .expect("password policy configured");
        let account = policy
            .session_account(database, user_id, realm_id)
            .await?
            .ok_or(ApiError::BadRequest("Wrong password!"))?;
        if let Some(directory) = &self.ldap_directory
            && directory
                .manages_password(database, realm_id, &account.email)
                .await
                .map_err(ApiError::database_unavailable)?
        {
            return Err(ApiError::BadRequest(MANAGED_PASSWORD));
        }
        let slot = policy
            .verification_slot()
            .ok_or(ApiError::DatabaseUnavailable)?;
        let limiter = self
            .rate_limiter
            .as_ref()
            .expect("standalone passwords require Redis");
        let authentication = limiter
            .check_password_authentication(&account.email, policy.rules())
            .await
            .map_err(ApiError::database_unavailable)?;
        let blocked = authentication.retry_after;
        *rate_limit = Some(match rate_limit.take() {
            Some(request) => request.combine(authentication),
            None => authentication,
        });
        if let Some(seconds) = blocked {
            return Err(ApiError::RateLimited(seconds));
        }

        let old_password = old_password.to_owned();
        let new_password = new_password.to_owned();
        let previous = account.password_hash.clone();
        let hash = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if !password_api_key::verify(&old_password, &previous) {
                return Err(ApiError::BadRequest("Wrong password!"));
            }
            if zxcvbn::zxcvbn(&new_password, &[]).guesses() < 10_000 {
                return Err(ApiError::BadRequest("New password is too weak!"));
            }
            hash_password(&new_password).ok_or(ApiError::DatabaseUnavailable)
        })
        .await
        .map_err(ApiError::database_unavailable)??;
        limiter
            .clear_password_authentication(&account.email)
            .await
            .map_err(ApiError::database_unavailable)?;

        let mut writer = self
            .database
            .writer()
            .await
            .map_err(ApiError::database_unavailable)?;
        let transaction = writer.transaction().await?;
        let updated = transaction
            .execute(
                "UPDATE zulip.zerver_userprofile u SET password=$1
                 FROM zulip.zerver_realm r
                 WHERE u.id=$2 AND u.realm_id=$3 AND u.password=$4 AND u.is_active
                   AND NOT u.is_bot AND NOT u.is_mirror_dummy AND upper(u.delivery_email::text)=upper($5)
                   AND r.id=u.realm_id AND NOT r.deactivated
                   AND EXISTS (SELECT 1 FROM zulip.zerver_realmauthenticationmethod m
                               WHERE m.realm_id=r.id AND m.name='Email')",
                &[&hash, &user_id, &realm_id, &account.password_hash, &account.email],
            )
            .await?;
        if updated == 0 {
            return Err(ApiError::BadRequest("Wrong password!"));
        }
        transaction
            .execute(
                "INSERT INTO zulip.zerver_realmauditlog (
                    realm_id, acting_user_id, modified_user_id, event_type, event_time, backfilled, extra_data
                 ) VALUES ($1, $2, $2, 122, transaction_timestamp(), false, '{}'::jsonb)",
                &[&realm_id, &user_id],
            )
            .await?;
        let renewed = if let Some(session) = session {
            Some(
                session
                    .new_authenticated_session(
                        &transaction,
                        user_id,
                        &hash,
                        EMAIL_BACKEND,
                        DEFAULT_SESSION_AGE,
                        None,
                    )
                    .await?
                    .ok_or(ApiError::DatabaseUnavailable)?,
            )
        } else {
            None
        };
        transaction.commit().await?;
        // Preserve the request's CSRF cookie while replacing its session cookie.
        match renewed {
            Some(renewed) => {
                let [session_cookie, _] = renewed.cache_after_commit().await;
                Ok(Some(session_cookie))
            }
            None => Ok(None),
        }
    }
}
