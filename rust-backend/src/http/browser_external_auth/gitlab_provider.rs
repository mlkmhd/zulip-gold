use std::{error::Error, io};

use axum::http::{Request, StatusCode, Uri, header};
use oauth2::{
    AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, HttpRequest, HttpResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl,
    Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use serde::Deserialize;

use super::oauth_https::{Authorization, https_uri, request_https};

type Client = BasicClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;
type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provider {
    authorization_url: AuthUrl,
    token_url: TokenUrl,
    api_origin: String,
    client_id: ClientId,
    client_secret: ClientSecret,
    provider_ca_pem: Option<String>,
}

#[derive(Deserialize)]
struct Profile {
    email: String,
    state: Option<String>,
}

impl Provider {
    pub(super) fn validate(&self) -> Result<()> {
        let origin = self.api_origin.parse::<Uri>()?;
        if !https_uri(self.authorization_url.as_str())
            || !https_uri(self.token_url.as_str())
            || !https_uri(&self.api_origin)
            || origin.path() != "/"
            || origin.query().is_some()
            || self.client_id.as_str().is_empty()
            || self.client_secret.secret().is_empty()
        {
            return Err("Invalid GitLab OAuth configuration".into());
        }
        Ok(())
    }

    fn client(&self, callback: &str) -> Result<Client> {
        Ok(BasicClient::new(self.client_id.clone())
            .set_client_secret(self.client_secret.clone())
            .set_auth_uri(self.authorization_url.clone())
            .set_token_uri(self.token_url.clone())
            .set_redirect_uri(RedirectUrl::new(callback.to_owned())?)
            .set_auth_type(AuthType::RequestBody))
    }

    pub(super) fn authorize(&self, callback: &str) -> Result<Authorization> {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (location, state) = self
            .client(callback)?
            .authorize_url(CsrfToken::new_random)
            .add_scope(Scope::new("read_user".to_owned()))
            .set_pkce_challenge(challenge)
            .url();
        Ok(Authorization {
            location: location.to_string(),
            state: state.secret().clone(),
            verifier: verifier.secret().clone(),
        })
    }

    pub(super) fn authenticate(
        &self,
        callback: &str,
        code: String,
        verifier: String,
    ) -> Result<String> {
        let tokens = self
            .client(callback)?
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request(&|request| self.request(request))?;
        let request = Request::get(format!(
            "{}/api/v4/user",
            self.api_origin.trim_end_matches('/')
        ))
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", tokens.access_token().secret()),
        )
        .header(header::ACCEPT, "application/json")
        .header(header::USER_AGENT, "Zulip")
        .body(Vec::new())?;
        let response = self.request(request)?;
        if response.status() != StatusCode::OK {
            return Err("GitLab identity request failed".into());
        }
        // GitLab verifies the primary account email. Other addresses and the
        // public profile email are outside this authentication contract.
        let profile: Profile = serde_json::from_slice(response.body())?;
        if profile
            .state
            .as_deref()
            .is_some_and(|state| state != "active")
            || !super::super::password_api_key::standard_email(&profile.email)
        {
            return Err("An active GitLab account with a primary email is required".into());
        }
        Ok(profile.email)
    }

    fn request(&self, request: HttpRequest) -> io::Result<HttpResponse> {
        request_https(request, self.provider_ca_pem.as_deref()).map_err(io::Error::other)
    }
}
