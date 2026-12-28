use std::{collections::HashSet, error::Error, io};

use axum::http::{Request, StatusCode, Uri, header};
use oauth2::{
    AccessToken, AuthType, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken,
    EndpointNotSet, EndpointSet, HttpRequest, HttpResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse, TokenUrl, basic::BasicClient,
};
use serde::{Deserialize, de::DeserializeOwned};

use super::oauth_https::{https_uri, request_https};

const ORGANIZATION_SCOPE: &str = "read:org";
const PAGE_SIZE: usize = 100;
const MAX_PAGES: usize = 10;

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
    organization: Option<String>,
    team_id: Option<u64>,
}

pub(super) struct Authorization {
    pub location: String,
    pub state: String,
    pub verifier: String,
}

#[derive(Deserialize)]
struct Email {
    email: String,
    verified: bool,
    primary: bool,
}

#[derive(Deserialize)]
struct Team {
    id: u64,
}

#[derive(Deserialize)]
struct Membership {
    state: String,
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
            || self.team_id == Some(0)
            || (self.team_id.is_some() && self.organization.is_some())
            || self.organization.as_ref().is_some_and(|name| {
                !(1..=39).contains(&name.len())
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        {
            return Err("Invalid GitHub OAuth configuration".into());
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
        let client = self.client(callback)?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request = client
            .authorize_url(CsrfToken::new_random)
            .add_scope(Scope::new("user:email".to_owned()))
            .set_pkce_challenge(challenge);
        if self.organization.is_some() || self.team_id.is_some() {
            request = request.add_scope(Scope::new(ORGANIZATION_SCOPE.to_owned()));
        }
        let (location, state) = request.url();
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
    ) -> Result<Vec<String>> {
        let tokens = self
            .client(callback)?
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request(&|request| self.request(request))?;
        let token = tokens.access_token();
        if let Some(organization) = &self.organization {
            let membership: Membership =
                self.get(token, &format!("/user/memberships/orgs/{organization}"))?;
            if membership.state != "active" {
                return Err("GitHub organization membership is required".into());
            }
        } else if let Some(id) = self.team_id {
            let teams = self.list::<Team>(token, "/user/teams")?;
            if !teams.iter().any(|team| team.id == id) {
                return Err("GitHub team membership is required".into());
            }
        }
        let emails = verified_addresses(self.list(token, "/user/emails")?);
        if emails.is_empty() {
            return Err("A verified GitHub email is required".into());
        }
        Ok(emails)
    }

    fn list<T: DeserializeOwned>(&self, token: &AccessToken, endpoint: &str) -> Result<Vec<T>> {
        let mut results = Vec::new();
        for page in 1..=MAX_PAGES {
            let mut rows: Vec<T> = self.get(
                token,
                &format!("{endpoint}?per_page={PAGE_SIZE}&page={page}"),
            )?;
            let complete = rows.len() < PAGE_SIZE;
            results.append(&mut rows);
            if complete {
                return Ok(results);
            }
        }
        Err("GitHub sign-in returned too many results".into())
    }

    fn get<T: DeserializeOwned>(&self, token: &AccessToken, path: &str) -> Result<T> {
        let request = Request::get(format!("{}{path}", self.api_origin.trim_end_matches('/')))
            .header(header::AUTHORIZATION, format!("Bearer {}", token.secret()))
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "Zulip")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .body(Vec::new())?;
        let response = self.request(request)?;
        if response.status() != StatusCode::OK {
            return Err("GitHub identity request failed".into());
        }
        Ok(serde_json::from_slice(response.body())?)
    }

    fn request(&self, request: HttpRequest) -> io::Result<HttpResponse> {
        request_https(request, self.provider_ca_pem.as_deref()).map_err(io::Error::other)
    }
}

fn verified_addresses(mut emails: Vec<Email>) -> Vec<String> {
    emails.sort_by_key(|email| !email.primary);
    let mut seen = HashSet::new();
    emails
        .into_iter()
        .filter_map(|email| {
            (email.verified
                && super::super::password_api_key::standard_email(&email.email)
                && seen.insert(email.email.to_ascii_lowercase()))
            .then_some(email.email)
        })
        .collect()
}
