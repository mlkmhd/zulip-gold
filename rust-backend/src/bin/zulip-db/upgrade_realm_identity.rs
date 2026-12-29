use std::io::{BufRead, Write};

use rand::distr::{Alphanumeric, SampleString};

use super::{Result, run_sql, table_export};

const PENDING: &str = "EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0478_realm_enable_guest_user_indicator'
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name <> '0517_resort_edit_history'
    AND (name IN ('0001_squashed_0569', '0501_mark_introduce_zulip_view_modals_as_read')
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0480' AND '0500'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0502' AND '0575'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0577' AND '0621'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0638'
         OR substring(name FROM '^[0-9]{4}') BETWEEN '0640' AND '0822')
)";

pub(super) fn migrate(database: &str) -> Result<()> {
    let query = format!(
        r"SELECT {PENDING} AS identity_pending \gset
          \if :identity_pending
          SELECT 'pending';
          SELECT id FROM zulip.zerver_realm WHERE id > 0 ORDER BY id;
          \endif
"
    );
    let credentials = table_export::read_query(database.into(), query.as_bytes(), &[], |reader| {
        let mut lines = reader.lines();
        let Some(marker) = lines.next().transpose()? else {
            return Ok(None);
        };
        if marker != "pending" {
            return Err("Invalid legacy organization identity query result".into());
        }
        let mut credentials = Vec::new();
        let mut rng = rand::rng();
        for line in lines {
            let id: i32 = line?.parse()?;
            let token = Alphanumeric.sample_string(&mut rng, 32);
            writeln!(credentials, "{id}\tzuliprealm_{token}")?;
        }
        Ok(Some(credentials))
    })?;
    let Some(credentials) = credentials else {
        return Ok(());
    };
    let commit = format!(
        r"\.
SELECT {PENDING} AS identity_pending \gset
\if :identity_pending
DO $identity$
BEGIN
    IF NOT EXISTS (
        SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND name = '0479_realm_uuid_realm_uuid_owner_secret'
    ) THEN
        ALTER TABLE zulip.zerver_realm ADD COLUMN uuid uuid UNIQUE, ADD COLUMN uuid_owner_secret text;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', '0479_realm_uuid_realm_uuid_owner_secret', clock_timestamp());
    END IF;
    UPDATE zulip.zerver_realm AS realm
    SET uuid = gen_random_uuid(), uuid_owner_secret = credentials.owner_secret
    FROM pg_temp.legacy_realm_credentials AS credentials
    WHERE realm.id = credentials.id AND realm.uuid IS NULL;
    IF EXISTS (SELECT FROM zulip.zerver_realm WHERE uuid IS NULL OR uuid_owner_secret IS NULL) THEN
        RAISE EXCEPTION 'Missing organization identity after zerver migration 0480';
    END IF;
    INSERT INTO zulip.django_migrations (app, name, applied)
    VALUES ('zerver', '0480_realm_backfill_uuid_and_secret', clock_timestamp());
    SET CONSTRAINTS ALL IMMEDIATE;
    SET CONSTRAINTS ALL DEFERRED;
END
$identity$;
\endif
"
    );
    run_sql(
        database,
        &[
            b"LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;
              CREATE TEMP TABLE legacy_realm_credentials (id integer PRIMARY KEY, owner_secret text NOT NULL) ON COMMIT DROP;
              COPY pg_temp.legacy_realm_credentials FROM STDIN;
",
            &credentials,
            commit.as_bytes(),
        ],
    )
}
