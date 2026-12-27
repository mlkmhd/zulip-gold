use serde_json::{Value, json};
use tokio_postgres::{Client, Error};

use super::super::{linkifiers, realm_domains, realm_playgrounds};

pub(super) async fn add(
    state: &mut Value,
    database: &Client,
    realm: i32,
    types: &[String],
    linkifier_url_template: bool,
) -> Result<(), Error> {
    for kind in types {
        let value = match kind.as_str() {
            "realm_domains" => json!(realm_domains::list(database, realm).await?),
            "realm_linkifiers" if linkifier_url_template => {
                json!(linkifiers::list(database, realm).await?)
            }
            "realm_linkifiers" | "realm_filters" => json!([]),
            "realm_playgrounds" => json!(realm_playgrounds::list(database, realm).await?),
            _ => continue,
        };
        state[kind] = value;
    }
    Ok(())
}
