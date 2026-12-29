use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use serde::Deserialize;

use super::{Result, run_sql, s3, table_export, upgrade_emoji::Location};

const PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0508_realmuserdefault_receives_typing_notifications_and_more'
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name <> '0517_resort_edit_history'
    AND (name = '0001_squashed_0569'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0509' AND '0575'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
)";

#[derive(Deserialize)]
struct Emoji {
    id: i64,
    realm_id: i32,
    file_name: Option<String>,
    author_id: Option<i32>,
    owner_id: Option<i32>,
}

fn repair_bucket(database: &str, bucket: &str) -> Result<Vec<u8>> {
    let query = format!(
        r"SELECT {PENDING} AS repair_pending \gset
          \if :repair_pending
          SELECT row_to_json(emoji) FROM (
              SELECT emoji.id, emoji.realm_id, emoji.file_name, emoji.author_id, owner.id AS owner_id
              FROM zulip.zerver_realmemoji AS emoji
              LEFT JOIN LATERAL (
                  SELECT account.id FROM zulip.zerver_userprofile AS account
                  WHERE account.realm_id = emoji.realm_id AND account.role = 100
                  AND account.is_active AND NOT account.is_bot ORDER BY account.id LIMIT 1
              ) AS owner ON true
              ORDER BY emoji.realm_id, emoji.id
          ) AS emoji;
          \endif"
    );
    let entries = table_export::read_query(database.into(), query.as_bytes(), &[], |reader| {
        reader
            .lines()
            .map(|line| Ok(serde_json::from_str::<Emoji>(&line?)?))
            .collect::<Result<Vec<_>>>()
    })?;
    let mut updates = Vec::new();
    if entries.is_empty() {
        return Ok(updates);
    }
    if let Some(emoji) = entries.iter().find(|emoji| emoji.owner_id.is_none()) {
        return Err(format!(
            "Cannot repair emoji in realm {} without an active owner",
            emoji.realm_id
        )
        .into());
    }

    let bucket = s3::Bucket::from_environment(bucket)?;
    let mut processed = BTreeSet::new();
    for emoji in entries {
        let Some(file_name) = emoji.file_name else {
            continue;
        };
        let author = emoji.author_id.or(emoji.owner_id).expect("realm owner");
        if !file_name.is_empty() && processed.insert((emoji.realm_id, file_name.clone())) {
            let path = format!("{}/emoji/images/{file_name}", emoji.realm_id);
            bucket.fill_legacy_emoji_metadata(&path, emoji.realm_id, author)?;
        }
        if emoji.author_id.is_none() {
            writeln!(updates, "{}\t{author}", emoji.id)?;
        }
    }
    Ok(updates)
}

pub(super) fn migrate(database: &str, location: &Location<'_>) -> Result<()> {
    let updates = match location {
        Location::Local(_) => Vec::new(),
        Location::S3(bucket) => repair_bucket(database, bucket)?,
    };
    let start = b"LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;
        CREATE TEMP TABLE legacy_emoji_authors (id bigint PRIMARY KEY, author_id integer NOT NULL) ON COMMIT DROP;
        COPY pg_temp.legacy_emoji_authors FROM STDIN;
";
    // The local backend has no S3 metadata to repair, so only its ledger changes.
    run_sql(
        database,
        &[
            start,
            &updates,
            format!(
                r"\.
SELECT {PENDING} AS repair_pending \gset
\if :repair_pending
UPDATE zulip.zerver_realmemoji AS emoji SET author_id = legacy.author_id
FROM pg_temp.legacy_emoji_authors AS legacy WHERE emoji.id = legacy.id AND emoji.author_id IS NULL;
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0509_fix_emoji_metadata', clock_timestamp());
\endif
"
            )
            .as_bytes(),
        ],
    )
}
