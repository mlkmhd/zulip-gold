use openidconnect::{
    AccessTokenHash, AuthType, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    EndpointMaybeSet, EndpointNotSet, EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce,
    OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope, TokenResponse,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreClientAuthMethod, CoreProviderMetadata,
        CoreUserInfoClaims,
    },
};
use serde::Deserialize;
use std::{error::Error, io};

use super::oauth_https::{https_uri, request_https};

type Client = CoreClient<
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provider {
    issuer: IssuerUrl,
    client_id: ClientId,
    client_secret: ClientSecret,
    provider_ca_pem: Option<String>,
}

pub(super) enum EmailVerification {
    RejectExplicitlyUnverified,
    RequireVerified,
}

pub(super) struct Identity {
    pub email: String,
    pub subject: String,
}

pub(super) struct Authorization {
    pub location: String,
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

impl Provider {
    pub(super) fn validate(&self) -> Result<()> {
        if !https_uri(self.issuer.as_str())
            || self.issuer.url().query().is_some()
            || self.client_id.as_str().is_empty()
            || self.client_secret.secret().is_empty()
        {
            return Err("Invalid OpenID Connect provider configuration".into());
        }
        Ok(())
    }

    pub(super) fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    fn discover(&self, callback: &str) -> Result<Client> {
        let metadata =
            CoreProviderMetadata::discover(&self.issuer, &|request| self.request(request))?;
        if !https_uri(metadata.authorization_endpoint().as_str())
            || metadata
                .token_endpoint()
                .is_none_or(|url| !https_uri(url.as_str()))
        {
            return Err(
                "The OpenID Connect provider requires HTTPS authorization and token URLs".into(),
            );
        }
        let auth_type = match metadata.token_endpoint_auth_methods_supported() {
            Some(methods) if !methods.contains(&CoreClientAuthMethod::ClientSecretBasic) => {
                if !methods.contains(&CoreClientAuthMethod::ClientSecretPost) {
                    return Err("The OpenID Connect provider requires an unsupported client authentication method".into());
                }
                AuthType::RequestBody
            }
            _ => AuthType::BasicAuth,
        };
        Ok(CoreClient::from_provider_metadata(
            metadata,
            self.client_id.clone(),
            Some(self.client_secret.clone()),
        )
        .set_auth_type(auth_type)
        .set_redirect_uri(RedirectUrl::new(callback.to_owned())?))
    }

    pub(super) fn authorize(&self, callback: &str) -> Result<Authorization> {
        let client = self.discover(callback)?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (location, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("email".to_owned()))
            .set_pkce_challenge(challenge)
            .url();
        Ok(Authorization {
            location: location.to_string(),
            state: state.secret().clone(),
            nonce: nonce.secret().clone(),
            verifier: verifier.secret().clone(),
        })
    }

    pub(super) fn authenticate(
        &self,
        callback: &str,
        code: String,
        nonce: String,
        pkce_verifier: String,
        email_verification: EmailVerification,
    ) -> Result<Identity> {
        let client = self.discover(callback)?;
        let http_client = |request| self.request(request);
        let tokens = client
            .exchange_code(AuthorizationCode::new(code))?
            .set_pkce_verifier(PkceCodeVerifier::new(pkce_verifier))
            .request(&http_client)?;
        let id_token = tokens.id_token().ok_or("Missing OpenID Connect ID token")?;
        let verifier = client.id_token_verifier();
        let claims = id_token.claims(&verifier, &Nonce::new(nonce))?;
        if let Some(expected) = claims.access_token_hash() {
            let hash = AccessTokenHash::from_token(
                tokens.access_token(),
                id_token.signing_alg()?,
                id_token.signing_key(&verifier)?,
            )?;
            if hash != *expected {
                return Err("OpenID Connect token mismatch".into());
            }
        }

        let subject = claims.subject();
        let (email, verified) = if let Some(email) = claims.email() {
            (email.as_str().to_owned(), claims.email_verified())
        } else {
            let info: CoreUserInfoClaims = client
                .user_info(tokens.access_token().clone(), Some(subject.clone()))?
                .request(&http_client)?;
            (
                info.email()
                    .ok_or("Missing OpenID Connect email")?
                    .as_str()
                    .to_owned(),
                info.email_verified(),
            )
        };
        let allowed = match email_verification {
            EmailVerification::RejectExplicitlyUnverified => verified != Some(false),
            EmailVerification::RequireVerified => verified == Some(true),
        };
        if !allowed
            || email.is_empty()
            || email.contains('\0')
            || subject.as_str().is_empty()
            || subject.as_str().contains('\0')
        {
            return Err("Invalid OpenID Connect identity".into());
        }
        Ok(Identity {
            email,
            subject: subject.as_str().to_owned(),
        })
    }

    fn request(&self, request: HttpRequest) -> io::Result<HttpResponse> {
        request_https(request, self.provider_ca_pem.as_deref()).map_err(io::Error::other)
    }
}
