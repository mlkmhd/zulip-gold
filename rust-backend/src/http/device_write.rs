use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Transaction};

use super::form::Form;

pub(super) const REGISTER_PATH: &str = "/api/v1/register_client_device";
pub(super) const REMOVE_PATH: &str = "/api/v1/remove_client_device";
pub(super) const REGISTER_WEB_PATH: &str = "/json/register_client_device";
pub(super) const REMOVE_WEB_PATH: &str = "/json/remove_client_device";

#[derive(Clone, Copy)]
pub(super) enum Change {
    Register,
    Remove(i64),
}

impl Change {
    pub fn from_form(path: &str, form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        match path {
            REGISTER_PATH | REGISTER_WEB_PATH => Some(Self::Register),
            REMOVE_PATH | REMOVE_WEB_PATH => Some(Self::Remove(
                serde_json::from_str(form.value("device_id")?).ok()?,
            )),
            _ => None,
        }
    }

    pub fn activity_name(self) -> &'static str {
        match self {
            Self::Register => "register_device",
            Self::Remove(_) => "remove_device",
        }
    }

    pub fn event_operation(self) -> &'static str {
        match self {
            Self::Register => "add",
            Self::Remove(_) => "remove",
        }
    }

    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Register => &["client"],
            Self::Remove(_) => &["client", "device_id"],
        }
    }

    pub async fn apply(self, tx: &Transaction<'_>, actor: i32) -> Result<Option<i64>, Error> {
        match self {
            Self::Register => tx
                .query_one(
                    "INSERT INTO zulip.zerver_device(user_id) VALUES ($1) RETURNING id",
                    &[&actor],
                )
                .await?
                .try_get(0)
                .map(Some),
            Self::Remove(id) => {
                let deleted = tx
                    .execute(
                        "DELETE FROM zulip.zerver_device WHERE id=$1 AND user_id=$2",
                        &[&id, &actor],
                    )
                    .await?;
                Ok((deleted == 1).then_some(id))
            }
        }
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_device_write_web"
    } else {
        "@zulip_django_device_write"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
