use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, GenericClient};

use super::database::postgres_sql;
use crate::send_permissions::RECURSIVE_GROUP_IDS_SQL;

pub(super) const PATH: &str = "/json/self-hosted-billing";
pub(super) const REDIRECT_PATH: &str = "/self-hosted-billing/";
pub(super) const NOT_CONFIGURED_URL: &str = "/self-hosted-billing/not-configured/";
pub(super) const PERMISSION_ERROR: &str = "You do not have permission to manage plans and billing.";

pub(super) async fn may_manage(
    db: &impl GenericClient,
    user: i32,
    realm: i32,
) -> Result<bool, Error> {
    let groups = postgres_sql(RECURSIVE_GROUP_IDS_SQL);
    db.query_one(
        &format!(
            "SELECT EXISTS (
                SELECT 1
                FROM zulip.zerver_userprofile u
                JOIN zulip.zerver_realm r ON r.id = u.realm_id
                WHERE u.id = $1 AND r.id = $2 AND u.is_active AND u.role != 600
                    AND NOT r.deactivated
                    AND r.can_manage_billing_group_id IN ({groups})
            )"
        ),
        &[&user, &realm],
    )
    .await?
    .try_get(0)
}

pub(super) fn django_fallback(redirect: bool) -> Response {
    let target = if redirect {
        "@zulip_django_self_hosted_billing_redirect"
    } else {
        "@zulip_django_self_hosted_billing"
    };
    (StatusCode::NOT_IMPLEMENTED, [("x-accel-redirect", target)]).into_response()
}

#[cfg(test)]
mod tests {
    use tokio_postgres::NoTls;

    use super::*;

    #[tokio::test]
    #[ignore = "requires an empty PostgreSQL database"]
    async fn billing_permission_resolves_nested_groups_and_denies_guests() {
        let dsn = std::env::var("ZULIP_BILLING_TEST_DATABASE_URL").unwrap();
        let (mut client, connection) = tokio_postgres::connect(&dsn, NoTls).await.unwrap();
        let driver = tokio::spawn(connection);
        let tx = client.transaction().await.unwrap();
        tx.batch_execute(
            "CREATE SCHEMA zulip;
             CREATE TABLE zulip.zerver_userprofile
                 (id int, realm_id int, is_active bool, role smallint);
             CREATE TABLE zulip.zerver_realm
                 (id int, deactivated bool, can_manage_billing_group_id bigint);
             CREATE TABLE zulip.zerver_usergroupmembership
                 (user_profile_id int, user_group_id bigint);
             CREATE TABLE zulip.zerver_groupgroupmembership
                 (subgroup_id bigint, supergroup_id bigint);
             INSERT INTO zulip.zerver_realm VALUES (1, false, 10), (2, false, 20);
             INSERT INTO zulip.zerver_userprofile VALUES
                 (1, 1, true, 100), (2, 1, true, 400), (3, 1, true, 600),
                 (4, 1, false, 100), (5, 1, true, 100);
             INSERT INTO zulip.zerver_usergroupmembership VALUES
                 (1, 10), (2, 12), (3, 10), (4, 10);
             INSERT INTO zulip.zerver_groupgroupmembership VALUES (12, 11), (11, 10);",
        )
        .await
        .unwrap();
        for (user, realm, allowed) in [
            (1, 1, true),
            (2, 1, true),
            (3, 1, false),
            (4, 1, false),
            (5, 1, false),
            (1, 2, false),
        ] {
            assert_eq!(may_manage(&tx, user, realm).await.unwrap(), allowed);
        }
        tx.execute(
            "UPDATE zulip.zerver_realm SET deactivated = true WHERE id = 1",
            &[],
        )
        .await
        .unwrap();
        assert!(!may_manage(&tx, 1, 1).await.unwrap());
        tx.rollback().await.unwrap();
        drop(client);
        driver.await.unwrap().unwrap();
    }
}
