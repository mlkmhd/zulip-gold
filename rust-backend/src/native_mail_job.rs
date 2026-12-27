use serde::{Deserialize, Serialize};

pub(crate) const QUEUE: &str = "native_transactional_email";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TextEmail {
    pub recipient: String,
    pub subject: String,
    pub body: String,
}
