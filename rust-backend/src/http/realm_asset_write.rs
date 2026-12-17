use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    api_key_write::CacheManifest,
    form::Form,
    realm_assets::{Asset, Policy},
    realm_write::RealmWrite,
    user_settings_write::UserCache,
};

pub(super) const LOGO_FIELDS: &[&str] = &["client", "night"];

pub(super) struct Change {
    asset: Asset,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub icon_url: Option<String>,
    pub event: Value,
    pub recipients: Vec<i32>,
}

impl Change {
    pub fn from_form(form: &Form, icon: bool) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let asset = if icon {
            Asset::Icon
        } else {
            Asset::Logo {
                night: form.json_bool("night").ok()??,
            }
        };
        Some(Self { asset })
    }

    pub fn is_icon(&self) -> bool {
        matches!(self.asset, Asset::Icon)
    }

    pub fn activity_name(&self) -> &'static str {
        if self.is_icon() {
            "delete_icon_backend"
        } else {
            "delete_logo_backend"
        }
    }

    pub async fn prepare<'tx>(
        &self,
        transaction: Transaction<'tx>,
        actor: i32,
        realm: i32,
        policy: &Policy,
        manifest: &CacheManifest,
    ) -> Result<Option<Prepared<'tx>>, Error> {
        let write = RealmWrite::lock(transaction, actor, realm).await?;
        if !write.is_administrator() {
            return Ok(None);
        }
        let tx = &write.transaction;
        let Some((cache, recipients)) = manifest.realm_profiles(tx, realm).await? else {
            return Ok(None);
        };
        let (property, data, icon_url) = match self.asset {
            Asset::Icon => {
                let Some(row) = tx
                    .query_opt(
                        "UPDATE zulip.zerver_realm SET icon_source='G',icon_version=icon_version+1
                     WHERE id=$1 AND icon_version<32767 RETURNING string_id,icon_version",
                        &[&realm],
                    )
                    .await?
                else {
                    return Ok(None);
                };
                let subdomain: &str = row.try_get(0)?;
                let version: i16 = row.try_get(1)?;
                write
                    .audit_as(
                        208,
                        json!({"icon_source":"G", "icon_version":version}),
                        Some(actor),
                    )
                    .await?;
                let url = policy.default_icon(realm, subdomain);
                (
                    "icon",
                    json!({"icon_source":"G", "icon_url":url}),
                    Some(url),
                )
            }
            Asset::Logo { night } => {
                let sql = if night {
                    "UPDATE zulip.zerver_realm SET night_logo_source='D',night_logo_version=night_logo_version+1
                      WHERE id=$1 AND night_logo_version<32767"
                } else {
                    "UPDATE zulip.zerver_realm SET logo_source='D',logo_version=logo_version+1
                      WHERE id=$1 AND logo_version<32767"
                };
                if tx.execute(sql, &[&realm]).await? != 1 {
                    return Ok(None);
                }
                write.audit_as(205, json!({}), Some(actor)).await?;
                let url = policy.default_logo();
                if night {
                    (
                        "night_logo",
                        json!({"night_logo_source":"D", "night_logo_url":url}),
                        None,
                    )
                } else {
                    ("logo", json!({"logo_source":"D", "logo_url":url}), None)
                }
            }
        };
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache,
            icon_url,
            event: json!({"type":"realm", "op":"update_dict", "property":property, "data":data}),
            recipients,
        }))
    }
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let target = if browser {
        "@zulip_django_realm_asset_write_web"
    } else {
        "@zulip_django_realm_asset_write_api"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}
