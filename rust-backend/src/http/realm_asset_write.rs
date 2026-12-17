use axum::{
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use tokio_postgres::{Error, Transaction};

use super::{
    api_key_write::CacheManifest,
    form::Form,
    realm_asset_upload,
    realm_assets::{Asset, Policy},
    realm_write::RealmWrite,
    user_settings_write::UserCache,
};

pub(super) const LOGO_FIELDS: &[&str] = &["client", "night"];

pub(super) struct Change {
    asset: Asset,
    image: Option<Bytes>,
}

pub(super) struct Prepared<'a> {
    pub transaction: Transaction<'a>,
    pub cache: UserCache,
    pub icon_url: Option<String>,
    pub images: Option<realm_asset_upload::Images>,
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
        Some(Self { asset, image: None })
    }

    pub fn upload(form: &Form, icon: bool, image: Bytes) -> Option<Self> {
        let mut change = Self::from_form(form, icon)?;
        change.image = Some(image);
        Some(change)
    }

    pub fn is_upload(&self) -> bool {
        self.image.is_some()
    }

    pub fn is_icon(&self) -> bool {
        matches!(self.asset, Asset::Icon)
    }

    pub fn activity_name(&self) -> &'static str {
        match (self.is_upload(), self.is_icon()) {
            (true, true) => "upload_icon",
            (true, false) => "upload_logo",
            (false, true) => "delete_icon_backend",
            (false, false) => "delete_logo_backend",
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
        let images = if let Some(image) = &self.image {
            if !self.is_icon()
                && tx
                    .query_one(
                        "SELECT plan_type=2 FROM zulip.zerver_realm WHERE id=$1",
                        &[&realm],
                    )
                    .await?
                    .try_get::<_, bool>(0)?
            {
                return Ok(None);
            }
            let Some(images) =
                realm_asset_upload::Images::render(realm, self.asset, image.clone()).await
            else {
                return Ok(None);
            };
            Some(images)
        } else {
            None
        };
        let (property, data, icon_url) = match self.asset {
            Asset::Icon => {
                let source = if self.is_upload() { "U" } else { "G" };
                let Some(row) = tx
                    .query_opt(
                        "UPDATE zulip.zerver_realm SET icon_source=$2,icon_version=icon_version+1
                     WHERE id=$1 AND icon_version<32767 RETURNING string_id,icon_version",
                        &[&realm, &source],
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
                        json!({"icon_source":source, "icon_version":version}),
                        Some(actor),
                    )
                    .await?;
                let url = if self.is_upload() {
                    policy.uploaded(realm, "icon", version)
                } else {
                    policy.default_icon(realm, subdomain)
                };
                (
                    "icon",
                    json!({"icon_source":source, "icon_url":url}),
                    Some(url),
                )
            }
            Asset::Logo { night } => {
                let source = if self.is_upload() { "U" } else { "D" };
                let sql = if night {
                    "UPDATE zulip.zerver_realm SET night_logo_source=$2,night_logo_version=night_logo_version+1
                      WHERE id=$1 AND night_logo_version<32767 RETURNING night_logo_version"
                } else {
                    "UPDATE zulip.zerver_realm SET logo_source=$2,logo_version=logo_version+1
                      WHERE id=$1 AND logo_version<32767 RETURNING logo_version"
                };
                let Some(row) = tx.query_opt(sql, &[&realm, &source]).await? else {
                    return Ok(None);
                };
                let version: i16 = row.try_get(0)?;
                write.audit_as(205, json!({}), Some(actor)).await?;
                let url = if self.is_upload() {
                    policy.uploaded(realm, if night { "night_logo" } else { "logo" }, version)
                } else {
                    policy.default_logo().to_owned()
                };
                if night {
                    (
                        "night_logo",
                        json!({"night_logo_source":source, "night_logo_url":url}),
                        None,
                    )
                } else {
                    ("logo", json!({"logo_source":source, "logo_url":url}), None)
                }
            }
        };
        Ok(Some(Prepared {
            transaction: write.transaction,
            cache,
            icon_url,
            images,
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
