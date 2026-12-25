use std::{error::Error, time::Duration};

use redis::{
    RedisResult,
    aio::{ConnectionManager, ConnectionManagerConfig},
};
use serde_json::Value;

const KEY_PREFIX: &str = "login_key_";
const TAKE: &str = "if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('DEL', KEYS[1])
end
return 0";

pub(super) struct HandoffStore(ConnectionManager);

pub(super) struct HandoffClaim {
    store: ConnectionManager,
    key: String,
    payload: Vec<u8>,
    pub email: String,
    pub redirect_to: String,
}

impl HandoffStore {
    pub(super) async fn connect(redis_url: &str) -> Result<Self, Box<dyn Error>> {
        let client = redis::Client::open(redis_url)?;
        if client.get_connection_info().redis_settings().db() != 0 {
            return Err("Browser sign-in handoffs use Django's Redis database 0".into());
        }
        let config = ConnectionManagerConfig::new()
            .set_number_of_retries(1)
            .set_connection_timeout(Some(Duration::from_secs(5)))
            .set_response_timeout(Some(Duration::from_secs(5)));
        Ok(Self(
            ConnectionManager::new_with_config(client, config).await?,
        ))
    }

    pub(super) async fn peek(&self, token: &str, realm: &str) -> RedisResult<Option<HandoffClaim>> {
        if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let key = format!("{KEY_PREFIX}{token}");
        let mut store = self.0.clone();
        let Some(payload): Option<Vec<u8>> =
            redis::cmd("GET").arg(&key).query_async(&mut store).await?
        else {
            return Ok(None);
        };
        if payload.len() > 16_384 {
            return Ok(None);
        }
        let Ok(Value::Object(data)) = serde_json::from_slice::<Value>(&payload) else {
            return Ok(None);
        };
        let Some(email) = data.get("email").and_then(Value::as_str) else {
            return Ok(None);
        };
        if email.is_empty()
            || email.contains('\0')
            || data.get("subdomain").and_then(Value::as_str) != Some(realm)
            || data.get("is_signup") != Some(&Value::Bool(false))
            || ["mobile_flow_otp", "desktop_flow_otp", "is_realm_creation"]
                .iter()
                .any(|field| data.get(*field).is_some_and(|value| !value.is_null()))
            || data
                .get("params_to_store_in_authenticated_session")
                .is_some_and(|value| value.as_object().is_none_or(|map| !map.is_empty()))
        {
            return Ok(None);
        }
        let redirect_to = match data.get("redirect_to") {
            Some(Value::String(path)) => path.to_owned(),
            None => String::new(),
            _ => return Ok(None),
        };
        Ok(Some(HandoffClaim {
            store,
            key,
            payload,
            email: email.to_owned(),
            redirect_to,
        }))
    }
}

impl HandoffClaim {
    pub(super) async fn take(mut self) -> RedisResult<bool> {
        redis::cmd("EVAL")
            .arg(TAKE)
            .arg(1)
            .arg(self.key)
            .arg(self.payload)
            .query_async(&mut self.store)
            .await
    }
}
