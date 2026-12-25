use tokio_postgres::{Error, Transaction};

use crate::http::visible_target::event_viewers;

use super::group_write::active_recipients;

pub(super) async fn profile_audiences(
    tx: &Transaction<'_>,
    realm: i32,
    user: i32,
    public_profiles: bool,
) -> Result<Option<(Vec<i32>, Vec<i32>)>, Error> {
    if public_profiles {
        let active = active_recipients(tx, realm).await?;
        return Ok(Some((active.clone(), active)));
    }
    let mut viewers = event_viewers(tx, realm, user, false).await?;
    // Django includes the target in profile updates even when inactive.
    if let Err(position) = viewers.binary_search(&user) {
        viewers.insert(position, user);
    }
    let profiles = tx
        .query(
            "SELECT id, realm_id, is_active FROM zulip.zerver_userprofile
             WHERE id = ANY($1) ORDER BY id",
            &[&viewers],
        )
        .await?;
    let mut active = Vec::new();
    for profile in profiles {
        if profile.try_get::<_, i32>("realm_id")? != realm {
            return Ok(None);
        }
        if profile.try_get("is_active")? {
            active.push(profile.try_get("id")?);
        }
    }
    Ok(Some((active, viewers)))
}
