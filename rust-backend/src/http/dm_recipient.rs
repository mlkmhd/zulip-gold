use tokio_postgres::{Error, Transaction};

use super::database::postgres_sql;
use crate::direct_message_group::{
    FIND_GROUP_SQL, INITIALIZE_GROUP_SQL, INSERT_GROUP_SQL, member_hash,
};

const DIRECT_MESSAGE_GROUP: i16 = 3;
const DEFAULT_SUBSCRIPTION_COLOR: &str = "#c2c2c2";

pub(super) async fn find_group_recipient(
    transaction: &Transaction<'_>,
    members: &[i32],
) -> Result<Option<i32>, Error> {
    let hash = member_hash(members);
    let count = i32::try_from(members.len()).expect("form limits bound the member count");
    match transaction
        .query_opt(&postgres_sql(FIND_GROUP_SQL), &[&hash, &count])
        .await?
    {
        Some(row) => row.try_get(1),
        None => Ok(None),
    }
}

pub(super) async fn group_recipient(
    transaction: &Transaction<'_>,
    members: &[i32],
) -> Result<Option<i32>, Error> {
    let hash = member_hash(members);
    let count = i32::try_from(members.len()).expect("form limits bound the member count");
    let find_group = postgres_sql(FIND_GROUP_SQL);
    let recipient_id: Option<i32> =
        if let Some(group) = transaction.query_opt(&find_group, &[&hash, &count]).await? {
            group.try_get(1)?
        } else if let Some(inserted) = transaction
            .query_opt(&postgres_sql(INSERT_GROUP_SQL), &[&hash, &count])
            .await?
        {
            let group_id: i64 = inserted.try_get(0)?;
            transaction
                .query_one(
                    &postgres_sql(INITIALIZE_GROUP_SQL),
                    &[
                        &group_id,
                        &DIRECT_MESSAGE_GROUP,
                        &DEFAULT_SUBSCRIPTION_COLOR,
                        &members,
                    ],
                )
                .await?
                .try_get(0)?
        } else {
            // Read the winner in a new READ COMMITTED snapshot.
            transaction
                .query_one(&find_group, &[&hash, &count])
                .await?
                .try_get(1)?
        };
    Ok(recipient_id)
}
