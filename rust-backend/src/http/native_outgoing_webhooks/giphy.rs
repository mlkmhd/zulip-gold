use std::time::Duration;

use serde_json::Value;
use url::Url;

use crate::outbound_post::{self, PostOptions};

use super::WorkerError;

pub(super) const ATTRIBUTION: &str =
    "[](/static/images/interactive-bot/giphy/powered-by-giphy.png)";
pub(super) const ATTRIBUTION_HTML: &str = r#"<p><img src="/static/images/interactive-bot/giphy/powered-by-giphy.png" alt="Powered by Giphy"></p>"#;

#[derive(Clone)]
pub(in crate::http) struct Provider {
    origin: Url,
    ca_bundle: String,
}

impl Provider {
    pub(in crate::http) fn new(origin: &str, ca_bundle: String) -> Result<Self, WorkerError> {
        let origin = Url::parse(origin)?;
        if origin.scheme() != "https"
            || origin.host().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.path() != "/"
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err("The embedded Giphy bot requires an HTTPS origin".into());
        }
        Ok(Self { origin, ca_bundle })
    }

    pub(super) async fn reply(
        &self,
        api_key: String,
        keyword: String,
    ) -> Result<Option<String>, WorkerError> {
        let provider = self.clone();
        Ok(tokio::task::spawn_blocking(move || provider.fetch(api_key, &keyword)).await?)
    }

    pub(in crate::http) async fn accepts_key(&self, api_key: String) -> bool {
        if api_key.is_empty() {
            return false;
        }
        let provider = self.clone();
        tokio::task::spawn_blocking(move || {
            provider
                .request(&api_key, "Hello")
                .is_ok_and(|response| (200..300).contains(&response.status))
        })
        .await
        .unwrap_or(false)
    }

    fn request_url(&self, api_key: &str, keyword: &str) -> Url {
        let mut request = self.origin.clone();
        if keyword.is_empty() {
            request.set_path("/v1/gifs/random");
        } else {
            request.set_path("/v1/gifs/translate");
            request.query_pairs_mut().append_pair("s", keyword);
        }
        request.query_pairs_mut().append_pair("api_key", api_key);
        request
    }

    fn request(
        &self,
        api_key: &str,
        keyword: &str,
    ) -> Result<outbound_post::Response, curl::Error> {
        outbound_post::get(
            self.request_url(api_key, keyword).as_str(),
            vec![("Accept".into(), "application/json".into())],
            PostOptions {
                ca_bundle: &self.ca_bundle,
                proxy: None,
                connect_timeout: Some(Duration::from_secs(3)),
                deadline: Some(Duration::from_secs(8)),
                idle_timeout: None,
                response_limit: Some(512 * 1024),
                decode_compression: true,
            },
        )
    }

    fn fetch(&self, api_key: String, keyword: &str) -> Option<String> {
        match self.request(&api_key, keyword) {
            Ok(response) if (200..300).contains(&response.status) => {
                let json = serde_json::from_slice(&response.body).ok()?;
                Some(render_reply(&json, keyword))
            }
            Ok(_) => None,
            Err(_) => Some(
                "Uh oh, sorry :slightly_frowning_face:, I cannot process your request right now. But, let's try again later! :grin:"
                    .into(),
            ),
        }
    }
}

fn render_reply(json: &Value, keyword: &str) -> String {
    let link = json["data"]["images"]["original"]["url"]
        .as_str()
        .and_then(|link| Url::parse(link).ok())
        .filter(|link| {
            link.scheme() == "https" && link.username().is_empty() && link.password().is_none()
        });
    if let Some(link) = link {
        let link = link.as_str().replace(['<', '>'], "");
        let link = link.replace('(', "%28").replace(')', "%29");
        return format!("[Click to enlarge]({link}){ATTRIBUTION}");
    }
    format!("Sorry, I don't have a GIF for \"{keyword}\"! :astonished:")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uses_giphy_translate_and_random_endpoints() {
        let provider = Provider::new("https://api.giphy.com", String::new()).unwrap();
        let translate = provider.request_url("test+key", "cat & dog");
        assert_eq!(translate.path(), "/v1/gifs/translate");
        assert_eq!(
            translate.query_pairs().collect::<Vec<_>>(),
            [
                ("s".into(), "cat & dog".into()),
                ("api_key".into(), "test+key".into())
            ]
        );
        assert_eq!(
            provider.request_url("test+key", "").path(),
            "/v1/gifs/random"
        );
        assert!(Provider::new("http://api.giphy.com", String::new()).is_err());
    }

    #[test]
    fn renders_https_giphy_result_and_empty_search() {
        let reply = render_reply(
            &json!({"data":{"images":{"original":{"url":"https://media.giphy.com/path(1)/giphy.gif"}}}}),
            "cat",
        );
        assert_eq!(
            reply,
            "[Click to enlarge](https://media.giphy.com/path%281%29/giphy.gif)[](/static/images/interactive-bot/giphy/powered-by-giphy.png)"
        );
        assert_eq!(
            render_reply(&json!({"data":[]}), "cat"),
            "Sorry, I don't have a GIF for \"cat\"! :astonished:"
        );
    }
}
