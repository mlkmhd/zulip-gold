#!/usr/bin/env bash
# Exercise the Rust CLI against a disposable PostgreSQL cluster as a non-root user.
set -euo pipefail

zulip_db=$(realpath "${1:?Pass the path to the zulip-db executable}")
if ! command -v initdb >/dev/null; then
    PATH="$(pg_config --bindir):$PATH"
    export PATH
fi
unset PGSERVICE PGSERVICEFILE PGHOSTADDR PGDATABASE PGPASSWORD PGPASSFILE PGOPTIONS PGSSLMODE

scratch=$(mktemp -d)
cleanup() {
    pg_ctl -D "$scratch/data" -m fast -w stop >/dev/null 2>&1 || true
    rm -rf -- "$scratch"
}
trap cleanup EXIT

initdb -D "$scratch/data" -U postgres -A trust >/dev/null
pg_ctl -D "$scratch/data" -o "-c listen_addresses= -k $scratch" -w start >/dev/null
export PGHOST=$scratch PGUSER=postgres PGPORT=5432
for database in source restored conflict export_fixture subscriber_counts; do
    createdb "$database"
done

psql -X -v ON_ERROR_STOP=1 -d subscriber_counts <<'SQL'
CREATE SCHEMA zulip;
CREATE TABLE zulip.zerver_realm (id integer PRIMARY KEY, string_id text UNIQUE);
CREATE TABLE zulip.zerver_stream (id integer PRIMARY KEY, realm_id integer, subscriber_count integer);
CREATE TABLE zulip.zerver_recipient (id integer PRIMARY KEY, type integer, type_id integer);
CREATE TABLE zulip.zerver_subscription (recipient_id integer, user_profile_id integer, active boolean, is_user_active boolean);
CREATE TABLE zulip.zerver_realmauditlog (
    realm_id integer, event_type integer, event_time timestamptz, modified_user_id integer, modified_stream_id integer
);
INSERT INTO zulip.zerver_realm VALUES (1, ''), (2, 'other'), (3, '2');
INSERT INTO zulip.zerver_stream VALUES (10, 1, 90), (11, 1, 91), (12, 1, 92), (13, 2, 93);
INSERT INTO zulip.zerver_recipient VALUES (20, 2, 10), (21, 2, 11), (22, 2, 12), (23, 2, 13), (24, 1, 10);
INSERT INTO zulip.zerver_subscription VALUES
    (20, 7, true, true), (20, 8, true, false), (20, 9, false, true), (21, 10, true, true),
    (23, 11, true, true), (23, 12, true, true), (24, 13, true, true);
INSERT INTO zulip.zerver_realmauditlog VALUES
    (1, 301, now() - interval '1 hour', NULL, 10), (1, 102, now() - interval '1 hour', 10, NULL),
    (1, 303, now() - interval '10 hours', NULL, 12), (2, 302, now() - interval '1 hour', NULL, 13);
SQL
PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts --since=3 --realm=
psql -XAt -v ON_ERROR_STOP=1 -d subscriber_counts -c \
    'SELECT subscriber_count FROM zulip.zerver_stream ORDER BY id' | diff -u <(printf '%s\n' 1 1 92 93) -
PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts --realm other
psql -XAt -v ON_ERROR_STOP=1 -d subscriber_counts -c \
    'SELECT subscriber_count FROM zulip.zerver_stream ORDER BY id' | diff -u <(printf '%s\n' 1 1 92 2) -
psql -X -v ON_ERROR_STOP=1 -d subscriber_counts -c 'UPDATE zulip.zerver_stream SET subscriber_count = 93 WHERE id = 13'
PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts -r 2
psql -XAt -v ON_ERROR_STOP=1 -d subscriber_counts -c \
    'SELECT subscriber_count FROM zulip.zerver_stream ORDER BY id' | diff -u <(printf '%s\n' 1 1 92 2) -
PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts
PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts --realm 1
psql -XAt -v ON_ERROR_STOP=1 -d subscriber_counts -c \
    'SELECT subscriber_count FROM zulip.zerver_stream ORDER BY id' | diff -u <(printf '%s\n' 1 1 0 2) -
if PGDATABASE=subscriber_counts "$zulip_db" update-subscriber-counts --realm missing; then
    echo 'Expected an unknown organization to be rejected' >&2
    exit 1
fi

psql -X -v ON_ERROR_STOP=1 -d export_fixture <<'SQL'
CREATE SCHEMA zulip;
CREATE TABLE zulip.zerver_realm (id integer PRIMARY KEY, string_id text UNIQUE);
CREATE TABLE zulip.zerver_userprofile (
    id integer PRIMARY KEY, realm_id integer, email text, is_mirror_dummy boolean,
    email_address_visibility integer
);
CREATE TABLE zulip.zerver_recipient (id integer PRIMARY KEY, type integer, type_id integer);
CREATE TABLE zulip.zerver_stream (id integer PRIMARY KEY, realm_id integer, invite_only boolean);
CREATE TABLE zulip.zerver_message (
    id integer PRIMARY KEY, sender_id integer, recipient_id integer, realm_id integer,
    type integer, subject text, content text, rendered_content text, rendered_content_version integer,
    date_sent timestamptz, sending_client_id integer, last_edit_time timestamptz, edit_history text,
    has_attachment boolean, has_image boolean, has_link boolean, is_channel_message boolean,
    search_tsvector tsvector
);
CREATE TABLE zulip.zerver_usermessage (id integer PRIMARY KEY, user_profile_id integer, message_id integer, flags integer);
CREATE TABLE zulip.zerver_attachment (
    id bigint PRIMARY KEY, file_name text, path_id text UNIQUE, owner_id integer, realm_id integer,
    create_time timestamptz, size integer, content_type text, is_realm_public boolean, is_web_public boolean
);
CREATE TABLE zulip.zerver_attachment_messages (attachment_id bigint, message_id integer);
CREATE TABLE zulip.zerver_client (id integer PRIMARY KEY, name text);
CREATE TABLE zulip.zerver_reaction (
    id bigint PRIMARY KEY, user_profile_id integer, emoji_name text, reaction_type text,
    emoji_code text, message_id integer
);
CREATE TABLE zulip.zerver_submessage (
    id bigint PRIMARY KEY, sender_id integer, msg_type text, content text, message_id integer
);
CREATE TABLE zulip.analytics_realmcount (
    id bigint PRIMARY KEY, realm_id integer, property text, subgroup text,
    end_time timestamptz, value bigint
);
CREATE TABLE zulip.analytics_streamcount (LIKE zulip.analytics_realmcount, stream_id bigint);
CREATE TABLE zulip.analytics_usercount (LIKE zulip.analytics_realmcount, user_id integer);

INSERT INTO zulip.zerver_realm VALUES (1, 'fixture'), (2, 'other'), (3, 'empty');
INSERT INTO zulip.zerver_userprofile VALUES
    (1, 1, 'human@example.test', false, 1),
    (2, 1, 'hidden@example.test', false, 4),
    (3, 1, 'mirror@example.test', true, 1),
    (4, 2, 'other@example.test', false, 1),
    (5, 2, 'welcome-bot@zulip.com', false, 1);
INSERT INTO zulip.zerver_stream VALUES (1, 1, false), (2, 1, true), (3, 2, false);
INSERT INTO zulip.zerver_recipient VALUES (1, 2, 1), (2, 2, 2), (3, 2, 3), (4, 1, 1);
INSERT INTO zulip.zerver_message
SELECT id, 1, 1, 1, 1, 'topic', E'Unicode α\t tab\n line', NULL, NULL,
       '2020-01-01 01:00:00.123456+01', 1, NULL, NULL, false, false, false, true, 'topic'
FROM generate_series(1, 1006) AS id;
UPDATE zulip.zerver_message SET sender_id = 5 WHERE id = 1001;
UPDATE zulip.zerver_message SET recipient_id = 2 WHERE id = 1002;
UPDATE zulip.zerver_message SET recipient_id = 4 WHERE id = 1003;
UPDATE zulip.zerver_message SET recipient_id = 3 WHERE id = 1004;
UPDATE zulip.zerver_message SET sender_id = 4 WHERE id = 1005;
UPDATE zulip.zerver_message SET realm_id = 2 WHERE id = 1006;
UPDATE zulip.zerver_message SET sending_client_id = 2 WHERE id = 1001;
UPDATE zulip.zerver_message SET sending_client_id = 3 WHERE id > 1001;
INSERT INTO zulip.zerver_usermessage VALUES
    (10, 1, 1000, 3), (11, 1, 1, 4), (12, 2, 1, 8), (13, 3, 1, 16), (14, 4, 1, 32),
    (15, 1, 1002, 64);
INSERT INTO zulip.zerver_attachment VALUES
    (1, 'file.bin', '1/shared/file.bin', 1, 1, '2020-01-02 00:00:00.123456+00', 2, 'application/octet-stream', NULL, false),
    (2, 'private.bin', '1/private.bin', 1, 1, '2020-01-02 00:00:00+00', 2, NULL, false, false),
    (3, 'foreign.bin', '2/foreign.bin', 4, 2, '2020-01-02 00:00:00+00', 2, NULL, true, false);
INSERT INTO zulip.zerver_attachment_messages VALUES (1, 1002), (1, 1001), (1, 1), (2, 1002), (3, 1);
INSERT INTO zulip.zerver_client VALUES (1, 'website'), (2, 'reference client'), (3, 'private client');
INSERT INTO zulip.zerver_reaction VALUES
    (5, 1, 'smile', 'unicode_emoji', '1f604', 1001),
    (3, 2, 'thumbs_up', 'unicode_emoji', '1f44d', 1),
    (9, 1, 'smile', 'unicode_emoji', '1f604', 1003);
INSERT INTO zulip.zerver_submessage VALUES
    (3, 1, 'widget', '{"item":"α"}', 1),
    (2, 5, 'widget', '{"item":"β"}', 1001),
    (5, 1, 'widget', 'private content', 1002);
INSERT INTO zulip.analytics_realmcount VALUES
    (2, 1, 'messages_sent:day', 'human', '2020-01-02 00:00:00+00', 4294967296),
    (1, 1, 'messages_sent:day', NULL, '2020-01-01 01:00:00.123456+01', 12),
    (3, 2, 'messages_sent:day', NULL, '2020-01-01 00:00:00+00', 99);
INSERT INTO zulip.analytics_streamcount VALUES
    (1, 1, 'messages_sent:day', NULL, '2020-01-01 00:00:00+00', 2, 2),
    (2, 2, 'messages_sent:day', NULL, '2020-01-01 00:00:00+00', 99, 3);
INSERT INTO zulip.analytics_usercount VALUES
    (1, 1, 'messages_sent:day', 'bot', '2020-01-01 00:00:00+00', 1, 2),
    (2, 2, 'messages_sent:day', NULL, '2020-01-01 00:00:00+00', 99, 4);
SQL

PGDATABASE=export_fixture PGOPTIONS='-c TimeZone=Pacific/Auckland' \
    "$zulip_db" export-realm-analytics fixture "$scratch/analytics.json"
test "$(stat -c %a "$scratch/analytics.json")" = 600
analytics_result=$(
    psql -XAt -v ON_ERROR_STOP=1 -d export_fixture \
        -v analytics="$scratch/analytics.json" <<'SQL'
SELECT pg_read_file(:'analytics')::jsonb = '{
    "analytics_realmcount":[
        {"id":1,"realm":1,"property":"messages_sent:day","subgroup":null,"end_time":1577836800.123456,"value":12},
        {"id":2,"realm":1,"property":"messages_sent:day","subgroup":"human","end_time":1577923200,"value":4294967296}
    ],
    "analytics_streamcount":[
        {"id":1,"realm":1,"stream":2,"property":"messages_sent:day","subgroup":null,"end_time":1577836800,"value":2}
    ],
    "analytics_usercount":[
        {"id":1,"realm":1,"user":2,"property":"messages_sent:day","subgroup":"bot","end_time":1577836800,"value":1}
    ]
}'::jsonb;
SQL
)
test "$analytics_result" = t
PGDATABASE=export_fixture "$zulip_db" export-realm-analytics empty "$scratch/empty-analytics.json"
test "$(cat "$scratch/empty-analytics.json")" = '{"analytics_realmcount":[],"analytics_streamcount":[],"analytics_usercount":[]}'
if PGDATABASE=export_fixture "$zulip_db" export-realm-analytics "missing' OR true --" "$scratch/missing-analytics.json"; then
    echo "Expected analytics export to reject a missing realm" >&2
    exit 1
fi
test ! -e "$scratch/missing-analytics.json"
if PGDATABASE=export_fixture "$zulip_db" export-realm-analytics fixture "$scratch/analytics.json"; then
    echo "Expected the existing analytics export to be preserved" >&2
    exit 1
fi

PGDATABASE=export_fixture "$zulip_db" export-public-messages fixture "$scratch/public"
test "$(stat -c %a "$scratch/public")" = 700
test "$(stat -c %a "$scratch/public/messages-000001.json")" = 600
test "$(find "$scratch/public" -type f | wc -l)" = 2
public_result=$(
    psql -XAt -v ON_ERROR_STOP=1 -d export_fixture \
        -v first="$scratch/public/messages-000001.json" -v second="$scratch/public/messages-000002.json" <<'SQL'
WITH files AS (
    SELECT pg_read_file(:'first')::jsonb AS first, pg_read_file(:'second')::jsonb AS second
)
SELECT jsonb_array_length(first->'zerver_message') = 1000
    AND first #>> '{zerver_message,0,id}' = '1'
    AND first #>> '{zerver_message,999,id}' = '1000'
    AND first #>> '{zerver_message,0,content}' = E'Unicode α\t tab\n line'
    AND first #>> '{zerver_message,0,date_sent}' = '1577836800.123456'
    AND first #>> '{zerver_message,0,search_tsvector}' = '''topic'''
    AND first->'zerver_usermessage' =
        '[{"id":10,"user_profile":1,"flags_mask":3,"message":1000},
          {"id":11,"user_profile":1,"flags_mask":4,"message":1}]'
    AND jsonb_array_length(second->'zerver_message') = 1
    AND second #>> '{zerver_message,0,id}' = '1001'
    AND second #>> '{zerver_message,0,sender}' = '5'
    AND second->'zerver_usermessage' = '[]'
FROM files;
SQL
)
test "$public_result" = t
PGDATABASE=export_fixture "$zulip_db" export-public-messages empty "$scratch/empty"
test -z "$(ls -A "$scratch/empty")"
if PGDATABASE=export_fixture "$zulip_db" export-public-messages "missing' OR true --" "$scratch/missing"; then
    echo "Expected a missing realm to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/missing"
if PGDATABASE=export_fixture "$zulip_db" export-public-messages fixture "$scratch/public"; then
    echo "Expected the existing message export to be preserved" >&2
    exit 1
fi

mkdir -p "$scratch/files/1/shared"
printf '\000\377' >"$scratch/files/1/shared/file.bin"
touch -d @1577836800.123456 "$scratch/files/1/shared/file.bin"
PGDATABASE=export_fixture "$zulip_db" export-public-content fixture "$scratch/files" "$scratch/content"
diff "$scratch/public/messages-000001.json" "$scratch/content/messages-000001.json"
diff "$scratch/public/messages-000002.json" "$scratch/content/messages-000002.json"
cmp "$scratch/files/1/shared/file.bin" "$scratch/content/uploads/1/shared/file.bin"
test "$(TZ=UTC stat -c '%y %a' "$scratch/content/uploads/1/shared/file.bin")" = '2020-01-01 00:00:00.123456000 +0000 600'
test "$(find "$scratch/content/uploads" -type f | wc -l)" = 2
uploads_result=$(
    psql -XAt -v ON_ERROR_STOP=1 -d export_fixture \
        -v attachments="$scratch/content/attachment.json" -v records="$scratch/content/uploads/records.json" <<'SQL'
SELECT pg_read_file(:'attachments')::jsonb = '{"zerver_attachment":[{
    "id":1,"file_name":"file.bin","path_id":"1/shared/file.bin","owner":1,"realm":1,
    "create_time":1577923200.123456,"size":2,"content_type":"application/octet-stream",
    "is_realm_public":null,"is_web_public":false,"messages":[1,1001],"scheduled_messages":[]
}]}'::jsonb
    AND pg_read_file(:'records')::jsonb = '[{
        "realm_id":1,"user_profile_id":1,"s3_path":"1/shared/file.bin","path":"1/shared/file.bin",
        "size":2,"last_modified":1577836800.123456,"content_type":null
    }]'::jsonb;
SQL
)
test "$uploads_result" = t
metadata_result=$(
    psql -XAt -v ON_ERROR_STOP=1 -d export_fixture \
        -v metadata="$scratch/content/message-metadata.json" <<'SQL'
SELECT pg_read_file(:'metadata')::jsonb = '{
    "zerver_client":[{"id":1,"name":"website"},{"id":2,"name":"reference client"}],
    "zerver_reaction":[
        {"id":3,"user_profile":2,"emoji_name":"thumbs_up","reaction_type":"unicode_emoji","emoji_code":"1f44d","message":1},
        {"id":5,"user_profile":1,"emoji_name":"smile","reaction_type":"unicode_emoji","emoji_code":"1f604","message":1001}
    ],
    "zerver_submessage":[
        {"id":2,"sender":5,"msg_type":"widget","content":"{\"item\":\"β\"}","message":1001},
        {"id":3,"sender":1,"msg_type":"widget","content":"{\"item\":\"α\"}","message":1}
    ]
}'::jsonb;
SQL
)
test "$metadata_result" = t
test "$(stat -c %a "$scratch/content/message-metadata.json")" = 600
PGDATABASE=export_fixture "$zulip_db" export-public-content empty "$scratch/files" "$scratch/empty-content"
test "$(cat "$scratch/empty-content/attachment.json")" = '{"zerver_attachment":[]}'
test "$(cat "$scratch/empty-content/uploads/records.json")" = '[]'
test "$(cat "$scratch/empty-content/message-metadata.json")" = '{"zerver_client":[],"zerver_reaction":[],"zerver_submessage":[]}'

mv "$scratch/files/1/shared" "$scratch/outside"
if PGDATABASE=export_fixture "$zulip_db" export-public-content fixture "$scratch/files" "$scratch/missing-file"; then
    echo "Expected the missing upload to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/missing-file"
ln -s "$scratch/outside" "$scratch/files/1/shared"
if PGDATABASE=export_fixture "$zulip_db" export-public-content fixture "$scratch/files" "$scratch/linked-file"; then
    echo "Expected the symlinked upload directory to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/linked-file"
psql -X -v ON_ERROR_STOP=1 -d export_fixture <<'SQL'
UPDATE zulip.zerver_attachment SET path_id = '../outside/file.bin' WHERE id = 1;
SQL
if PGDATABASE=export_fixture "$zulip_db" export-public-content fixture "$scratch/files" "$scratch/escaped-file"; then
    echo "Expected the escaping upload path to be rejected" >&2
    exit 1
fi
test ! -e "$scratch/escaped-file"

psql -X -v ON_ERROR_STOP=1 -d source <<'SQL'
CREATE SCHEMA zulip;
CREATE TABLE zulip.django_migrations (
    id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
    app varchar(255) NOT NULL,
    name varchar(255) NOT NULL,
    applied timestamptz NOT NULL
);
CREATE TABLE zulip.zerver_realm (id bigint PRIMARY KEY);
CREATE TABLE zulip.zerver_realmuserdefault (
    id bigint PRIMARY KEY, fluid_layout_width boolean NOT NULL
);
CREATE TABLE zulip.zerver_userprofile (
    id bigint PRIMARY KEY, realm_id bigint NOT NULL, fluid_layout_width boolean NOT NULL,
    is_mirror_dummy boolean NOT NULL, is_active boolean NOT NULL, is_deleted boolean NOT NULL
);
CREATE TABLE zulip.zerver_stream (id bigint PRIMARY KEY);
CREATE TABLE zulip.zerver_preregistrationuser (
    external_auth_id varchar(255), external_auth_method_name varchar(100)
);
CREATE TABLE zulip.zerver_realmauditlog (
    realm_id bigint NOT NULL, modified_user_id bigint NOT NULL, event_type smallint NOT NULL
);
INSERT INTO zulip.zerver_realm VALUES (1);
INSERT INTO zulip.zerver_realmuserdefault VALUES (1, false);
INSERT INTO zulip.zerver_userprofile VALUES
    (1, 1, false, true, false, false),
    (2, 1, false, true, true, false);
INSERT INTO zulip.zerver_realmauditlog VALUES (1, 1, 106), (1, 2, 107);
INSERT INTO zulip.zerver_preregistrationuser VALUES ('external-id', 'auth-method');
INSERT INTO zulip.zerver_stream VALUES (1);
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES
    ('zerver', '0801_realmexport_backfill_export_from_prior_server_status', now()),
    ('zerver', '0812_delete_inaccessible_user_topics', now());
SQL

archive="$scratch/database.dump"
PGDATABASE=source "$zulip_db" backup "$archive"
test "$(stat -c %a "$archive")" = 600
if PGDATABASE=source "$zulip_db" backup "$archive"; then
    echo "Backup unexpectedly replaced an existing archive" >&2
    exit 1
fi
PGDATABASE=restored "$zulip_db" restore "$archive"
test "$(psql -XAt -d restored -c 'SELECT id FROM zulip.zerver_realm')" = 1

psql -X -v ON_ERROR_STOP=1 -d source <<'SQL' >/dev/null
CREATE ROLE fixture_backup_source_reader;
GRANT SELECT ON zulip.zerver_realm TO fixture_backup_source_reader;
SQL
PGDATABASE=source "$zulip_db" backup-stdout >"$scratch/with-source-grants.dump"
psql -X -v ON_ERROR_STOP=1 -d source <<'SQL' >/dev/null
REVOKE SELECT ON zulip.zerver_realm FROM fixture_backup_source_reader;
DROP ROLE fixture_backup_source_reader;
SQL
createdb clean_restore
PGDATABASE=clean_restore "$zulip_db" restore-empty "$scratch/with-source-grants.dump"
test "$(psql -XAt -d clean_restore -c 'SELECT id FROM zulip.zerver_realm')" = 1
if PGDATABASE=clean_restore "$zulip_db" restore-empty "$archive"; then
    echo "Restore into an empty database unexpectedly accepted an initialized database" >&2
    exit 1
fi
dropdb clean_restore

PGDATABASE=restored "$zulip_db" upgrade &
first_pid=$!
PGDATABASE=restored "$zulip_db" upgrade &
second_pid=$!
wait "$first_pid"
wait "$second_pid"
psql -X -v ON_ERROR_STOP=1 -d restored <<'SQL'
INSERT INTO zulip.zerver_realm (id) VALUES (2);
INSERT INTO zulip.zerver_userprofile
    (id, realm_id, fluid_layout_width, is_mirror_dummy, is_active, is_deleted,
     web_ui_version, web_calendar, web_font)
VALUES (3, 1, true, false, true, false, '', 'auto', 'auto');
SQL
test "$(psql -XAt -d restored -c 'SELECT is_deleted FROM zulip.zerver_userprofile WHERE id < 3 ORDER BY id')" = $'t\nf'
test "$(psql -XAt -d restored -c 'SELECT pg_typeof(external_auth_id), external_auth_id
    FROM zulip.zerver_preregistrationuser')" = 'text|external-id'
test "$(psql -XAt -d restored -c 'SELECT fluid_layout_width
    FROM zulip.zerver_realmuserdefault')" = t
test "$(psql -XAt -d restored -c 'SELECT fluid_layout_width, web_ui_version, web_calendar, web_font
    FROM zulip.zerver_userprofile WHERE id = 1')" = 't||auto|auto'
test "$(psql -XAt -d restored -c 'SELECT icon_key IS NULL FROM zulip.zerver_stream')" = t
test "$(psql -XAt -d restored -c "SELECT count(*) FROM information_schema.columns
    WHERE table_schema='zulip' AND table_name='zerver_userprofile'
        AND column_name IN ('web_ui_version', 'web_calendar', 'web_font')
        AND column_default IS NULL")" = 3
test "$(psql -XAt -d restored -c 'SELECT enable_reaction_notifications, expire_saved_messages
    FROM zulip.zerver_realm ORDER BY id')" = $'t|f\nt|f'
test "$(psql -XAt -d restored -c 'SELECT web_left_sidebar_show_avatars
    FROM zulip.zerver_userprofile ORDER BY id')" = $'t\nt\nt'
test "$(psql -XAt -d restored -c 'SELECT count(*) FROM zulip.django_migrations')" = 12

PGDATABASE=conflict "$zulip_db" restore "$archive"
psql -X -v ON_ERROR_STOP=1 -d conflict \
    -c 'ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_left_sidebar_show_avatars boolean'
if PGDATABASE=conflict "$zulip_db" upgrade; then
    echo "Upgrade unexpectedly accepted a conflicting column" >&2
    exit 1
fi
test "$(psql -XAt -d conflict -c 'SELECT count(*) FROM zulip.django_migrations')" = 2
test "$(psql -XAt -d conflict -c 'SELECT fluid_layout_width, is_deleted
    FROM zulip.zerver_userprofile WHERE id = 1')" = 'f|f'
test "$(psql -XAt -d conflict -c "SELECT count(*) FROM information_schema.columns
    WHERE table_schema='zulip' AND table_name='zerver_realm'")" = 1

mkdir -p "$scratch/site/settings" "$scratch/site/uploads/nested folder"
printf 'server=fixture.example.test\n' >"$scratch/site/settings/zulip.conf"
printf '\000fixture upload\377' >"$scratch/site/uploads/nested folder/upload"
truncate -s 65536 "$scratch/site/uploads/sparse"
site_archive="$scratch/site.tar.gz"
PGDATABASE=source "$zulip_db" backup-site "$site_archive" "$scratch/site/settings" "$scratch/site/uploads"
test "$(stat -c %a "$site_archive")" = 600
"$zulip_db" unpack-site "$site_archive" "$scratch/unpacked"
test "$(stat -c %a "$scratch/unpacked")" = 700
cmp "$scratch/site/settings/zulip.conf" "$scratch/unpacked/settings/zulip.conf"
cmp "$scratch/site/uploads/nested folder/upload" "$scratch/unpacked/uploads/nested folder/upload"
cmp "$scratch/site/uploads/sparse" "$scratch/unpacked/uploads/sparse"
test "$(stat -c %a "$scratch/unpacked/settings/zulip.conf")" = 600
createdb site_restored
PGDATABASE=site_restored "$zulip_db" restore "$scratch/unpacked/database"
test "$(psql -XAt -d site_restored -c 'SELECT id FROM zulip.zerver_realm')" = 1

if "$zulip_db" unpack-site "$site_archive" "$scratch/unpacked"; then
    echo "Unpack unexpectedly accepted an existing destination" >&2
    exit 1
fi
head -c -8 "$site_archive" >"$scratch/truncated.tar.gz"
if "$zulip_db" unpack-site "$scratch/truncated.tar.gz" "$scratch/truncated"; then
    echo "Unpack unexpectedly accepted a truncated archive" >&2
    exit 1
fi
test ! -e "$scratch/truncated"

mkdir -p "$scratch/legacy/zulip-backup"
cp -r "$scratch/site/settings" "$scratch/legacy/zulip-backup/settings"
pg_dump -d source -Fd -f "$scratch/legacy/zulip-backup/database"
tar -czf "$scratch/legacy.tar.gz" -C "$scratch/legacy" zulip-backup/settings zulip-backup/database
"$zulip_db" unpack-site "$scratch/legacy.tar.gz" "$scratch/legacy-unpacked"
createdb legacy_restored
PGDATABASE=legacy_restored "$zulip_db" restore "$scratch/legacy-unpacked/database"
test "$(psql -XAt -d legacy_restored -c 'SELECT id FROM zulip.zerver_realm')" = 1

legacy="$scratch/legacy/zulip-backup"
mkdir -p "$legacy/uploads/avatars/1" "$legacy/uploads/files/1/a1/fixture"
printf '170009\n' > "$legacy/postgres-version"
printf 'Fixture release\n' > "$legacy/zulip-version"
printf 'legacy avatar\n' > "$legacy/uploads/avatars/1/legacy.png"
printf 'completed legacy attachment\n' > "$legacy/uploads/files/1/a1/fixture/upload.txt"
printf 'user-provided information\n' > "$legacy/uploads/files/1/a1/fixture/user.info"
printf '%s\n' '{"ID":"1/a1/fixture/upload.txt","Storage":{"Type":"filestore","Path":"/home/zulip/uploads/files/1/a1/fixture/upload.txt"}}' \
    > "$legacy/uploads/files/1/a1/fixture/upload.txt.info"
cat > "$legacy/settings/zulip-secrets.conf" <<'EOF'
[unrelated]
avatar_salt = different-section
[secrets]
secret_key = unused-fixture-value
avatar_salt = fixture-avatar_salt
EOF
tar -czf "$scratch/legacy-local.tar.gz" -C "$scratch/legacy" zulip-backup
"$zulip_db" unpack-local-site "$scratch/legacy-local.tar.gz" "$scratch/legacy-local"
local_uploads="$scratch/legacy-local/uploads"
cmp "$legacy/uploads/avatars/1/legacy.png" "$local_uploads/user_avatars/1/legacy.png"
cmp "$legacy/uploads/files/1/a1/fixture/upload.txt" "$local_uploads/files/1/a1/fixture/upload.txt"
cmp "$legacy/uploads/files/1/a1/fixture/user.info" "$local_uploads/files/1/a1/fixture/user.info"
test "$(cat "$local_uploads/.avatar-salt")" = 'fixture-avatar_salt'
test "$(stat -c %a "$local_uploads/.avatar-salt")" = 600
test ! -e "$local_uploads/avatars"
test ! -e "$local_uploads/files/1/a1/fixture/upload.txt.info"
test -f "$scratch/legacy-local/database/toc.dat"
printf '%s\n' 'avatar_salt = duplicate-fixture' >> "$legacy/settings/zulip-secrets.conf"
tar -czf "$scratch/legacy-ambiguous.tar.gz" -C "$scratch/legacy" zulip-backup
if "$zulip_db" unpack-local-site "$scratch/legacy-ambiguous.tar.gz" "$scratch/legacy-ambiguous"; then
    echo "Local recovery unexpectedly accepted multiple legacy avatar salts" >&2
    exit 1
fi
test ! -e "$scratch/legacy-ambiguous"

ln -s ../settings/zulip.conf "$scratch/site/uploads/linked-settings"
if PGDATABASE=source "$zulip_db" backup-site "$scratch/linked.tar.gz" "$scratch/site/settings" "$scratch/site/uploads"; then
    echo "Backup unexpectedly accepted a symbolic link" >&2
    exit 1
fi
test ! -e "$scratch/linked.tar.gz"
tar -czf "$scratch/legacy-linked.tar.gz" \
    --transform='s|^linked-settings$|zulip-backup/settings/linked-settings|' \
    -C "$scratch/site/uploads" linked-settings
if "$zulip_db" unpack-site "$scratch/legacy-linked.tar.gz" "$scratch/legacy-linked"; then
    echo "Unpack unexpectedly accepted a symbolic link" >&2
    exit 1
fi
test ! -e "$scratch/legacy-linked"

# These tests use PostgreSQL's Zulip text-search dictionaries.
if [ "${ZULIP_TEST_DATABASE_BOOTSTRAP:-0}" = 1 ]; then
    createdb initialized
    PGDATABASE=initialized "$zulip_db" initialize >"$scratch/first-initialize.log" 2>&1 &
    first_pid=$!
    PGDATABASE=initialized "$zulip_db" initialize >"$scratch/second-initialize.log" 2>&1 &
    second_pid=$!
    successes=0
    if wait "$first_pid"; then successes=$((successes + 1)); fi
    if wait "$second_pid"; then successes=$((successes + 1)); fi
    if [ "$successes" -ne 1 ]; then
        cat "$scratch/first-initialize.log" "$scratch/second-initialize.log" >&2
        exit 1
    fi

    psql -XAt -v ON_ERROR_STOP=1 -d initialized <<'SQL' | diff -u <(printf '%s\n' 0 0 106 424 1009 424 t) -
SELECT count(*) FROM zulip.zerver_realm;
SELECT count(*) FROM zulip.zerver_userprofile;
SELECT count(*) FROM zulip.django_content_type;
SELECT count(*) FROM zulip.auth_permission;
SELECT count(*) FROM zulip.django_migrations;
SELECT last_value FROM zulip.auth_permission_id_seq;
SELECT EXISTS (
    SELECT FROM zulip.django_migrations
    WHERE app = 'zerver' AND name = '0822_userprofile_web_left_sidebar_show_avatars'
);
SQL

    psql -X -v ON_ERROR_STOP=1 -d initialized <<'SQL'
INSERT INTO zulip.django_session (session_key, session_data, expire_date)
VALUES ('test-expired', 'fixture', statement_timestamp() - interval '1 day'),
       ('test-active', 'fixture', statement_timestamp() + interval '1 day');
SQL
    PGDATABASE=initialized "$zulip_db" clear-expired-sessions
    PGDATABASE=initialized "$zulip_db" clear-expired-sessions
    test "$(psql -XAt -v ON_ERROR_STOP=1 -d initialized -c 'SELECT session_key FROM zulip.django_session')" = test-active
    psql -X -v ON_ERROR_STOP=1 -d initialized -c "DELETE FROM zulip.django_session WHERE session_key = 'test-active'"

    PGDATABASE=initialized "$zulip_db" export-realm-migration-status >"$scratch/native-status.json"
    grep -Fq '"[X] 0822_userprofile_web_left_sidebar_show_avatars"' "$scratch/native-status.json"
    if PGDATABASE=source "$zulip_db" export-realm-migration-status; then
        echo "Migration status unexpectedly accepted an older database" >&2
        exit 1
    fi

    createdb initialized_server
    PGDATABASE=initialized_server "$zulip_db" initialize-server >"$scratch/first-server.log" 2>&1 &
    first_pid=$!
    PGDATABASE=initialized_server "$zulip_db" initialize-server >"$scratch/second-server.log" 2>&1 &
    second_pid=$!
    successes=0
    if wait "$first_pid"; then successes=$((successes + 1)); fi
    if wait "$second_pid"; then successes=$((successes + 1)); fi
    if [ "$successes" -ne 1 ]; then
        cat "$scratch/first-server.log" "$scratch/second-server.log" >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d initialized_server <<'SQL' | diff -u <(printf '%s\n' t t '1|0' 8 6 14 12 43 5) -
SELECT name = 'System bot realm' AND string_id = 'zulipinternal'
    AND uuid_owner_secret ~ '^zuliprealm_[A-Za-z0-9]{32}$'
    AND date_created > now() - interval '5 minutes'
FROM zulip.zerver_realm;
SELECT count(*) = 7 AND count(DISTINCT uuid) = 7 AND count(DISTINCT api_key) = 7
    AND bool_and(is_bot AND is_active AND bot_owner_id = id AND avatar_source = 'U'
        AND password ~ '^![A-Za-z0-9]{40}$' AND api_key ~ '^[A-Za-z0-9]{32}$'
        AND date_joined = last_login AND can_forge_sender = (email = 'emailgateway@zulip.com'))
FROM zulip.zerver_userprofile;
SELECT realm_id, last_update_id FROM zulip.zerver_presencesequence;
SELECT count(*) FROM zulip.zerver_namedusergroup WHERE is_system_group;
SELECT count(*) FROM zulip.zerver_groupgroupmembership;
SELECT count(*) FROM zulip.zerver_usergroupmembership;
SELECT count(*) FROM zulip.zerver_realmauthenticationmethod;
SELECT count(*) FROM zulip.zerver_realmauditlog;
WITH new_client AS (
    INSERT INTO zulip.zerver_client (name) VALUES ('post-install client') RETURNING id
)
SELECT id FROM new_client;
SQL

    createdb second_server
    if PGDATABASE=second_server ZULIP_SYSTEM_BOT_REALM='bad.subdomain' "$zulip_db" initialize-server; then
        echo "Expected an invalid system organization subdomain to be rejected" >&2
        exit 1
    fi
    test -z "$(psql -XAt -d second_server -c "SELECT nspname FROM pg_namespace WHERE nspname = 'zulip'")"
    PGDATABASE=second_server ZULIP_SYSTEM_BOT_REALM=system-test "$zulip_db" initialize-server >"$scratch/custom-server.log"
    test "$(psql -XAt -d second_server -c 'SELECT string_id FROM zulip.zerver_realm')" = system-test
    for database in initialized_server second_server; do
        psql -XAt -v ON_ERROR_STOP=1 -d "$database" <<'SQL' | LC_ALL=C sort >"$scratch/$database-fingerprints"
SELECT encode(sha256(convert_to(api_key, 'UTF8')), 'hex') FROM zulip.zerver_userprofile
UNION ALL
SELECT encode(sha256(convert_to(uuid_owner_secret, 'UTF8')), 'hex') FROM zulip.zerver_realm;
SQL
    done
    test -z "$(LC_ALL=C comm -12 "$scratch/initialized_server-fingerprints" "$scratch/second_server-fingerprints")"

    # Force new identifiers to differ from the reference organization.
    psql -X -v ON_ERROR_STOP=1 -d second_server <<'SQL' >/dev/null
SELECT setval('zulip.zerver_realm_id_seq', 20);
SELECT setval('zulip.zerver_usergroup_id_seq', 40);
SELECT setval('zulip.zerver_userprofile_id_seq', 60);
SELECT setval('zulip.zerver_stream_id_seq', 80);
SELECT setval('zulip.zerver_recipient_id_seq', 100);
SQL
    printf 'synthetic owner password\n' >"$scratch/owner-password"
    if PGDATABASE=second_server ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" create-first-realm example.test 'Test organization' 'welcome-bot@zulip.com' 'Test Owner' "$scratch/owner-password"; then
        echo "Expected the internal bot email to be rejected" >&2
        exit 1
    fi
    for attempt in 1 2; do
        PGDATABASE=second_server ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" create-first-realm example.test 'Test organization' 'Owner@EXAMPLE.TEST' 'Test Owner' - \
            <"$scratch/owner-password" >"$scratch/first-realm-$attempt.log" 2>&1 &
        if [ "$attempt" = 1 ]; then first_pid=$!; else second_pid=$!; fi
    done
    successes=0
    if wait "$first_pid"; then successes=$((successes + 1)); fi
    if wait "$second_pid"; then successes=$((successes + 1)); fi
    if [ "$successes" -ne 1 ]; then
        cat "$scratch/first-realm-"*.log >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d second_server <<'SQL' | diff -u <(printf '%s\n' t t 3 3 1 29 t 1) -
SELECT name = 'Test organization' AND id = 21
    AND new_stream_announcements_stream_id = zulip_update_announcements_stream_id
    AND EXISTS (SELECT FROM zulip.zerver_stream s
                WHERE s.id = r.new_stream_announcements_stream_id AND s.realm_id = r.id AND s.name = 'general')
FROM zulip.zerver_realm r WHERE string_id = '';
SELECT id = 61 AND email = 'user61@example.test' AND delivery_email = 'Owner@example.test'
    AND full_name = 'Test Owner' AND role = 100 AND is_active AND NOT is_bot
    AND password LIKE 'argon2$argon2id$%' AND api_key ~ '^[A-Za-z0-9]{32}$'
FROM zulip.zerver_userprofile WHERE realm_id = 21;
SELECT count(*) FROM zulip.zerver_defaultstream d
JOIN zulip.zerver_stream s ON s.id = d.stream_id AND s.realm_id = d.realm_id
JOIN zulip.zerver_recipient r ON r.id = s.recipient_id AND r.type = 2 AND r.type_id = s.id
WHERE d.realm_id = 21 AND NOT s.invite_only;
SELECT count(*) FROM zulip.zerver_subscription u
JOIN zulip.zerver_stream s ON s.recipient_id = u.recipient_id
WHERE s.realm_id = 21 AND u.user_profile_id = 61 AND u.active;
SELECT count(*) FROM zulip.zerver_usergroupmembership m
JOIN zulip.zerver_namedusergroup g ON g.usergroup_ptr_id = m.user_group_id
WHERE m.user_profile_id = 61 AND g.realm_id = 21 AND g.name = 'role:owners';
SELECT count(*) FROM zulip.zerver_realmauditlog WHERE realm_id = 21;
SELECT count(*) = 12 AND bool_and(g.realm_id IS NOT DISTINCT FROM 21)
FROM zulip.zerver_realmauditlog a
CROSS JOIN LATERAL jsonb_array_elements_text(coalesce(a.extra_data->'supergroup_ids', a.extra_data->'subgroup_ids')) ids
LEFT JOIN zulip.zerver_usergroup g ON g.id = ids::bigint
WHERE a.realm_id = 21;
SELECT count(*) FROM zulip.zerver_onboardingstep WHERE user_id = 61 AND onboarding_step = 'visibility_policy_banner';
SQL

    psql -X -v ON_ERROR_STOP=1 -d second_server \
        -f "$(dirname "$0")/seed_native_messaging_read.sql"
    psql -X -v ON_ERROR_STOP=1 -d second_server <<'SQL'
INSERT INTO zulip.fts_update_log (message_id)
SELECT id FROM zulip.zerver_message WHERE content = 'Native visible message';
INSERT INTO zulip.fts_update_log (message_id) VALUES (-1);
SQL
    PGDATABASE=second_server "$zulip_db" process-search-batch >"$scratch/search-batch.log"
    grep -Eq '^ +4 +\| +2 *$' "$scratch/search-batch.log"
    psql -XAt -v ON_ERROR_STOP=1 -d second_server <<'SQL' | grep -Fx t
SELECT count(*) = 2 AND bool_and(
    search_tsvector IS NOT NULL AND
    search_tsvector @@ to_tsquery('zulip.english_us_search', 'native & message')
) AND NOT EXISTS (SELECT FROM zulip.fts_update_log)
FROM zulip.zerver_message
WHERE content IN ('Native visible message', 'Native private message');
SQL
    PGDATABASE=second_server "$zulip_db" process-search-batch >"$scratch/empty-search-batch.log"
    grep -Eq '^ +0 +\| +0 *$' "$scratch/empty-search-batch.log"

    createdb --template=second_server private_export_fixture
    psql -X -v ON_ERROR_STOP=1 -d private_export_fixture -v system_realm=system-test \
        -f "$(dirname "$0")/seed_native_private_message_export.sql"
    for scope in public consented full; do
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" "export-$scope-messages" '' "$scratch/scope-$scope"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture \
        -v public="$scratch/scope-public/messages-000001.json" \
        -v consented="$scratch/scope-consented/messages-000001.json" \
        -v full="$scratch/scope-full/messages-000001.json" <<'SQL' | diff -u <(printf '%s\n' t t t t) -
WITH export(scope, data) AS (VALUES ('public', pg_read_file(:'public')::jsonb),
    ('consented', pg_read_file(:'consented')::jsonb), ('full', pg_read_file(:'full')::jsonb))
SELECT array_agg(message->>'content' ORDER BY message->>'content' COLLATE "C") = CASE scope
    WHEN 'public' THEN ARRAY['Native visible message']
    WHEN 'consented' THEN ARRAY['Consenting direct conversation', 'Native private message', 'Native visible message']
    WHEN 'full' THEN ARRAY['Consenting direct conversation', 'Native private message', 'Native visible message',
        'Protected message without receipt', 'Unconsented direct conversation']
END
FROM export CROSS JOIN LATERAL jsonb_array_elements(data->'zerver_message') AS message
GROUP BY scope ORDER BY scope;
SELECT count(*) > 0 AND bool_and((flags->>'user_profile')::int = 61)
FROM jsonb_array_elements(pg_read_file(:'consented')::jsonb->'zerver_usermessage') AS flags;
SQL
    for scope in public consented full; do
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" "export-$scope-accounts" '' "$scratch/scope-$scope-accounts.json"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture \
        -v public="$scratch/scope-public-accounts.json" -v consented="$scratch/scope-consented-accounts.json" \
        -v full="$scratch/scope-full-accounts.json" <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT EXISTS (SELECT FROM jsonb_array_elements(pg_read_file(:'public')::jsonb->'zerver_userprofile') AS profile
    WHERE profile->>'id' = '61' AND profile->>'emojiset' = 'google');
SELECT EXISTS (SELECT FROM jsonb_array_elements(pg_read_file(:'consented')::jsonb->'zerver_userprofile') AS profile
        WHERE profile->>'id' = '61' AND profile->>'emojiset' = 'twitter')
    AND EXISTS (SELECT FROM jsonb_array_elements(pg_read_file(:'consented')::jsonb->'zerver_userprofile_mirrordummy') AS profile
        WHERE profile->>'email' = profile->>'delivery_email' AND profile->>'delivery_email' LIKE 'exported-user-%@example.invalid'
            AND profile->>'emojiset' = 'google' AND profile->>'is_active' = 'false');
SELECT EXISTS (SELECT FROM jsonb_array_elements(pg_read_file(:'full')::jsonb->'zerver_userprofile') AS profile
    WHERE profile->>'delivery_email' = 'peer-consent-fixture@example.test' AND profile->>'emojiset' = 'twitter'
        AND profile->>'is_active' = 'true');
SELECT NOT EXISTS (
    SELECT FROM (VALUES (:'public'), (:'consented'), (:'full')) AS files(path)
    CROSS JOIN LATERAL (SELECT pg_read_file(path)::jsonb AS data) AS archive
    CROSS JOIN LATERAL jsonb_array_elements(data->'zerver_userprofile' || data->'zerver_userprofile_mirrordummy'
        || data->'zerver_userprofile_crossrealm') AS profile
    WHERE profile ?| ARRAY['api_key', 'password', 'uuid']
);
SQL
    for scope in consent full; do
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" export-realm-settings '' "$scratch/scope-$scope-settings.json" "--scope=$scope"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture \
        -v consented="$scratch/scope-consent-settings.json" -v full="$scratch/scope-full-settings.json" \
        -v accounts="$scratch/scope-consented-accounts.json" <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT jsonb_array_length(pg_read_file(:'consented')::jsonb->'zerver_huddle') = 1;
SELECT jsonb_array_length(pg_read_file(:'full')::jsonb->'zerver_huddle') = 2;
SELECT count(*) = 2
FROM jsonb_array_elements(pg_read_file(:'accounts')::jsonb->'zerver_subscription') AS subscription
JOIN jsonb_array_elements(pg_read_file(:'consented')::jsonb->'zerver_huddle') AS huddle
    ON subscription->>'recipient' = huddle->>'recipient';
SQL

    mkdir -p "$scratch/scoped-uploads/21/scoped-fixture"
    for scope in public consented full; do
        case "$scope" in
            public) file=public.txt ;;
            consented) file=consented.txt ;;
            full) file=hidden.txt ;;
        esac
        printf '%s' "$file" >"$scratch/scoped-uploads/21/scoped-fixture/$file"
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" "export-$scope-content" '' "$scratch/scoped-uploads" "$scratch/scope-$scope-content"
        cmp "$scratch/scoped-uploads/21/scoped-fixture/$file" "$scratch/scope-$scope-content/uploads/21/scoped-fixture/$file"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture \
        -v public="$scratch/scope-public-content/attachment.json" \
        -v consented="$scratch/scope-consented-content/attachment.json" \
        -v full="$scratch/scope-full-content/attachment.json" <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT ARRAY(SELECT a->>'file_name' FROM jsonb_array_elements(pg_read_file(:'public')::jsonb->'zerver_attachment') AS a)
    = ARRAY['public.txt'];
SELECT ARRAY(SELECT a->>'file_name' FROM jsonb_array_elements(pg_read_file(:'consented')::jsonb->'zerver_attachment') AS a
    ORDER BY a->>'file_name') = ARRAY['consented.txt', 'public.txt'];
SELECT ARRAY(SELECT a->>'file_name' FROM jsonb_array_elements(pg_read_file(:'full')::jsonb->'zerver_attachment') AS a
    ORDER BY a->>'file_name') = ARRAY['consented.txt', 'hidden.txt', 'public.txt'];
SQL

    psql -X -v ON_ERROR_STOP=1 -d private_export_fixture \
        -f "$(dirname "$0")/seed_native_private_scheduled_export.sql"
    mkdir "$scratch/private-avatars" "$scratch/private-restored-uploads"
    printf '%s' 'fixture-private-avatar-salt' >"$scratch/private-salt"
    for scope in public consented full; do
        case "$scope" in
            consented) printf '%s' scheduled-owner.txt >"$scratch/scoped-uploads/21/scoped-fixture/scheduled-owner.txt" ;;
            full) printf '%s' scheduled-peer.txt >"$scratch/scoped-uploads/21/scoped-fixture/scheduled-peer.txt" ;;
        esac
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" "export-$scope-realm" '' "$scratch/scoped-uploads" "$scratch/private-avatars" \
            "$scratch/private-salt" "$scratch/$scope-scope-fixture.tar.gz"
        "$zulip_db" unpack-realm "$scratch/$scope-scope-fixture.tar.gz" "$scratch/$scope-source"
    done
    PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" import-public-realm public-scope-fixture "$scratch/public-source" "$scratch/private-restored-uploads"
    if PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" import-public-realm rejected-scope-fixture "$scratch/full-source" "$scratch/private-restored-uploads"; then
        echo 'Expected the public importer to reject private organization data' >&2
        exit 1
    fi
    # Converted archives store the recipient lookup separately from conversation records.
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture -v source="$scratch/full-source/realm.json" <<'SQL' \
        >"$scratch/full-source/realm-converted.json"
WITH archive AS (SELECT pg_read_file(:'source')::jsonb AS data)
SELECT data || jsonb_build_object(
    'zerver_stream', (SELECT jsonb_agg(stream - ARRAY['recipient', 'recipient_id'])
        FROM jsonb_array_elements(data->'zerver_stream') AS stream),
    'zerver_huddle', (SELECT jsonb_agg(huddle - ARRAY['recipient', 'recipient_id'])
        FROM jsonb_array_elements(data->'zerver_huddle') AS huddle),
    'zerver_subscription', (SELECT jsonb_agg(sub || '{"is_user_active":false}'::jsonb)
        FROM jsonb_array_elements(data->'zerver_subscription') AS sub)
)
FROM archive;
SQL
    mv "$scratch/full-source/realm-converted.json" "$scratch/full-source/realm.json"
    for scope in consented full; do
        PGDATABASE=private_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" import-private-realm "$scope-scope-fixture" "$scratch/$scope-source" "$scratch/private-restored-uploads"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) = 5 AND count(*) FILTER (WHERE NOT message.is_channel_message) = 2
FROM zulip.zerver_message message JOIN zulip.zerver_realm realm ON realm.id = message.realm_id
WHERE realm.string_id = 'full-scope-fixture';
SELECT count(*) = 5 FROM zulip.zerver_attachment attachment
JOIN zulip.zerver_realm realm ON realm.id = attachment.realm_id WHERE realm.string_id = 'full-scope-fixture';
SELECT count(*) = 1 AND bool_and(alert.word = 'owner-alert-fixture')
FROM zulip.zerver_alertword alert JOIN zulip.zerver_realm realm ON realm.id = alert.realm_id
WHERE realm.string_id = 'consented-scope-fixture';
SELECT count(*) = 1 AND bool_and(scheduled.content LIKE '%/user_uploads/' || attachment.path_id || '%'
    AND scheduled.rendered_content LIKE '%/user_uploads/' || attachment.path_id || '%'
    AND strpos(scheduled.rendered_content, format('data-user-id="%s"', scheduled.sender_id)) <> 0
    AND client.name = 'scheduled-archive-fixture')
FROM zulip.zerver_scheduledmessage scheduled JOIN zulip.zerver_realm realm ON realm.id = scheduled.realm_id
JOIN zulip.zerver_client client ON client.id = scheduled.sending_client_id
JOIN zulip.zerver_attachment_scheduled_messages link ON link.scheduledmessage_id = scheduled.id
JOIN zulip.zerver_attachment attachment ON attachment.id = link.attachment_id
WHERE realm.string_id = 'consented-scope-fixture' AND attachment.file_name = 'scheduled-owner.txt' AND NOT scheduled.delivered;
SELECT NOT EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = 'rejected-scope-fixture');
SELECT count(*) > 0 AND bool_and(sub.is_user_active = account.is_active)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_stream AS channel ON channel.realm_id = realm.id
JOIN zulip.zerver_recipient AS recipient ON recipient.id = channel.recipient_id
    AND recipient.type = 2 AND recipient.type_id = channel.id
JOIN zulip.zerver_subscription AS sub ON sub.recipient_id = recipient.id
JOIN zulip.zerver_userprofile AS account ON account.id = sub.user_profile_id AND account.realm_id = realm.id
WHERE realm.string_id = 'full-scope-fixture';
SQL
    read -r stored_hash participants < <(
        psql -XAt -v ON_ERROR_STOP=1 -d private_export_fixture -F ' ' <<'SQL'
SELECT huddle.huddle_hash, string_agg(subscriber.user_profile_id::text, ',' ORDER BY subscriber.user_profile_id)
FROM zulip.zerver_message message JOIN zulip.zerver_realm realm ON realm.id = message.realm_id
JOIN zulip.zerver_huddle huddle ON huddle.recipient_id = message.recipient_id
JOIN zulip.zerver_subscription subscriber ON subscriber.recipient_id = huddle.recipient_id
WHERE realm.string_id = 'full-scope-fixture' AND message.content = 'Consenting direct conversation'
GROUP BY huddle.id;
SQL
    )
    test -n "$participants"
    test "$stored_hash" = "$(printf '%s' "$participants" | sha1sum | cut -d ' ' -f1)"
    dropdb private_export_fixture

    psql -X -v ON_ERROR_STOP=1 -d second_server <<'SQL'
INSERT INTO zulip.zerver_channelfolder
    (name, description, rendered_description, date_created, is_archived, creator_id, realm_id, "order")
VALUES ('Topics α', 'Folder description', '<p>Folder description</p>', '2030-01-02 03:04:05.123456+05:30',
    false, 61, 21, 0);
INSERT INTO zulip.zerver_customprofilefield
    (name, hint, "order", display_in_profile_summary, required, field_type, field_data, realm_id)
VALUES ('Region', 'Enter a region', 0, true, false, 1, '{}', 21);
INSERT INTO zulip.zerver_realmdomain (domain, allow_subdomains, realm_id)
SELECT 'foreign.example.invalid', false, id FROM zulip.zerver_realm WHERE string_id = 'system-test';
INSERT INTO zulip.zerver_realmdomain (domain, allow_subdomains, realm_id)
VALUES ('example.test', true, 21);
INSERT INTO zulip.zerver_realmemoji (name, is_animated, deactivated, author_id, realm_id)
VALUES ('example-emoji', false, true, 61, 21);
INSERT INTO zulip.zerver_realmfilter
    (pattern, url_template, "order", realm_id, example_input, alternative_url_templates)
VALUES ('#(?P<issue>[0-9]+)', 'https://example.test/issue/{issue}', 0, 21, '#42', '[]');
INSERT INTO zulip.zerver_realmplayground (url_template, name, pygments_language, realm_id)
VALUES ('https://example.test/play/{code}', 'Example playground', 'rust', 21);
SQL
    PGDATABASE=second_server PGOPTIONS='-c TimeZone=Pacific/Auckland' \
        "$zulip_db" export-realm-settings '' "$scratch/realm-settings.json"
    test "$(stat -c %a "$scratch/realm-settings.json")" = 600
    psql -XAt -v ON_ERROR_STOP=1 -d second_server -v settings="$scratch/realm-settings.json" <<'SQL' | grep -Fx t
WITH exported AS (SELECT pg_read_file(:'settings')::jsonb AS data)
SELECT jsonb_array_length(data->'zerver_realm') = 1
    AND data->'zerver_realm'->0->>'name' = 'Test organization'
    AND jsonb_typeof(data->'zerver_realm'->0->'date_created') = 'number'
    AND NOT (data->'zerver_realm'->0 ? 'uuid_owner_secret')
    AND NOT (data ? 'zerver_userprofile' OR data ? 'zerver_message')
    AND data->'zerver_channelfolder'->0->>'name' = 'Topics α'
    AND (data->'zerver_channelfolder'->0->>'date_created')::numeric =
        extract(epoch FROM '2030-01-02 03:04:05.123456+05:30'::timestamptz)
    AND data->'zerver_channelfolder'->0->'creator' = '61'::jsonb
    AND data->'zerver_customprofilefield'->0->>'field_data' = '{}'
    AND jsonb_array_length(data->'zerver_realmdomain') = 1
    AND data->'zerver_realmdomain'->0->>'domain' = 'example.test'
    AND data->'zerver_realmemoji'->0->'file_name' = 'null'::jsonb
    AND data->'zerver_realmfilter'->0->'alternative_url_templates' = '[]'::jsonb
    AND data->'zerver_realmplayground'->0->>'pygments_language' = 'rust'
    AND jsonb_array_length(data->'zerver_defaultstream') = 3
    AND jsonb_array_length(data->'zerver_recipient') = 4
    AND NOT EXISTS (
        SELECT FROM jsonb_array_elements(data->'zerver_recipient') r
        WHERE (r->>'type')::integer <> 2
    )
    AND EXISTS (
        SELECT FROM jsonb_array_elements(data->'zerver_stream') s
        WHERE s->>'name' = 'native private fixture' AND (s->>'invite_only')::boolean
            AND s->>'realm' = '21' AND NOT (s ? 'realm_id')
    )
    AND EXISTS (
        SELECT FROM jsonb_array_elements(data->'zerver_namedusergroup') g
        WHERE g->>'name' = 'role:owners' AND g->>'realm_for_sharding' = '21'
            AND g->'id' = g->'usergroup_ptr'
    )
FROM exported;
SQL
    if PGDATABASE=second_server "$zulip_db" export-realm-settings missing "$scratch/missing-settings.json"; then
        echo "Expected settings export to reject an unknown organization" >&2
        exit 1
    fi
    test ! -e "$scratch/missing-settings.json"
    if PGDATABASE=second_server "$zulip_db" export-realm-settings system-test "$scratch/realm-settings.json"; then
        echo "Expected settings export to preserve its existing destination" >&2
        exit 1
    fi

    createdb --template=second_server account_export_fixture
    psql -X -v ON_ERROR_STOP=1 -d account_export_fixture <<'SQL'
UPDATE zulip.zerver_realm SET plan_type=2, max_invites=12, message_visibility_limit=100,
    first_visible_message_id=400 WHERE id=21;
UPDATE zulip.zerver_realmuserdefault SET enter_sends = false WHERE realm_id = 21;
UPDATE zulip.zerver_userprofile SET enter_sends = true WHERE id = 61;
SET search_path = pg_catalog, zulip;
UPDATE zulip.zerver_message AS message SET
    rendered_content = format(
        $body$<p><span data-user-id="%s" class="quiet user-mention">Owner</span> <a title="3 > 2" class="stream" data-stream-id='%s'>General</a> <span class="user-group-mention" data-user-group-id=%s>Owners</span> <span class="user-mention" data-user-id="*">All</span><!-- <span class="user-mention" data-user-id="61">Demo</span> --><span title='keep data-user-id="61"' class="user-mention" data-user-id="9999999999999999999">Missing</span></p>$body$,
        message.sender_id, stream.id, named.usergroup_ptr_id),
    edit_history = jsonb_build_array(jsonb_build_object('user_id', message.sender_id,
        'prev_content', 'Earlier message',
        'prev_rendered_content', format('<p><span class="user-mention" data-user-id="%s">Owner</span></p>', message.sender_id)
    ))::text
FROM zulip.zerver_stream AS stream
JOIN zulip.zerver_namedusergroup AS named ON named.realm_id = stream.realm_id AND named.name = 'role:owners'
WHERE message.realm_id = 21 AND message.content = 'Native visible message' AND stream.recipient_id = message.recipient_id;
UPDATE zulip.zerver_subscription SET is_muted = true, pin_to_top = true,
    color = '#ff00ff', desktop_notifications = true WHERE user_profile_id = 61;
WITH hidden AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT hidden_profile.*
    FROM zulip.zerver_userprofile AS p
    CROSS JOIN LATERAL jsonb_populate_record(
        NULL::zulip.zerver_userprofile, to_jsonb(p) || jsonb_build_object(
            'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
            'email', 'hidden@private.example.test', 'delivery_email', 'hidden@private.example.test',
            'api_key', repeat('h', 32), 'full_name', 'Hidden address fixture',
            'role', 400, 'email_address_visibility', 4
        )
    ) AS hidden_profile WHERE p.id = 61
    RETURNING id
), profile_value AS (
    INSERT INTO zulip.zerver_customprofilefieldvalue (user_profile_id, field_id, value, rendered_value)
    SELECT hidden.id, field.id, 'Public profile value', NULL
    FROM hidden CROSS JOIN zulip.zerver_customprofilefield AS field
    WHERE field.realm_id = 21 AND field.name = 'Region'
)
INSERT INTO zulip.zerver_subscription
    (user_profile_id, recipient_id, active, is_user_active, is_muted, color, pin_to_top, email_notifications)
SELECT hidden.id, channel.recipient_id, true, true, true, '#ff00ff', true, true
FROM hidden CROSS JOIN zulip.zerver_stream AS channel
WHERE channel.realm_id = 21 AND channel.name = 'general';
SQL
    for output in public-accounts public-accounts-again; do
        PGDATABASE=account_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
            "$zulip_db" export-public-accounts '' "$scratch/$output.json"
    done
    test "$(stat -c %a "$scratch/public-accounts.json")" = 600
    psql -XAt -v ON_ERROR_STOP=1 -d account_export_fixture \
        -v accounts="$scratch/public-accounts.json" -v repeated="$scratch/public-accounts-again.json" <<'SQL' | grep -Fx t
WITH exported AS (
    SELECT pg_read_file(:'accounts')::jsonb AS data, pg_read_file(:'repeated')::jsonb AS repeated
), profiles AS (
    SELECT data->'zerver_userprofile'->0 AS owner, data->'zerver_userprofile_mirrordummy'->0 AS hidden,
        data, repeated FROM exported
)
SELECT jsonb_array_length(data->'zerver_userprofile') = 1
    AND jsonb_array_length(data->'zerver_userprofile_mirrordummy') = 1
    AND NOT (owner ?| ARRAY['uuid', 'api_key', 'password'] OR hidden ?| ARRAY['uuid', 'api_key', 'password'])
    AND owner->'groups' = '[]'::jsonb AND owner->'user_permissions' = '[]'::jsonb
    AND owner->>'delivery_email' = 'Owner@example.test'
    AND owner->'enter_sends' = 'false'::jsonb
    AND hidden->'is_mirror_dummy' = 'true'::jsonb AND hidden->'is_active' = 'false'::jsonb
    AND hidden->'email_address_visibility' = '4'::jsonb
    AND hidden->>'delivery_email' ~ '^exported-user-[0-9a-f]{32}@example[.]invalid$'
    AND hidden->'delivery_email' = hidden->'email'
    AND hidden->'delivery_email' <> repeated->'zerver_userprofile_mirrordummy'->0->'delivery_email'
    AND position('hidden@private.example.test' IN data::text) = 0
    AND jsonb_array_length(data->'zerver_userprofile_crossrealm') = 3
    AND data->'zerver_customprofilefieldvalue'->0->>'value' = 'Public profile value'
    AND data->'zerver_customprofilefieldvalue'->0->'user_profile' = hidden->'id'
    AND jsonb_array_length(data->'zerver_subscription') = 4
    AND NOT EXISTS (
        SELECT FROM jsonb_array_elements(data->'zerver_subscription') AS s
        WHERE (s->>'is_muted')::boolean OR (s->>'pin_to_top')::boolean OR s->>'color' <> '#c2c2c2'
            OR s->>'desktop_notifications' IS NOT NULL OR s->>'email_notifications' IS NOT NULL
            OR (s->>'is_user_active')::boolean IS DISTINCT FROM (s->'user_profile' = owner->'id')
    )
FROM profiles;
SQL
    if PGDATABASE=account_export_fixture "$zulip_db" export-public-accounts missing "$scratch/missing-accounts.json"; then
        echo "Expected account export to reject an unknown organization" >&2
        exit 1
    fi
    test ! -e "$scratch/missing-accounts.json"

    mkdir "$scratch/no-uploads" "$scratch/no-avatars"
    printf '%s' 'fixture-avatar-salt' >"$scratch/import-avatar-salt"
    export PGDATABASE=account_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test
    "$zulip_db" export-public-realm '' "$scratch/no-uploads" "$scratch/no-avatars" \
        "$scratch/import-avatar-salt" "$scratch/import-source.tar.gz"
    "$zulip_db" unpack-realm "$scratch/import-source.tar.gz" "$scratch/import-source"
    "$zulip_db" import-public-realm imported "$scratch/import-source"
    psql -XAt -v ON_ERROR_STOP=1 <<'SQL' | grep -Fx t
WITH imported AS (
    SELECT id, uuid_owner_secret, plan_type, max_invites, message_visibility_limit, first_visible_message_id
    FROM zulip.zerver_realm WHERE string_id = 'imported'
)
SELECT imported.id <> 21
    AND imported.plan_type = 1 AND imported.max_invites IS NULL
    AND imported.message_visibility_limit IS NULL AND imported.first_visible_message_id = 0
    AND (SELECT count(*)=1 FROM zulip.zerver_realmauditlog AS audit
        WHERE audit.realm_id=imported.id AND audit.event_type=204 AND audit.acting_user_id IS NULL
          AND audit.extra_data = '{"1":2,"2":1}')
    AND (SELECT count(*)=1 FROM zulip.zerver_stream AS s
        WHERE s.realm_id=imported.id AND s.name='general' AND s.is_recently_active)
    AND (SELECT count(*)=1 FROM zulip.zerver_stream AS s
        WHERE s.realm_id=imported.id AND s.name='sandbox' AND NOT s.is_recently_active)
    AND imported.uuid_owner_secret <> (SELECT uuid_owner_secret FROM zulip.zerver_realm WHERE id = 21)
    AND (SELECT count(*) = 1 AND bool_and(message.rendered_content = format(
        $body$<p><span data-user-id="%s" class="quiet user-mention">Owner</span> <a title="3 > 2" class="stream" data-stream-id='%s'>General</a> <span class="user-group-mention" data-user-group-id=%s>Owners</span> <span class="user-mention" data-user-id="*">All</span><!-- <span class="user-mention" data-user-id="61">Demo</span> --><span title='keep data-user-id="61"' class="user-mention" data-user-id="9999999999999999999">Missing</span></p>$body$,
        message.sender_id, stream.id, named.usergroup_ptr_id)
        AND message.edit_history::jsonb->0->>'prev_rendered_content' =
            format('<p><span class="user-mention" data-user-id="%s">Owner</span></p>', message.sender_id))
        FROM zulip.zerver_message AS message
        JOIN zulip.zerver_stream AS stream ON stream.recipient_id = message.recipient_id AND stream.realm_id = imported.id
        JOIN zulip.zerver_namedusergroup AS named ON named.realm_id = imported.id AND named.name = 'role:owners'
        WHERE message.realm_id = imported.id AND message.content = 'Native visible message')
    AND (
        SELECT count(*) = 1 AND bool_and(m.content = 'Native visible message' AND s.first_message_id = m.id)
        FROM zulip.zerver_message AS m JOIN zulip.zerver_stream AS s ON s.recipient_id = m.recipient_id
        WHERE m.realm_id = imported.id AND s.realm_id = imported.id
    )
    AND (
        SELECT count(*) = 2 AND bool_and(u.id <> 61 AND u.password LIKE '!%'
            AND NOT u.is_staff AND NOT u.is_superuser AND length(u.api_key) = 32)
        FROM zulip.zerver_userprofile AS u WHERE u.realm_id = imported.id
    )
    AND (
        SELECT count(*) = 1 FROM zulip.zerver_customprofilefieldvalue AS v
        JOIN zulip.zerver_customprofilefield AS f ON f.id = v.field_id AND f.realm_id = imported.id
        JOIN zulip.zerver_userprofile AS u ON u.id = v.user_profile_id AND u.realm_id = imported.id
        WHERE u.is_mirror_dummy AND NOT u.is_active AND v.value = 'Public profile value'
    )
    AND (SELECT count(*)=1 FROM zulip.zerver_realmauditlog AS audit
        WHERE audit.realm_id = imported.id AND audit.event_type = 229 AND NOT audit.backfilled
          AND audit.acting_user_id IS NULL
          AND audit.extra_data = '{"import_source":"zulip","10":{"11":{"100":1,"200":0,"300":0,"400":0,"600":0,
             "workplace_users":1,"non_workplace_users":0},"12":0}}')
    AND (SELECT count(*) = 2 FROM zulip.zerver_message WHERE realm_id = 21
        AND content IN ('Native visible message', 'Native private message'))
FROM imported;
SQL
    # Missing audit data is reconstructed. An explicit empty table only needs the realm creation event.
    for mode in omitted empty; do
        cp -R "$scratch/import-source" "$scratch/import-audit-$mode"
        if [ "$mode" = omitted ]; then
            rm -- "$scratch/import-audit-$mode/analytics.json"
        fi
        psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-source/realm.json" -v mode="$mode" <<'SQL' \
            >"$scratch/import-audit-$mode/realm.json"
WITH archive AS (SELECT pg_read_file(:'source')::jsonb AS data)
SELECT CASE WHEN :'mode' = 'omitted' THEN data - 'zerver_realmauditlog'
    ELSE data || '{"zerver_realmauditlog":[]}'::jsonb END
FROM archive;
SQL
        last_message_id=$(psql -XAt -v ON_ERROR_STOP=1 -c 'SELECT max(id) FROM zulip.zerver_message')
        "$zulip_db" import-public-realm "audit-$mode" "$scratch/import-audit-$mode"
        psql -XAt -v ON_ERROR_STOP=1 -v mode="$mode" -v last_message_id="$last_message_id" <<'SQL' | grep -Fx t
WITH imported AS (
    SELECT id, date_created FROM zulip.zerver_realm WHERE string_id = 'audit-' || :'mode'
), logs AS (
    SELECT audit.* FROM zulip.zerver_realmauditlog AS audit JOIN imported ON imported.id = audit.realm_id
)
SELECT (SELECT count(*) = 1 AND bool_and(backfilled AND acting_user_id IS NULL
            AND event_time = imported.date_created)
        FROM logs WHERE event_type = 215)
    AND CASE WHEN :'mode' = 'omitted' THEN
        (SELECT count(*) = 2 AND bool_and(logs.backfilled AND logs.acting_user_id IS NULL
                    AND logs.event_time = profile.date_joined AND profile.realm_id = imported.id)
            FROM logs JOIN zulip.zerver_userprofile AS profile ON profile.id = logs.modified_user_id
            WHERE logs.event_type = 101)
        AND (SELECT count(*) = 1 AND bool_and(logs.backfilled AND logs.acting_user_id IS NULL
                    AND NOT profile.is_active AND profile.realm_id = imported.id)
            FROM logs JOIN zulip.zerver_userprofile AS profile ON profile.id = logs.modified_user_id
            WHERE logs.event_type = 103)
        AND (SELECT count(*) = 4 AND bool_and(logs.event_last_message_id = :'last_message_id'::integer
                    AND NOT logs.backfilled AND logs.acting_user_id = logs.modified_user_id
                    AND stream.realm_id = imported.id AND profile.realm_id = imported.id)
            FROM logs
            JOIN zulip.zerver_stream AS stream ON stream.id = logs.modified_stream_id
            JOIN zulip.zerver_userprofile AS profile ON profile.id = logs.modified_user_id
            JOIN zulip.zerver_subscription AS subscription ON subscription.recipient_id = stream.recipient_id
                AND subscription.user_profile_id = profile.id
            WHERE logs.event_type = 301)
    ELSE NOT EXISTS (SELECT FROM logs WHERE event_type IN (101, 103, 301)) END
FROM imported;
SQL
    done
    for mode in defaults preferences; do
        cp -R "$scratch/import-source" "$scratch/import-settings-$mode"
        psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-source/realm.json" -v mode="$mode" <<'SQL' \
            >"$scratch/import-settings-$mode/realm.json"
WITH archive AS (
    SELECT pg_read_file(:'source')::jsonb AS data
), channels AS (
    SELECT jsonb_agg(
            CASE WHEN channel->>'name' = 'sandbox' THEN channel || '{"deactivated":true}'::jsonb
                ELSE channel END ORDER BY position
        ) AS rows,
        max((channel->>'id')::bigint) FILTER (WHERE channel->>'name' = 'sandbox') AS archived_id,
        max((channel->>'id')::bigint) FILTER (WHERE channel->>'name' = 'general') AS active_id
    FROM archive CROSS JOIN LATERAL jsonb_array_elements(data->'zerver_stream')
        WITH ORDINALITY AS streams(channel, position)
)
SELECT (CASE WHEN :'mode' = 'defaults' THEN (data - 'zerver_realmuserdefault') || '{"zerver_presencesequence":[]}'::jsonb
        ELSE jsonb_set(
            jsonb_set(data, '{zerver_realmuserdefault,0,web_home_view}', '"recent"'),
            '{zerver_realmuserdefault,0,email_address_visibility}', '4'
        ) || jsonb_build_object('zerver_presencesequence',
            jsonb_build_array(data->'zerver_presencesequence'->0 || '{"last_update_id":12}'::jsonb))
    END) || jsonb_build_object(
        'zerver_stream', channels.rows,
        'zerver_realm', jsonb_build_array(data->'zerver_realm'->0 || jsonb_build_object(
            'moderation_request_channel', archived_id,
            'signup_announcements_stream_id', archived_id,
            'new_stream_announcements_stream', active_id,
            'zulip_update_announcements_stream_id', active_id
        ))
    )
FROM archive CROSS JOIN channels;
SQL
        "$zulip_db" import-public-realm "settings-$mode" "$scratch/import-settings-$mode"
        psql -XAt -v ON_ERROR_STOP=1 -v mode="$mode" <<'SQL' | grep -Fx t
SELECT count(*) = 1 AND bool_and(
    realm.moderation_request_channel_id IS NULL AND realm.signup_announcements_stream_id IS NULL
    AND realm.new_stream_announcements_stream_id = channel.id
    AND realm.zulip_update_announcements_stream_id = channel.id
    AND CASE WHEN :'mode' = 'defaults' THEN
        preferences.email_address_visibility = 1 AND preferences.web_home_view = 'inbox'
        AND preferences.notification_sound = 'zulip' AND preferences.default_language = 'en'
        AND presence.last_update_id = 0
    ELSE preferences.email_address_visibility = 4 AND preferences.web_home_view = 'recent'
        AND presence.last_update_id = 12 END
)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_realmuserdefault AS preferences ON preferences.realm_id = realm.id
JOIN zulip.zerver_presencesequence AS presence ON presence.realm_id = realm.id
JOIN zulip.zerver_stream AS channel ON channel.realm_id = realm.id AND channel.name = 'general'
WHERE realm.string_id = 'settings-' || :'mode';
SQL
    done
    cp -R "$scratch/import-source" "$scratch/import-system-groups"
    psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-source/realm.json" <<'SQL' \
        >"$scratch/import-system-groups/realm.json"
WITH archive AS (
    SELECT pg_read_file(:'source')::jsonb AS data
), channels AS (
    SELECT jsonb_agg(
        CASE WHEN channel->>'name' = 'sandbox' THEN channel || '{"stream_post_policy":4}'::jsonb
            ELSE channel END ORDER BY position
    ) AS rows
    FROM archive CROSS JOIN LATERAL jsonb_array_elements(data->'zerver_stream')
        WITH ORDINALITY AS streams(channel, position)
), profiles AS (
    SELECT jsonb_agg(owner || jsonb_build_object(
        'id', (owner->>'id')::bigint + entry.number, 'full_name', entry.name, 'role', entry.role,
        'email', address.email, 'delivery_email', address.email, 'recipient_id', NULL,
        'date_joined', CASE WHEN entry.is_new THEN extract(epoch FROM clock_timestamp()) ELSE 0 END
    ) ORDER BY entry.number) AS rows
    FROM archive
    CROSS JOIN LATERAL (SELECT data->'zerver_userprofile'->0 AS owner) AS source_profile
    CROSS JOIN (VALUES
        (100, 'Administrator', 200, false),
        (101, 'Moderator', 300, false),
        (102, 'Full Member', 400, false),
        (103, 'New Member', 400, true),
        (104, 'Guest', 600, false)
    ) AS entry(number, name, role, is_new)
    CROSS JOIN LATERAL (SELECT format('member%s@example.test', entry.number) AS email) AS address
)
SELECT (data - ARRAY['zerver_usergroup', 'zerver_namedusergroup', 'zerver_usergroupmembership',
    'zerver_groupgroupmembership', 'zerver_realmauditlog']) || jsonb_build_object(
        'zerver_realm', jsonb_build_array(data->'zerver_realm'->0 || '{"waiting_period_threshold":10}'::jsonb),
        'zerver_stream', channels.rows,
        'zerver_userprofile', (data->'zerver_userprofile') || profiles.rows,
        'zerver_userprofile_mirrordummy', jsonb_build_array(
            data->'zerver_userprofile_mirrordummy'->0 || '{"date_joined":0}'::jsonb)
    )
FROM archive CROSS JOIN channels CROSS JOIN profiles;
SQL
    "$zulip_db" import-public-realm system-groups "$scratch/import-system-groups"
    psql -XAt -v ON_ERROR_STOP=1 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 8 AND bool_and(named.is_system_group AND named.date_created > now() - interval '1 hour')
FROM zulip.zerver_namedusergroup AS named JOIN zulip.zerver_realm AS realm ON realm.id = named.realm_id
WHERE realm.string_id = 'system-groups';

SELECT count(*) = 1 AND bool_and(owners.name = 'role:owners' AND everyone.name = 'role:everyone'
    AND members.name = 'role:members' AND moderators.name = 'role:moderators')
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_namedusergroup AS owners ON owners.usergroup_ptr_id = realm.can_manage_all_groups_id
JOIN zulip.zerver_namedusergroup AS everyone ON everyone.usergroup_ptr_id = realm.workplace_users_group_id
JOIN zulip.zerver_namedusergroup AS members ON members.usergroup_ptr_id = realm.can_create_groups_id
JOIN zulip.zerver_stream AS channel ON channel.realm_id = realm.id AND channel.name = 'sandbox'
JOIN zulip.zerver_namedusergroup AS moderators ON moderators.usergroup_ptr_id = channel.can_send_message_group_id
WHERE realm.string_id = 'system-groups';

WITH user_groups AS (
    SELECT profile.full_name, array_agg(named.name ORDER BY named.name) AS groups
    FROM zulip.zerver_realm AS realm
    JOIN zulip.zerver_userprofile AS profile ON profile.realm_id = realm.id
    JOIN zulip.zerver_usergroupmembership AS membership ON membership.user_profile_id = profile.id
    JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = membership.user_group_id
        AND named.realm_id = realm.id
    WHERE realm.string_id = 'system-groups'
    GROUP BY profile.id
)
SELECT count(*) = 7 AND bool_and(groups = CASE full_name
    WHEN 'Test Owner' THEN ARRAY['role:owners']
    WHEN 'Administrator' THEN ARRAY['role:administrators']
    WHEN 'Moderator' THEN ARRAY['role:moderators']
    WHEN 'Full Member' THEN ARRAY['role:fullmembers', 'role:members']
    WHEN 'New Member' THEN ARRAY['role:members']
    WHEN 'Guest' THEN ARRAY['role:everyone']
    ELSE ARRAY['role:fullmembers', 'role:members'] END::varchar[])
FROM user_groups;

SELECT count(*) FILTER (WHERE audit.event_type = 701) = 8
    AND count(*) FILTER (WHERE audit.event_type = 703 AND audit.modified_user_id IS NOT NULL) = 9
    AND count(*) FILTER (WHERE audit.event_type = 705 AND audit.extra_data ? 'subgroup_ids') = 6
    AND count(*) FILTER (WHERE audit.event_type = 707 AND audit.extra_data ? 'supergroup_ids') = 6
    AND bool_and(audit.acting_user_id IS NULL AND NOT audit.backfilled AND named.realm_id = realm.id)
FROM zulip.zerver_realmauditlog AS audit
JOIN zulip.zerver_realm AS realm ON realm.id = audit.realm_id
JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = audit.modified_user_group_id
WHERE realm.string_id = 'system-groups' AND audit.event_type IN (701, 703, 705, 707);
SQL
    for mode in plain syntax linkifiers; do
        cp -R "$scratch/import-source" "$scratch/import-markdown-$mode"
        if [ "$mode" != linkifiers ]; then
            psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-source/realm.json" <<'SQL' \
                >"$scratch/import-markdown-$mode/realm.json"
WITH archive AS (SELECT pg_read_file(:'source')::jsonb AS data)
SELECT data || jsonb_build_object('zerver_realmfilter', '[]'::jsonb, 'zerver_stream', (
    SELECT jsonb_agg(CASE WHEN channel->>'name' = 'general' THEN
        channel || '{"description":"توضیح کانال","rendered_description":""}'::jsonb
    ELSE channel END)
    FROM jsonb_array_elements(data->'zerver_stream') AS channel
))
FROM archive;
SQL
        fi
        psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-source/messages-000001.json" -v mode="$mode" <<'SQL' \
            >"$scratch/import-markdown-$mode/messages-000001.json"
WITH archive AS (SELECT pg_read_file(:'source')::jsonb AS data)
SELECT jsonb_set(data, '{zerver_message,0}',
    ((data->'zerver_message'->0) - ARRAY['realm', 'realm_id']) || jsonb_build_object(
    'content', CASE WHEN :'mode' = 'syntax' THEN '**Formatted message**' ELSE 'سلام، زولیپ!' END,
    'rendered_content', NULL, 'has_image', true, 'has_link', true
))
FROM archive;
SQL
        "$zulip_db" import-public-realm "markdown-$mode" "$scratch/import-markdown-$mode"
        psql -XAt -v ON_ERROR_STOP=1 -v mode="$mode" <<'SQL' | grep -Fx t
SELECT count(*) = 1 AND bool_and(CASE :'mode' WHEN 'plain' THEN
    rendered_content = '<p>سلام، زولیپ!</p>' AND NOT has_image AND NOT has_link AND rendered_content_version = 1
    AND EXISTS (SELECT FROM zulip.zerver_stream AS channel WHERE channel.realm_id = realm.id
        AND channel.name = 'general' AND channel.rendered_description = '<p>توضیح کانال</p>')
    WHEN 'syntax' THEN rendered_content = '<p><strong>Formatted message</strong></p>'
        AND NOT has_image AND NOT has_link AND rendered_content_version = 1
    ELSE rendered_content IS NULL END)
FROM zulip.zerver_message AS message
JOIN zulip.zerver_realm AS realm ON realm.id = message.realm_id
WHERE realm.string_id = 'markdown-' || :'mode';
SQL
    done
    createdb --template=account_export_fixture audit_nested_fixture
    PGDATABASE=audit_nested_fixture psql -X -v ON_ERROR_STOP=1 <<'SQL'
WITH parent_group AS (
    INSERT INTO zulip.zerver_usergroup (realm_id) VALUES (21) RETURNING id
), linked AS (
    INSERT INTO zulip.zerver_groupgroupmembership (supergroup_id, subgroup_id)
    SELECT parent_group.id, role_group.usergroup_ptr_id FROM parent_group
    CROSS JOIN zulip.zerver_namedusergroup AS role_group
    WHERE role_group.realm_id = 21 AND role_group.name = 'role:owners'
)
UPDATE zulip.zerver_realm SET workplace_users_group_id = parent_group.id, deactivated = true
FROM parent_group WHERE zerver_realm.id = 21;
UPDATE zulip.zerver_userprofile SET email_address_visibility=1
WHERE realm_id=21 AND delivery_email='hidden@private.example.test';
WITH bot AS (
    INSERT INTO zulip.zerver_userprofile
    SELECT profile.* FROM zulip.zerver_userprofile AS owner
    CROSS JOIN LATERAL jsonb_populate_record(NULL::zulip.zerver_userprofile,
        to_jsonb(owner) || jsonb_build_object(
            'id', nextval('zulip.zerver_userprofile_id_seq'), 'uuid', gen_random_uuid(),
            'email', 'archive-bot@example.test', 'delivery_email', 'archive-bot@example.test',
            'full_name', 'Archive test bot', 'api_key', replace(gen_random_uuid()::text, '-', ''),
            'email_address_visibility', 1, 'is_bot', true, 'bot_type', 1, 'bot_owner_id', 61,
            'role', 400
        )) AS profile WHERE owner.id = 61 RETURNING id
)
INSERT INTO zulip.zerver_subscription (user_profile_id, recipient_id, active, is_user_active, color, is_muted, pin_to_top)
SELECT bot.id, s.recipient_id, true, true, '#c2c2c2', false, false
FROM bot CROSS JOIN zulip.zerver_stream AS s WHERE s.realm_id = 21 AND s.name = 'general';
SQL
    PGDATABASE=audit_nested_fixture "$zulip_db" export-public-realm '' "$scratch/no-uploads" "$scratch/no-avatars" \
        "$scratch/import-avatar-salt" "$scratch/import-nested-audit.tar.gz"
    "$zulip_db" unpack-realm "$scratch/import-nested-audit.tar.gz" "$scratch/import-nested-audit"
    PGDATABASE=audit_nested_fixture "$zulip_db" import-public-realm nested-import "$scratch/import-nested-audit"
    PGDATABASE=audit_nested_fixture psql -XAt -v ON_ERROR_STOP=1 <<'SQL' | grep -Fx t
SELECT count(*) = 1 AND bool_and(audit.extra_data = '{"import_source":"zulip","10":{"11":
    {"100":1,"200":0,"300":0,"400":1,"600":0,"workplace_users":1,"non_workplace_users":1},"12":1}}')
FROM zulip.zerver_realmauditlog AS audit JOIN zulip.zerver_realm AS realm ON realm.id = audit.realm_id
WHERE realm.string_id='nested-import' AND audit.event_type=229;
SELECT count(*)=1 FROM zulip.zerver_stream AS s JOIN zulip.zerver_realm AS r ON r.id=s.realm_id
WHERE r.string_id='nested-import' AND r.deactivated AND s.name='sandbox' AND s.is_recently_active;
SQL
    dropdb audit_nested_fixture
    "$zulip_db" set-user-password imported 'OWNER@example.test' - <"$scratch/owner-password"
    psql -XAt -v ON_ERROR_STOP=1 <<'SQL' | grep -Fx t
SELECT u.password LIKE 'argon2$argon2id$%' AND u.password <> source.password
    AND (
        SELECT count(*) = 1 FROM zulip.zerver_realmauditlog AS a
        WHERE a.realm_id = r.id AND a.modified_user_id = u.id AND a.event_type = 122
            AND a.acting_user_id IS NULL
    )
FROM zulip.zerver_realm AS r
JOIN zulip.zerver_userprofile AS u ON u.realm_id = r.id
JOIN zulip.zerver_userprofile AS source ON source.id = 61
WHERE r.string_id = 'imported' AND u.delivery_email = 'Owner@example.test';
SQL
    for email in welcome-bot@zulip.com nonexistent@example.test; do
        if "$zulip_db" set-user-password system-test "$email" "$scratch/owner-password"; then
            echo "Expected the password command to reject a bot or missing account" >&2
            exit 1
        fi
    done
    printf 'short' >"$scratch/short-password"
    if "$zulip_db" set-user-password imported Owner@example.test "$scratch/short-password"; then
        echo "Expected the password command to reject a short password" >&2
        exit 1
    fi
    if "$zulip_db" import-public-realm imported "$scratch/import-source"; then
        echo "Expected the import to reject an existing organization" >&2
        exit 1
    fi
    cp -R "$scratch/import-source" "$scratch/bad-import"
    psql -XAt -v ON_ERROR_STOP=1 -v file="$scratch/import-source/messages-000001.json" <<'SQL' \
        >"$scratch/bad-import/messages-000001.json"
SELECT jsonb_set(pg_read_file(:'file')::jsonb, '{zerver_message,0,sender}', '2147483647'::jsonb);
SQL
    if "$zulip_db" import-public-realm invalid-import "$scratch/bad-import"; then
        echo "Expected the import to reject an unmapped sender" >&2
        exit 1
    fi
    test "$(psql -XAt -c "SELECT count(*) FROM zulip.zerver_realm WHERE string_id = 'invalid-import'")" = 0
    mkdir -p "$scratch/import-upload-source/21/fixture" "$scratch/import-upload-target"
    printf 'attachment payload\n' >"$scratch/import-upload-source/21/fixture/example.txt"
    psql -X -v ON_ERROR_STOP=1 <<'SQL' >/dev/null
SET search_path = pg_catalog, zulip;
WITH message AS (
    UPDATE zulip.zerver_message SET
        content = '[file](https://old.example.test/user_uploads/21/fixture/example.txt?download=1)',
        rendered_content = '<a href="/user_uploads/21/fixture/example.txt">file</a>'
            || '<img src="https://old.example.test/user_uploads/thumbnail/21/fixture/example.txt/840x560.webp?download=1">'
            || '<img src="/user_uploads/thumbnail/21/fixture/example.txt-other/840x560.webp">',
        edit_history = '[{"user_id":61,"prev_content":"[file](/user_uploads/21/fixture/example.txt)",'
            || '"prev_rendered_content":"<img src=\"/user_uploads/thumbnail/21/fixture/example.txt/840x560-anim.webp\">"}]',
        has_attachment = true
    WHERE realm_id = 21 AND content = 'Native visible message' RETURNING id
), attachment AS (
    INSERT INTO zulip.zerver_attachment
        (file_name, path_id, create_time, size, content_type, is_realm_public, is_web_public, owner_id, realm_id)
    VALUES ('example.txt', '21/fixture/example.txt', now(), 19, 'text/plain', true, true, 61, 21)
    RETURNING id
)
INSERT INTO zulip.zerver_attachment_messages (attachment_id, message_id)
SELECT attachment.id, message.id FROM attachment CROSS JOIN message;
SQL
    "$zulip_db" export-public-realm '' "$scratch/import-upload-source" "$scratch/no-avatars" \
        "$scratch/import-avatar-salt" "$scratch/import-uploads.tar.gz"
    "$zulip_db" unpack-realm "$scratch/import-uploads.tar.gz" "$scratch/import-uploads"
    # Converted archives can use zero for the first attachment.
    psql -XAt -v ON_ERROR_STOP=1 -v source="$scratch/import-uploads/attachment.json" <<'SQL' \
        >"$scratch/attachment-zero.json"
SELECT jsonb_set(pg_read_file(:'source')::jsonb, '{zerver_attachment,0,id}', '0');
SQL
    mv "$scratch/attachment-zero.json" "$scratch/import-uploads/attachment.json"
    if "$zulip_db" import-public-realm missing-local-root "$scratch/import-uploads"; then
        echo "Expected a storage root to be required for attachment import" >&2
        exit 1
    fi
    "$zulip_db" import-public-realm imported-with-upload "$scratch/import-uploads" "$scratch/import-upload-target"
    upload_path=$(
        psql -XAt -v ON_ERROR_STOP=1 <<'SQL'
SELECT a.path_id
FROM zulip.zerver_attachment AS a
JOIN zulip.zerver_realm AS r ON r.id = a.realm_id
JOIN zulip.zerver_attachment_messages AS link ON link.attachment_id = a.id
JOIN zulip.zerver_message AS m ON m.id = link.message_id AND m.realm_id = r.id
JOIN zulip.zerver_userprofile AS u ON u.id = a.owner_id AND u.realm_id = r.id
WHERE r.string_id = 'imported-with-upload'
    AND u.id <> 61 AND m.has_attachment AND a.is_realm_public AND NOT a.is_web_public
    AND m.content = '[file](/user_uploads/' || a.path_id || '?download=1)'
    AND m.rendered_content = '<a href="/user_uploads/' || a.path_id || '">file</a>'
        || '<img src="/user_uploads/thumbnail/' || a.path_id || '/840x560.webp?download=1">'
        || '<img src="/user_uploads/thumbnail/21/fixture/example.txt-other/840x560.webp">'
    AND (m.edit_history::jsonb->0->>'prev_rendered_content') =
        '<img src="/user_uploads/thumbnail/' || a.path_id || '/840x560-anim.webp">'
    AND (m.edit_history::jsonb->0->>'user_id')::integer = u.id
    AND m.edit_history::jsonb->0->>'prev_content' = '[file](/user_uploads/' || a.path_id || ')';
SQL
    )
    [[ "$upload_path" =~ ^[0-9]+/import/[[:alnum:]]{24}/example\.txt$ ]]
    cmp "$scratch/import-upload-source/21/fixture/example.txt" "$scratch/import-upload-target/$upload_path"
    if "$zulip_db" import-public-realm imported-with-upload "$scratch/import-uploads" "$scratch/import-upload-target"; then
        echo "Expected a conflicting attachment import to roll back" >&2
        exit 1
    fi
    test "$(find "$scratch/import-upload-target" -mindepth 1 -maxdepth 1 | wc -l)" = 1
    cmp "$scratch/import-upload-source/21/fixture/example.txt" "$scratch/import-upload-target/$upload_path"
    unset PGDATABASE ZULIP_SYSTEM_BOT_REALM

    createdb --template=second_server media_export_fixture
    psql -X -v ON_ERROR_STOP=1 -d media_export_fixture <<'SQL'
UPDATE zulip.zerver_userprofile SET avatar_source = 'U', avatar_version = 7 WHERE id = 61;
UPDATE zulip.zerver_userprofile SET avatar_source = 'U', avatar_version = 3
    WHERE email = 'welcome-bot@zulip.com';
INSERT INTO zulip.zerver_realmemoji (name, file_name, is_animated, deactivated, author_id, realm_id)
VALUES ('media-fixture', 'fixture-media.png', false, false, 61, 21);
SQL
    printf '%s' 'fixture-avatar-salt' >"$scratch/avatar-salt"
    owner_hash=$(
        psql -XAt -d media_export_fixture <<'SQL'
SELECT left(encode(sha256(convert_to('61:7:fixture-avatar-salt', 'UTF8')), 'hex'), 40);
SQL
    )
    bot_hash=$(
        psql -XAt -d media_export_fixture <<'SQL'
SELECT left(encode(sha256(convert_to(id || ':3:fixture-avatar-salt', 'UTF8')), 'hex'), 40)
FROM zulip.zerver_userprofile WHERE email = 'welcome-bot@zulip.com';
SQL
    )
    mkdir -p "$scratch/avatar-source/21/realm" "$scratch/avatar-source/21/emoji/images"
    printf '%s\n' 'owner avatar original' >"$scratch/avatar-source/21/$owner_hash.original"
    printf '%s\n' 'owner avatar resized' >"$scratch/avatar-source/21/$owner_hash.png"
    printf '%s\n' 'owner avatar medium' >"$scratch/avatar-source/21/$owner_hash-medium.png"
    printf '%s\n' 'system avatar' >"$scratch/avatar-source/21/$bot_hash.original"
    printf '%s\n' 'emoji rendered' >"$scratch/avatar-source/21/emoji/images/fixture-media.png"
    printf '%s\n' 'emoji original' >"$scratch/avatar-source/21/emoji/images/fixture-media.png.original"
    printf '%s\n' 'organization icon' >"$scratch/avatar-source/21/realm/icon.png"
    printf '%s\n' 'organization night logo original' >"$scratch/avatar-source/21/realm/night_logo.original"
    printf '%s\n' 'hidden icon entry' >"$scratch/avatar-source/21/realm/.staging"
    PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" export-realm-media '' "$scratch/avatar-source" "$scratch/avatar-salt" "$scratch/media"
    test "$(stat -c %a "$scratch/media")" = 700
    for file in "$owner_hash".{original,png} "$bot_hash.original"; do
        cmp "$scratch/avatar-source/21/$file" "$scratch/media/avatars/21/$file"
        test "$(stat -c %a "$scratch/media/avatars/21/$file")" = 600
    done
    test ! -e "$scratch/media/avatars/21/$owner_hash-medium.png"
    test ! -e "$scratch/media/realm_icons/21/.staging"
    for file in fixture-media.png fixture-media.png.original; do
        cmp "$scratch/avatar-source/21/emoji/images/$file" "$scratch/media/emoji/21/emoji/images/$file"
    done
    for file in icon.png night_logo.original; do
        cmp "$scratch/avatar-source/21/realm/$file" "$scratch/media/realm_icons/21/$file"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d media_export_fixture -v media="$scratch/media" <<'SQL' | grep -Fx t
WITH media AS (
    SELECT pg_read_file(:'media' || '/avatars/records.json')::jsonb AS avatars,
        pg_read_file(:'media' || '/emoji/records.json')::jsonb AS emoji,
        pg_read_file(:'media' || '/realm_icons/records.json')::jsonb AS icons
)
SELECT jsonb_array_length(avatars) = 3 AND jsonb_array_length(emoji) = 2 AND jsonb_array_length(icons) = 2
    AND (
        SELECT count(*) = 2 FROM jsonb_array_elements(avatars) a
        WHERE (a->>'user_profile_id')::integer = 61 AND (a->>'avatar_version')::integer = 7
            AND a->>'path' = a->>'s3_path' AND (a->>'size')::integer > 0
            AND jsonb_typeof(a->'last_modified') = 'number' AND a->'content_type' = 'null'::jsonb
    )
    AND emoji->0->>'path' = '21/emoji/images/fixture-media.png'
    AND emoji->1->>'path' = '21/emoji/images/fixture-media.png.original'
    AND (emoji->1->>'author')::integer = 61
    AND icons->0->>'s3_path' = '21/icon.png'
    AND icons->1->>'path' = '21/night_logo.original'
FROM media;
SQL
    PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" export-realm-media system-test "$scratch/avatar-source" "$scratch/avatar-salt" "$scratch/system-media"
    for category in avatars emoji realm_icons; do
        test "$(cat "$scratch/system-media/$category/records.json")" = '[]'
    done
    psql -X -v ON_ERROR_STOP=1 -d media_export_fixture <<'SQL'
INSERT INTO zulip.zerver_onboardingusermessage (realm_id, message_id, flags)
SELECT 21, id, 0 FROM zulip.zerver_message
WHERE content IN ('Native visible message', 'Native private message');
INSERT INTO zulip.zerver_realmexport (realm_id, type, status, date_requested, export_path)
VALUES (21, 1, 3, '2030-01-02T03:04:05Z', 'private/export/location');
SQL
    mkdir "$scratch/empty-uploads"
    PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" export-public-realm '' "$scratch/empty-uploads" "$scratch/avatar-source" \
        "$scratch/avatar-salt" "$scratch/public-realm.tar.gz"
    test "$(stat -c %a "$scratch/public-realm.tar.gz")" = 600
    "$zulip_db" unpack-realm "$scratch/public-realm.tar.gz" "$scratch/public-realm"
    PGDATABASE=media_export_fixture "$zulip_db" check-realm-import "$scratch/public-realm"
    test ! -e "$scratch/public-realm/message-metadata.json"
    cmp "$scratch/avatar-source/21/$owner_hash.original" \
        "$scratch/public-realm/avatars/21/$owner_hash.original"
    psql -XAt -v ON_ERROR_STOP=1 -d media_export_fixture \
        -v export="$scratch/public-realm" <<'SQL' | grep -Fx t
WITH archive AS (
    SELECT pg_read_file(:'export' || '/realm.json')::jsonb AS realm,
        pg_read_file(:'export' || '/stats.json')::jsonb AS stats,
        pg_read_file(:'export' || '/messages-000001.json')::jsonb AS messages
)
SELECT realm->>'import_source' = 'zulip'
    AND realm->'zerver_huddle' = '[]'::jsonb
    AND realm->'zerver_scheduledmessage' = '[]'::jsonb
    AND jsonb_array_length(realm->'zerver_onboardingusermessage') = 1
    AND realm->'zerver_onboardingusermessage'->0->'message' = (
        SELECT to_jsonb(id) FROM zulip.zerver_message WHERE content = 'Native visible message'
    )
    AND realm->'zerver_realmexport'->0->'status' = '6'::jsonb
    AND NOT (realm->'zerver_realmexport'->0 ? 'export_path')
    AND stats->'avatars_records' = '3'::jsonb
    AND stats->'realm'->'zerver_realmauditlog' = to_jsonb(jsonb_array_length(realm->'zerver_realmauditlog'))
    AND NOT EXISTS (
        SELECT FROM jsonb_array_elements(messages->'zerver_message') AS m
        WHERE m->>'content' = 'Native private message'
    )
FROM archive;
SQL
    ln -s "$scratch/avatar-salt" "$scratch/avatar-source/21/realm/link.png"
    if PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" export-realm-media '' "$scratch/avatar-source" "$scratch/avatar-salt" "$scratch/linked-media"; then
        echo "Expected the media export to reject a symbolic link" >&2
        exit 1
    fi
    test ! -e "$scratch/linked-media"
    if PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test \
        "$zulip_db" export-public-realm '' "$scratch/empty-uploads" "$scratch/avatar-source" \
        "$scratch/avatar-salt" "$scratch/linked-public-realm.tar.gz"; then
        echo "Expected the public archive to reject a symbolic link" >&2
        exit 1
    fi
    test ! -e "$scratch/linked-public-realm.tar.gz"

    rm "$scratch/avatar-source/21/realm/link.png"
    base64 -d >"$scratch/avatar-source/21/$owner_hash.original" <<'PNG'
iVBORw0KGgoAAAANSUhEUgAAABAAAAAQAQMAAAAlPW0iAAAAA1BMVEUAAP+KeNJXAAAADElEQVQI
12NgIA0AAAAwAAHHqoWOAAAAAElFTkSuQmCC
PNG
    cp "$scratch/avatar-source/21/$owner_hash.original" "$scratch/avatar-source/21/$owner_hash.png"
    cp "$scratch/avatar-source/21/$owner_hash.png" "$scratch/avatar-source/21/realm/icon.png"
    printf '%s' 'destination-avatar-salt' >"$scratch/import-media-salt"
    export PGDATABASE=media_export_fixture ZULIP_SYSTEM_BOT_REALM=system-test
    mkdir -p "$scratch/empty-uploads/21/fixture"
    cp "$scratch/import-upload-source/21/fixture/example.txt" "$scratch/empty-uploads/21/fixture/example.txt"
    psql -X -v ON_ERROR_STOP=1 <<'SQL'
SET search_path = pg_catalog, zulip;
UPDATE zulip.zerver_realm SET icon_source = 'U' WHERE id = 21;
UPDATE zulip.zerver_message
SET rendered_content = '<img src="/user_avatars/21/emoji/images/fixture-media.png">',
    has_attachment = true
WHERE realm_id = 21 AND content = 'Native visible message';
INSERT INTO zulip.zerver_reaction (emoji_code, emoji_name, reaction_type, user_profile_id, message_id)
SELECT e.id::text, e.name, 'realm_emoji', e.author_id, m.id
FROM zulip.zerver_realmemoji AS e JOIN zulip.zerver_message AS m ON m.realm_id = e.realm_id
WHERE e.name = 'media-fixture' AND m.content = 'Native visible message';
WITH attachment AS (
    INSERT INTO zulip.zerver_attachment
        (file_name, path_id, create_time, size, content_type, is_realm_public, is_web_public, owner_id, realm_id)
    VALUES ('example.txt', '21/fixture/example.txt', now(), 19, 'text/plain', true, false, 61, 21)
    RETURNING id
)
INSERT INTO zulip.zerver_attachment_messages (attachment_id, message_id)
SELECT a.id, m.id FROM attachment AS a CROSS JOIN zulip.zerver_message AS m
WHERE m.realm_id = 21 AND m.content = 'Native visible message';
SQL
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        base64 -d >"$scratch/avatar-source/21/emoji/images/animated.gif" <<'GIF'
R0lGODlhDAAMAPAAAP8AAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQADAAAACwAAAAADAAMAAAC
CoSPqcvtD6OclBUAIfkEAAwAAAAsAAAAAAwADACAAAD/AAAAAgqEj6nL7Q+jnJQVADs=
GIF
        cp "$scratch/avatar-source/21/emoji/images/animated.gif" \
            "$scratch/avatar-source/21/emoji/images/animated.gif.original"
        psql -X -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO zulip.zerver_realmemoji (name, file_name, is_animated, deactivated, author_id, realm_id)
VALUES ('animated', 'animated.gif', true, false, 61, 21);
SQL
    fi
    "$zulip_db" export-public-realm '' "$scratch/empty-uploads" "$scratch/avatar-source" \
        "$scratch/avatar-salt" "$scratch/import-media.tar.gz"
    "$zulip_db" unpack-realm "$scratch/import-media.tar.gz" "$scratch/import-media"
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" != 1 ]; then
        # A supplied medium variant can be imported without libvips.
        medium="$scratch/import-media/avatars/21/$owner_hash-medium.png"
        cp "$scratch/avatar-source/21/$owner_hash.png" "$medium"
        psql -XAt -v ON_ERROR_STOP=1 -v records="$scratch/import-media/avatars/records.json" \
            -v path="21/$owner_hash-medium.png" -v size="$(stat -c %s "$medium")" <<'SQL' >"$scratch/avatars-with-medium.json"
SELECT pg_read_file(:'records')::jsonb || jsonb_build_array(jsonb_build_object(
    'realm_id', 21, 'user_profile_id', 61, 'avatar_version', 7, 'path', :'path', 'size', :'size'::integer
));
SQL
        mv "$scratch/avatars-with-medium.json" "$scratch/import-media/avatars/records.json"
    fi
    mkdir "$scratch/restored-media" "$scratch/restored-files"
    "$zulip_db" import-public-realm media-imported "$scratch/import-media" "$scratch/restored-files" \
        "$scratch/restored-media" "$scratch/import-media-salt"
    read -r restored_id restored_hash restored_attachment < <(
        psql -XAt -F ' ' -v ON_ERROR_STOP=1 <<'SQL'
SELECT r.id,
    left(encode(sha256(convert_to(u.id || ':7:destination-avatar-salt', 'UTF8')), 'hex'), 40), a.path_id
FROM zulip.zerver_realm AS r
JOIN zulip.zerver_userprofile AS u ON u.realm_id = r.id
JOIN zulip.zerver_realmemoji AS e ON e.realm_id = r.id AND e.author_id = u.id
JOIN zulip.zerver_message AS m ON m.realm_id = r.id
JOIN zulip.zerver_reaction AS reaction ON reaction.message_id = m.id AND reaction.emoji_code = e.id::text
JOIN zulip.zerver_attachment_messages AS link ON link.message_id = m.id
JOIN zulip.zerver_attachment AS a ON a.id = link.attachment_id AND a.realm_id = r.id
WHERE r.string_id = 'media-imported' AND r.icon_source = 'U' AND u.id <> 61
    AND u.avatar_source = 'U' AND u.avatar_version = 7 AND e.name = 'media-fixture'
    AND m.rendered_content = '<img src="/user_avatars/' || r.id || '/emoji/images/fixture-media.png">';
SQL
    )
    test "$restored_hash" != "$owner_hash"
    restored="$scratch/restored-media/$restored_id"
    for suffix in .original .png; do
        cmp "$scratch/avatar-source/21/$owner_hash$suffix" "$restored/$restored_hash$suffix"
    done
    cmp "$scratch/avatar-source/21/realm/icon.png" "$restored/realm/icon.png"
    cmp "$scratch/avatar-source/21/emoji/images/fixture-media.png" "$restored/emoji/images/fixture-media.png"
    cmp "$scratch/empty-uploads/21/fixture/example.txt" "$scratch/restored-files/$restored_attachment"
    test ! -e "$restored/$bot_hash.original"
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        # PNG stores width and height in network byte order in its IHDR chunk.
        test "$(od -An -tx1 -j16 -N8 "$restored/$restored_hash-medium.png" | tr -d ' \n')" = 000001f4000001f4
        test "$(od -An -tx1 -j16 -N8 "$restored/emoji/images/still/animated.png" | tr -d ' \n')" = 0000000c0000000c
        cmp "$scratch/avatar-source/21/emoji/images/animated.gif" "$restored/emoji/images/animated.gif"
    else
        cmp "$medium" "$restored/$restored_hash-medium.png"
    fi
    if "$zulip_db" import-public-realm media-imported "$scratch/import-media" "$scratch/restored-files" \
        "$scratch/restored-media" "$scratch/import-media-salt"; then
        echo "Expected a conflicting media import to roll back" >&2
        exit 1
    fi
    test "$(find "$scratch/restored-media" -mindepth 1 -maxdepth 1 | wc -l)" = 1
    test "$(find "$scratch/restored-files" -mindepth 1 -maxdepth 1 | wc -l)" = 1
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        cp -R "$scratch/import-media" "$scratch/import-avatar-original"
        psql -XAt -v ON_ERROR_STOP=1 -v records="$scratch/import-media/avatars/records.json" <<'SQL' \
            >"$scratch/import-avatar-original/avatars/records.json"
SELECT jsonb_agg(item || '{"size":""}'::jsonb)
FROM jsonb_array_elements(pg_read_file(:'records')::jsonb) AS item
WHERE item->>'path' LIKE '%.original';
SQL
        rm -- "$scratch/import-avatar-original/avatars/21/$owner_hash.png"
        mkdir "$scratch/restored-avatar-original" "$scratch/restored-avatar-original-files"
        "$zulip_db" import-public-realm avatar-original "$scratch/import-avatar-original" \
            "$scratch/restored-avatar-original-files" "$scratch/restored-avatar-original" "$scratch/import-media-salt"
        read -r original_realm_id original_avatar_hash < <(
            psql -XAt -F ' ' -v ON_ERROR_STOP=1 <<'SQL'
SELECT realm.id, left(encode(sha256(convert_to(u.id || ':7:destination-avatar-salt', 'UTF8')), 'hex'), 40)
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_userprofile AS u ON u.realm_id = realm.id
WHERE realm.string_id = 'avatar-original' AND u.avatar_source = 'U' AND u.avatar_version = 7;
SQL
        )
        base="$scratch/restored-avatar-original/$original_realm_id/$original_avatar_hash"
        cmp "$scratch/avatar-source/21/$owner_hash.original" "$base.original"
        test "$(od -An -tx1 -j16 -N8 "$base.png" | tr -d ' \n')" = 0000006400000064
        test "$(od -An -tx1 -j16 -N8 "$base-medium.png" | tr -d ' \n')" = 000001f4000001f4

        cp -R "$scratch/import-media" "$scratch/import-emoji-originals"
        psql -XAt -v ON_ERROR_STOP=1 -v records="$scratch/import-media/emoji/records.json" <<'SQL' \
            >"$scratch/import-emoji-originals/emoji/records.json"
SELECT jsonb_agg(item)
FROM jsonb_array_elements(pg_read_file(:'records')::jsonb) AS item
WHERE item->>'path' NOT LIKE '%.original';
SQL
        psql -XAt -v ON_ERROR_STOP=1 -v file="$scratch/import-media/realm.json" <<'SQL' \
            >"$scratch/import-emoji-originals/realm.json"
WITH archive AS (SELECT pg_read_file(:'file')::jsonb AS data)
SELECT jsonb_set(data, '{zerver_realmemoji}', (
    SELECT jsonb_agg(emoji - ARRAY['author', 'author_id'])
    FROM jsonb_array_elements(data->'zerver_realmemoji') AS emoji
))
FROM archive;
SQL
        rm -- "$scratch/import-emoji-originals/emoji/21/emoji/images/fixture-media.png.original" \
            "$scratch/import-emoji-originals/emoji/21/emoji/images/animated.gif.original"
        mkdir "$scratch/restored-emoji-originals" "$scratch/restored-emoji-files"
        "$zulip_db" import-public-realm emoji-originals "$scratch/import-emoji-originals" \
            "$scratch/restored-emoji-files" "$scratch/restored-emoji-originals" "$scratch/import-media-salt"
        emoji_realm_id=$(psql -XAt -v ON_ERROR_STOP=1 <<'SQL'
SELECT realm.id FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_realmemoji AS emoji ON emoji.realm_id = realm.id
JOIN zulip.zerver_userprofile AS author ON author.id = emoji.author_id AND author.realm_id = realm.id
WHERE realm.string_id = 'emoji-originals' AND author.is_active AND author.role = 100
    AND emoji.name IN ('media-fixture', 'animated')
GROUP BY realm.id HAVING count(*) = 2;
SQL
        )
        for file in fixture-media.png animated.gif; do
            cmp "$scratch/avatar-source/21/emoji/images/$file" \
                "$scratch/restored-emoji-originals/$emoji_realm_id/emoji/images/$file.original"
        done
    fi
    unset PGDATABASE ZULIP_SYSTEM_BOT_REALM

    createdb --template=second_server upgrade_0803
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0803 \
        -f "$(dirname "$0")/seed_native_upgrade_0803.sql"
    createdb --template=upgrade_0803 upgrade_0800
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0800 \
        -f "$(dirname "$0")/seed_native_upgrade_0800.sql"
    createdb --template=upgrade_0800 upgrade_0798
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0798 \
        -f "$(dirname "$0")/seed_native_upgrade_0798.sql"
    createdb --template=upgrade_0798 upgrade_0797
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0797 \
        -f "$(dirname "$0")/seed_native_upgrade_0797.sql"
    createdb --template=upgrade_0797 upgrade_0792
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0792 \
        -f "$(dirname "$0")/seed_native_upgrade_0792.sql"
    createdb --template=upgrade_0792 upgrade_0791
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0791 \
        -c "DELETE FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0792_fix_animated_emoji_still_images'"
    createdb --template=upgrade_0791 upgrade_0788
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0788 \
        -f "$(dirname "$0")/seed_native_upgrade_0788.sql"
    createdb --template=upgrade_0788 upgrade_0780
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0780 \
        -f "$(dirname "$0")/seed_native_upgrade_0780.sql"
    createdb --template=upgrade_0780 upgrade_0772
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0772 \
        -f "$(dirname "$0")/seed_native_upgrade_0772.sql"
    createdb --template=upgrade_0772 upgrade_0770
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0770 \
        -f "$(dirname "$0")/seed_native_upgrade_0770.sql"
    createdb --template=upgrade_0770 upgrade_0769
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0769 \
        -f "$(dirname "$0")/seed_native_upgrade_0769.sql"
    createdb --template=upgrade_0769 upgrade_0762
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0762 \
        -f "$(dirname "$0")/seed_native_upgrade_0762.sql"
    createdb --template=upgrade_0762 upgrade_0756
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0756 \
        -f "$(dirname "$0")/seed_native_upgrade_0756.sql"
    createdb --template=upgrade_0756 upgrade_0750
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0750 \
        -f "$(dirname "$0")/seed_native_upgrade_0750.sql" \
        -c 'DELETE FROM zulip.zerver_pushdevice'
    createdb --template=upgrade_0750 upgrade_0747
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0747 \
        -f "$(dirname "$0")/seed_native_upgrade_0747.sql"
    createdb --template=upgrade_0747 upgrade_0743
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0743 \
        -f "$(dirname "$0")/seed_native_upgrade_0743.sql"
    createdb --template=upgrade_0743 upgrade_0739
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0739 \
        -f "$(dirname "$0")/seed_native_upgrade_0739.sql"
    createdb --template=upgrade_0739 upgrade_0733
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0733 \
        -f "$(dirname "$0")/seed_native_upgrade_0733.sql"
    createdb --template=upgrade_0733 upgrade_0728
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0728 \
        -f "$(dirname "$0")/seed_native_upgrade_0728.sql"
    createdb --template=upgrade_0728 upgrade_0718
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0718 \
        -f "$(dirname "$0")/seed_native_upgrade_0718.sql"
    createdb --template=upgrade_0718 upgrade_0716
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0716 \
        -f "$(dirname "$0")/seed_native_upgrade_0716.sql"
    createdb --template=upgrade_0716 upgrade_0709
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0709 \
        -f "$(dirname "$0")/seed_native_upgrade_0709.sql"
    createdb --template=upgrade_0709 upgrade_0701
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0701 \
        -f "$(dirname "$0")/seed_native_upgrade_0701.sql"
    createdb --template=upgrade_0701 upgrade_0697
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0697 \
        -f "$(dirname "$0")/seed_native_upgrade_0697.sql"
    createdb --template=upgrade_0697 upgrade_0695
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0695 \
        -f "$(dirname "$0")/seed_native_upgrade_0695.sql"
    createdb --template=upgrade_0695 upgrade_0689
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0689 \
        -f "$(dirname "$0")/seed_native_upgrade_0689.sql"
    createdb --template=upgrade_0689 upgrade_0684
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0684 \
        -f "$(dirname "$0")/seed_native_upgrade_0684.sql"
    createdb --template=upgrade_0684 upgrade_0679
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0679 \
        -f "$(dirname "$0")/seed_native_upgrade_0679.sql"
    createdb --template=upgrade_0679 upgrade_0671
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0671 \
        -f "$(dirname "$0")/seed_native_upgrade_0671.sql"
    createdb --template=upgrade_0671 upgrade_0663
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0663 \
        -f "$(dirname "$0")/seed_native_upgrade_0663.sql"
    createdb --template=upgrade_0663 upgrade_0659
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0659 \
        -f "$(dirname "$0")/seed_native_upgrade_0659.sql"
    createdb --template=upgrade_0659 upgrade_0648
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0648 \
        -f "$(dirname "$0")/seed_native_upgrade_0648.sql"
    createdb --template=upgrade_0648 upgrade_0640
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0640 \
        -f "$(dirname "$0")/seed_native_upgrade_0640.sql"
    createdb --template=upgrade_0640 upgrade_0631
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0631 \
        -f "$(dirname "$0")/seed_native_upgrade_0631.sql"
    createdb --template=upgrade_0631 upgrade_0631_backport
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0631_backport <<'SQL'
UPDATE zulip.zerver_userprofile SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
UPDATE zulip.zerver_preregistrationrealm SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
UPDATE zulip.zerver_realm SET default_language = 'zh-tw' WHERE default_language = 'zh-hant';
INSERT INTO zulip.django_migrations (app, name, applied)
VALUES ('zerver', '0639_zh_hant_tw_rename', '2024-12-10 15:49:00+00');
SQL
    createdb --template=upgrade_0631 upgrade_0628
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0628 \
        -f "$(dirname "$0")/seed_native_upgrade_0628.sql"
    createdb --template=upgrade_0628 upgrade_0622
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0622 \
        -f "$(dirname "$0")/seed_native_upgrade_0622.sql"
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        createdb --template=upgrade_0622 upgrade_image_backfill
        psql -X -v ON_ERROR_STOP=1 -d upgrade_image_backfill \
            -f "$(dirname "$0")/seed_native_upgrade_0622_images.sql"
    fi
    createdb --template=upgrade_0622 upgrade_0616
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0616 \
        -f "$(dirname "$0")/seed_native_upgrade_0616.sql"
    createdb --template=upgrade_0616 upgrade_0610
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0610 \
        -f "$(dirname "$0")/seed_native_upgrade_0610.sql"
    createdb --template=upgrade_0610 upgrade_0606
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0606 \
        -f "$(dirname "$0")/seed_native_upgrade_0606.sql"
    createdb --template=upgrade_0606 upgrade_0602
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0602 \
        -f "$(dirname "$0")/seed_native_upgrade_0602.sql"
    createdb --template=upgrade_0602 upgrade_0598
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0598 \
        -f "$(dirname "$0")/seed_native_upgrade_0598.sql"
    createdb --template=upgrade_0598 upgrade_0594
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0594 \
        -f "$(dirname "$0")/seed_native_upgrade_0594.sql"
    createdb --template=upgrade_0594 upgrade_0587
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0587 \
        -f "$(dirname "$0")/seed_native_upgrade_0587.sql"
    createdb --template=upgrade_0587 upgrade_0582
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0582 \
        -f "$(dirname "$0")/seed_native_upgrade_0582.sql"
    createdb --template=upgrade_0582 upgrade_0577
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0577 \
        -f "$(dirname "$0")/seed_native_upgrade_0577.sql"
    createdb --template=upgrade_0577 upgrade_0569
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0569 \
        -f "$(dirname "$0")/seed_native_upgrade_0569.sql"
    createdb --template=upgrade_0569 upgrade_0558
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0558 \
        -f "$(dirname "$0")/seed_native_upgrade_0558.sql"
    createdb --template=upgrade_0558 upgrade_0553
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0553 \
        -f "$(dirname "$0")/seed_native_upgrade_0553.sql"
    createdb --template=upgrade_0553 upgrade_0552_empty
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0552_empty <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0553_copy_emoji_images';
DELETE FROM zulip.zerver_realmemoji;
DELETE FROM zulip.zerver_realmauditlog WHERE event_type = 226;
SQL
    createdb --template=upgrade_0552_empty upgrade_0546
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0546 <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0547' AND '0552';
ALTER TABLE zulip.zerver_realm
    DROP COLUMN direct_message_initiator_group_id,
    DROP COLUMN direct_message_permission_group_id,
    ADD COLUMN private_message_policy smallint NOT NULL DEFAULT 1;
ALTER TABLE zulip.zerver_realm ALTER COLUMN private_message_policy DROP DEFAULT;
UPDATE zulip.zerver_realm SET private_message_policy = 2 WHERE string_id = 'upgrade-0792-peer';
ALTER TABLE zulip.zerver_realmuserdefault DROP COLUMN web_navigate_to_sent_message, DROP COLUMN web_channel_default_view;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN web_navigate_to_sent_message, DROP COLUMN web_channel_default_view;
SQL
    createdb --template=upgrade_0546 upgrade_0543_empty
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0543_empty <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0544' AND '0546';
ALTER TABLE zulip.zerver_attachment DROP COLUMN content_type;
ALTER TABLE zulip.zerver_archivedattachment DROP COLUMN content_type;
UPDATE zulip.zerver_userprofile SET avatar_source = 'G' WHERE avatar_source = 'U';
WITH old_model AS (
    UPDATE zulip.django_content_type SET model = 'huddle'
    WHERE (app_label, model) = ('zerver', 'directmessagegroup') RETURNING id
)
UPDATE zulip.auth_permission AS permission
SET name = replace(permission.name, 'direct message group', 'huddle'),
    codename = replace(permission.codename, 'directmessagegroup', 'huddle')
FROM old_model WHERE content_type_id = old_model.id;
SQL
    createdb --template=upgrade_0543_empty upgrade_0540
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0540 <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0541' AND '0543';
DROP TABLE zulip.zerver_onboardingusermessage;
DELETE FROM zulip.auth_permission WHERE content_type_id = (
    SELECT id FROM zulip.django_content_type WHERE (app_label, model) = ('zerver', 'onboardingusermessage')
);
DELETE FROM zulip.django_content_type WHERE (app_label, model) = ('zerver', 'onboardingusermessage');
ALTER TABLE zulip.zerver_preregistrationuser DROP COLUMN notify_referrer_on_join;
INSERT INTO zulip.zerver_preregistrationuser (
    email, full_name_validated, invited_at, realm_creation, password_required, status,
    invited_as, include_realm_default_subscriptions, realm_id
)
SELECT 'before-0543@example.test', false, clock_timestamp(), false, true, 0,
    400, true, id FROM zulip.zerver_realm WHERE string_id = '';
SQL
    createdb --template=upgrade_0540 upgrade_0535
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0535 <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0536' AND '0540';
ALTER TABLE zulip.zerver_message DROP COLUMN type;
ALTER TABLE zulip.zerver_archivedmessage DROP COLUMN type;
ALTER TABLE zulip.zerver_realm DROP COLUMN can_create_private_channel_group_id,
    ADD COLUMN create_private_stream_policy smallint NOT NULL DEFAULT 1
    CHECK (create_private_stream_policy >= 0);
ALTER TABLE zulip.zerver_realm ALTER COLUMN create_private_stream_policy DROP DEFAULT;
UPDATE zulip.zerver_realm SET create_private_stream_policy = CASE
    WHEN string_id = '' THEN 7 WHEN string_id = 'upgrade-0792-peer' THEN 2
    WHEN string_id = 'system-test' THEN 3 ELSE 4 END;
SQL
    createdb --template=upgrade_0535 upgrade_0531
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0531 \
        -f "$(dirname "$0")/seed_native_upgrade_0531.sql"
    createdb --template=upgrade_0531 upgrade_0530
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0530 \
        -f "$(dirname "$0")/seed_native_upgrade_0530.sql"
    createdb --template=upgrade_0530 upgrade_0524
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0524 \
        -f "$(dirname "$0")/seed_native_upgrade_0524.sql"
    createdb --template=upgrade_0524 upgrade_0518
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0518 \
        -f "$(dirname "$0")/seed_native_upgrade_0518.sql"
    createdb --template=upgrade_0518 upgrade_0515
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0515 \
        -f "$(dirname "$0")/seed_native_upgrade_0515.sql"
    createdb --template=upgrade_0515 upgrade_0511
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0511 \
        -f "$(dirname "$0")/seed_native_upgrade_0511.sql"
    createdb --template=upgrade_0511 upgrade_0509
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0509 \
        -f "$(dirname "$0")/seed_native_upgrade_0509.sql"
    createdb --template=upgrade_0509 upgrade_0508
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0508 \
        -f "$(dirname "$0")/seed_native_upgrade_0508.sql"
    createdb --template=upgrade_0508 upgrade_0504
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0504 \
        -f "$(dirname "$0")/seed_native_upgrade_0504.sql"
    createdb --template=upgrade_0504 upgrade_0502
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0502 \
        -f "$(dirname "$0")/seed_native_upgrade_0502.sql"
    createdb --template=upgrade_0502 upgrade_0500
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0500 \
        -f "$(dirname "$0")/seed_native_upgrade_0500.sql"
    createdb --template=upgrade_0500 upgrade_0497
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0497 \
        -f "$(dirname "$0")/seed_native_upgrade_0497.sql"
    createdb --template=upgrade_0497 upgrade_0494
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0494 \
        -f "$(dirname "$0")/seed_native_upgrade_0494.sql"
    createdb --template=upgrade_0494 upgrade_0490
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0490 \
        -f "$(dirname "$0")/seed_native_upgrade_0490.sql"
    createdb --template=upgrade_0490 upgrade_0486
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0486 \
        -f "$(dirname "$0")/seed_native_upgrade_0486.sql"
    createdb --template=upgrade_0486 upgrade_0483
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0483 \
        -f "$(dirname "$0")/seed_native_upgrade_0483.sql"
    createdb --template=upgrade_0483 upgrade_0480
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0480 \
        -f "$(dirname "$0")/seed_native_upgrade_0480.sql"
    createdb --template=upgrade_0480 upgrade_0478
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0478 \
        -f "$(dirname "$0")/seed_native_upgrade_0478.sql"
    createdb --template=upgrade_0478 upgrade_0475
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0475 \
        -f "$(dirname "$0")/seed_native_upgrade_0475.sql"
    createdb --template=upgrade_0475 upgrade_0471
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0471 \
        -f "$(dirname "$0")/seed_native_upgrade_0471.sql"
    createdb --template=upgrade_0471 upgrade_0468
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0468 \
        -f "$(dirname "$0")/seed_native_upgrade_0468.sql"
    createdb --template=upgrade_0468 upgrade_0464
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0464 \
        -f "$(dirname "$0")/seed_native_upgrade_0464.sql"
    createdb --template=upgrade_0464 upgrade_0461
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0461 \
        -f "$(dirname "$0")/seed_native_upgrade_0461.sql"
    createdb --template=upgrade_0461 upgrade_0460
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0460 \
        -f "$(dirname "$0")/seed_native_upgrade_0460.sql"
    createdb --template=upgrade_0460 upgrade_0459
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0459 \
        -f "$(dirname "$0")/seed_native_upgrade_0459.sql"
    createdb --template=upgrade_0459 upgrade_0458
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0458 \
        -f "$(dirname "$0")/seed_native_upgrade_0458.sql"
    createdb --template=upgrade_0458 upgrade_0456
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0456 \
        -f "$(dirname "$0")/seed_native_upgrade_0456.sql"
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        createdb --template=upgrade_0543_empty upgrade_0543
        psql -X -v ON_ERROR_STOP=1 -d upgrade_0543 <<'SQL'
WITH accounts AS (
    SELECT DISTINCT ON (realm.id) profile.id FROM zulip.zerver_userprofile AS profile
    JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
    WHERE realm.string_id IN ('', 'upgrade-0792-peer') AND profile.role = 100 AND NOT profile.is_bot
    ORDER BY realm.id, profile.id
)
UPDATE zulip.zerver_userprofile SET avatar_source = 'U', avatar_version = 6
WHERE id IN (SELECT id FROM accounts);
SQL
        createdb --template=upgrade_0552_empty upgrade_0552
        psql -X -v ON_ERROR_STOP=1 -d upgrade_0552 <<'SQL'
INSERT INTO zulip.zerver_realmemoji (id, name, file_name, is_animated, deactivated, realm_id, author_id)
SELECT fixture.id, fixture.name, fixture.file_name, fixture.animated, false, owner.realm_id, owner.id
FROM (SELECT id, realm_id FROM zulip.zerver_userprofile
      WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1) AS owner
CROSS JOIN (VALUES
    (552001, 'imported-0552', 'imported.gif', false),
    (552002, 'animation-0552', 'animation.jpg', true),
    (552003, 'missing-0552', 'missing.gif', true),
    (552004, 'corrupt-0552', 'corrupt.png', false)
) AS fixture(id, name, file_name, animated);
SQL
    fi
    createdb --template=upgrade_0558 upgrade_0557
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0557 <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0558_realmuserdefault_web_animate_image_previews_and_more';
ALTER TABLE zulip.zerver_realmuserdefault DROP COLUMN web_animate_image_previews;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN web_animate_image_previews;
UPDATE zulip.zerver_realmuserdefault SET dense_mode = true, web_font_size_px = 14, web_line_height_percent = 125;
UPDATE zulip.zerver_userprofile SET dense_mode = true, web_font_size_px = 14, web_line_height_percent = 125;
SQL
    createdb --template=upgrade_0716 upgrade_0714
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0714 <<'SQL'
BEGIN;
ALTER TABLE zulip.zerver_realm ALTER COLUMN can_set_topics_policy_group_id DROP NOT NULL;
UPDATE zulip.zerver_realm realm SET can_set_topics_policy_group_id = (
    SELECT usergroup_ptr_id FROM zulip.zerver_namedusergroup
    WHERE realm_id = realm.id AND is_system_group AND name = 'role:administrators'
) WHERE string_id = '';
UPDATE zulip.zerver_realm SET can_set_topics_policy_group_id = NULL WHERE string_id <> '';
DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND name IN ('0715_set_default_value_for_can_set_topics_policy_group', '0716_alter_realm_can_set_topics_policy_group');
COMMIT;
SQL
    createdb --template=upgrade_0770 conflict_0770
    psql -X -v ON_ERROR_STOP=1 -d conflict_0770 \
        -c 'ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_left_sidebar_show_avatars boolean'
    if PGDATABASE=conflict_0770 "$zulip_db" upgrade; then
        echo "Expected the 0770 upgrade to roll back after a late conflict" >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d conflict_0770 <<'SQL' | grep -Fx t
SELECT NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0771' AND '0803')
  AND (SELECT count(*) FROM zulip.zerver_realmemoji WHERE name LIKE '%owner-0771' AND author_id IS NULL) = 2
  AND EXISTS (SELECT FROM zulip.zerver_imageattachment WHERE path_id = 'phase6-0772/orphan-image.png')
  AND to_regclass('zulip.zerver_device') IS NULL
  AND EXISTS (SELECT FROM zulip.zerver_pushdevice WHERE push_account_id = 772)
  AND NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zilencer'
       AND name = '0068_add_remotepushdevice_token_id_and_more')
  AND EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
       AND table_name = 'zilencer_remotepushdevice' AND column_name = 'push_account_id')
  AND EXISTS (SELECT FROM zulip.zerver_realm WHERE giphy_rating = 2)
  AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE web_home_view = 'recent_topics')
  AND EXISTS (SELECT FROM zulip.zerver_usergroup WHERE id = 708002)
  AND EXISTS (SELECT FROM zulip.zerver_groupgroupmembership WHERE supergroup_id = 708002)
  AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip' AND table_name = 'zerver_realm'
       AND column_name = 'workplace_users_group_id')
  AND to_regclass('zulip.fixture_0788_live_profile') IS NOT NULL
  AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
       AND table_name = 'zerver_preregistrationuser' AND column_name = 'external_auth_id')
  AND EXISTS (SELECT FROM zulip.zerver_message AS message
       JOIN zulip.zerver_recipient AS recipient ON recipient.id = message.recipient_id
       WHERE message.subject = 'Upgrade 0797 fixture' AND message.content = 'preserve self' AND recipient.type = 1)
  AND to_regclass('zulip.fixture_0792_huddle_hash') IS NOT NULL
  AND EXISTS (SELECT FROM zulip.zerver_customprofilefield WHERE "order" = 901 AND name = 'Twitter')
  AND EXISTS (SELECT FROM zulip.zerver_namedusergroup WHERE name = 'upgrade-0792 foreign creator'
       AND creator_id IS NOT NULL)
  AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
       AND table_name = 'zerver_userprofile' AND column_name = 'is_deleted')
  AND (SELECT count(*) FROM zulip.zerver_recipient WHERE type = 1) = 3
  AND EXISTS (SELECT FROM zulip.zerver_message WHERE subject = 'Upgrade 0797 fixture'
       AND content = 'remove orphan live')
  AND (SELECT count(*) FROM zulip.zerver_pushdevicetoken WHERE ios_app_id = 'native.upgrade.0798') = 8
  AND (SELECT count(*) FROM zulip.zerver_realmauditlog WHERE extra_data ? 'upgrade_0798'
       AND extra_data ? 'realm_emoji') = 3
  AND (SELECT count(*) FROM zulip.zerver_message WHERE subject = 'Upgrade 0800 fixture') = 3
  AND (SELECT status FROM zulip.zerver_realmexport WHERE stats->>'fixture' = 'imported') = 3
  AND EXISTS (SELECT FROM zulip.zerver_draft WHERE topic = 'Upgrade 0800 fixture' AND recipient_id IS NOT NULL);
SQL
    unused_group=$(psql -XAt -d upgrade_0803 -c 'SELECT max(id) FROM zulip.zerver_usergroup')
    createdb --template=upgrade_0803 conflict_0803
    psql -X -v ON_ERROR_STOP=1 -d conflict_0803 \
        -c 'ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_left_sidebar_show_avatars boolean'
    if PGDATABASE=conflict_0803 "$zulip_db" upgrade; then
        echo "Expected the older upgrade to roll back after a late conflict" >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d conflict_0803 <<'SQL' | grep -Fx t
SELECT NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0804_backfill_user_created_audit_logs')
  AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE email = 'former@HTTPS://example.test')
  AND (SELECT count(*) FROM zulip.zerver_usertopic) = 5
  AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_stream' AND column_name = 'default_push_notifications');
SQL

    PGDATABASE=upgrade_0803 "$zulip_db" upgrade &
    first_pid=$!
    PGDATABASE=upgrade_0803 "$zulip_db" upgrade &
    second_pid=$!
    wait "$first_pid"
    wait "$second_pid"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0803 -v unused_group="$unused_group" <<'SQL' | diff -u <(printf '%s\n' t t t t t t t t) -
SELECT email = delivery_email FROM zulip.zerver_userprofile WHERE full_name = 'Former test user';
SELECT array_agg(a.event_type ORDER BY a.event_type) = ARRAY[101, 103]::smallint[]
    AND bool_and(a.event_type <> 101 OR a.event_time = p.date_joined)
FROM zulip.zerver_realmauditlog a JOIN zulip.zerver_userprofile p ON p.id = a.modified_user_id
WHERE p.full_name = 'Former test user' AND a.backfilled;
SELECT array_agg(a.event_type ORDER BY a.event_type) = ARRAY[101]::smallint[]
FROM zulip.zerver_realmauditlog a JOIN zulip.zerver_userprofile p ON p.id = a.modified_user_id
WHERE p.full_name = 'Inactive test user' AND a.backfilled;
SELECT array_agg(topic_name::text ORDER BY topic_name) =
    ARRAY['retain public access', 'retain recursive access'] FROM zulip.zerver_usertopic;
SELECT NOT EXISTS (SELECT FROM zulip.zerver_usergroup WHERE id = :'unused_group'::bigint)
    AND EXISTS (SELECT FROM zulip.zerver_stream AS s
        JOIN zulip.zerver_groupgroupmembership AS m ON m.supergroup_id = s.can_subscribe_group_id
        WHERE s.name = 'native private fixture');
SELECT NOT bool_or(default_push_notifications) FROM zulip.zerver_stream;
SELECT count(*) = 2 AND bool_and(search_tsvector IS NOT NULL) FROM zulip.zerver_message;
SELECT count(*) = 19 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0804' AND '0822';
SQL
    for database in second_server upgrade_0803; do
        psql -XAt -v ON_ERROR_STOP=1 -d "$database" <<'SQL' >"$scratch/$database-message-indexes"
SELECT indexdef FROM pg_indexes WHERE schemaname = 'zulip'
    AND tablename IN ('zerver_message', 'zerver_usertopic')
ORDER BY indexname;
SQL
    done
    diff -u "$scratch/second_server-message-indexes" "$scratch/upgrade_0803-message-indexes"
    PGDATABASE=upgrade_0803 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0803-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0803-status.json"

    PGDATABASE=upgrade_0800 "$zulip_db" upgrade
    PGDATABASE=upgrade_0800 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0800 <<'SQL' | diff -u <(printf '%s\n' t t t t t t t t) -
SELECT jsonb_object_agg(stats->>'fixture', status) =
    '{"imported":6,"available":3,"command line":3,"legacy command line":3}'::jsonb
FROM zulip.zerver_realmexport WHERE stats ? 'fixture';
SELECT count(*) = 1 AND bool_and(huddle_hash = 'fixture live group' AND recipient_id IS NOT NULL)
FROM zulip.zerver_huddle WHERE huddle_hash LIKE 'fixture % group';
SELECT array_agg(message.content) = ARRAY['retain live message'] AND count(receipt.id) = 1
FROM zulip.zerver_message AS message LEFT JOIN zulip.zerver_usermessage AS receipt ON receipt.message_id = message.id
WHERE message.subject = 'Upgrade 0800 fixture';
SELECT count(*) = 1 AND bool_and(recipient_id IS NULL)
FROM zulip.zerver_draft WHERE topic = 'Upgrade 0800 fixture';
SELECT NOT EXISTS (SELECT FROM zulip.zerver_archivedmessage WHERE subject = 'Upgrade 0800 fixture')
    AND NOT EXISTS (SELECT FROM zulip.zerver_recipient WHERE type = 2 AND type_id = -800);
SELECT NOT EXISTS (SELECT FROM zulip.zerver_scheduledmessage WHERE subject = 'remove delivered scheduled fixture')
    AND EXISTS (SELECT FROM zulip.zerver_attachment WHERE path_id = 'fixture/0800/schedule.txt')
    AND NOT EXISTS (SELECT FROM zulip.zerver_attachment_scheduled_messages AS link
        JOIN zulip.zerver_attachment AS attachment ON attachment.id = link.attachment_id
        WHERE attachment.path_id = 'fixture/0800/schedule.txt');
SELECT count(*) = 1 AND bool_and(NOT subscription.active)
FROM zulip.zerver_huddle AS huddle
JOIN zulip.zerver_subscription AS subscription ON subscription.recipient_id = huddle.recipient_id
WHERE huddle.huddle_hash = 'fixture live group';
SELECT count(*) = 22 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0801' AND '0822';
SQL
    PGDATABASE=upgrade_0800 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0800-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0800-status.json"

    PGDATABASE=upgrade_0798 "$zulip_db" upgrade
    PGDATABASE=upgrade_0798 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0798 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT array_agg(token ORDER BY token COLLATE "C") = ARRAY['aBcD30','aBcD40','aBcD50','aBcD60','aBcD70']::varchar[]
FROM zulip.zerver_pushdevicetoken WHERE ios_app_id = 'native.upgrade.0798';
SELECT jsonb_object_agg(extra_data->>'upgrade_0798', extra_data - 'upgrade_0798') =
    '{"added":{"added_emoji":8},"removed":{"deactivated_emoji":7},"unrelated":{"realm_emoji":{"old":7}}}'
FROM zulip.zerver_realmauditlog WHERE extra_data ? 'upgrade_0798';
SQL
    PGDATABASE=upgrade_0798 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0798-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0798-status.json"

    PGDATABASE=upgrade_0797 "$zulip_db" upgrade
    PGDATABASE=upgrade_0797 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0797 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT NOT EXISTS (SELECT FROM zulip.zerver_recipient WHERE type = 1)
  AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
                  AND table_name = 'zerver_userprofile' AND column_name = 'recipient_id')
  AND NOT EXISTS (SELECT FROM pg_extension WHERE extname = 'pgcrypto');
WITH preserved AS (
    SELECT recipient_id FROM zulip.zerver_message WHERE subject = 'Upgrade 0797 fixture'
        AND content IN ('preserve incoming', 'preserve outgoing')
    UNION ALL SELECT recipient_id FROM zulip.zerver_archivedmessage WHERE subject = 'Upgrade 0797 fixture'
    UNION ALL SELECT recipient_id FROM zulip.zerver_scheduledmessage WHERE subject = 'Upgrade 0797 fixture'
    UNION ALL SELECT recipient_id FROM zulip.zerver_draft WHERE topic = 'Upgrade 0797 fixture'
        AND content = 'preserve draft'
)
SELECT count(*) = 5
    AND bool_and(recipient_id = (SELECT recipient_id FROM zulip.zerver_subscription
                                 WHERE color = '#079700' AND is_muted))
FROM preserved;
SELECT h.group_size = 1 AND s.user_profile_id = message.sender_id AND receipt.flags = 2049
FROM zulip.zerver_message AS message
JOIN zulip.zerver_huddle AS h ON h.recipient_id = message.recipient_id
JOIN zulip.zerver_subscription AS s ON s.recipient_id = h.recipient_id
JOIN zulip.zerver_usermessage AS receipt ON receipt.message_id = message.id
WHERE message.subject = 'Upgrade 0797 fixture' AND message.content = 'preserve self';
SELECT NOT EXISTS (SELECT FROM zulip.zerver_message WHERE subject = 'Upgrade 0797 fixture'
                   AND content = 'remove orphan live')
  AND EXISTS (SELECT FROM zulip.zerver_draft WHERE topic = 'Upgrade 0797 fixture'
              AND content = 'retain orphan draft' AND recipient_id IS NULL);
SQL
    PGDATABASE=upgrade_0797 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0797-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0797-status.json"

    PGDATABASE=upgrade_0792 "$zulip_db" upgrade
    PGDATABASE=upgrade_0792 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0792 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT to_regclass('zulip.fixture_0792_huddle_hash') IS NULL
   AND to_regclass('zulip.fixture_0792_huddle_recipient') IS NULL
   AND to_regclass('zulip.fixture_0792_stream_recipient') IS NULL
   AND to_regclass('zulip.fixture_0792_huddle_composite') IS NOT NULL;
SELECT count(*) = 3 FROM pg_constraint WHERE contype = 'u' AND (
    (conrelid = 'zulip.zerver_huddle'::regclass
        AND conname IN ('zerver_huddle_huddle_hash_key', 'zerver_huddle_recipient_id_e3e1fadc_uniq'))
    OR (conrelid = 'zulip.zerver_stream'::regclass AND conname = 'zerver_stream_recipient_id_85263e1b_uniq')
);
SELECT array_agg(name ORDER BY "order") = ARRAY['X username','Twitter','Fixture account']::varchar[]
   AND array_agg(hint ORDER BY "order") = ARRAY['','upgrade 0792 custom','upgrade 0792 custom']::varchar[]
   AND array_agg(field_data ORDER BY "order") =
       ARRAY['{"subtype":"x"}','{"subtype": "twitter"}','{"subtype":"twitter"}']
FROM zulip.zerver_customprofilefield WHERE "order" BETWEEN 901 AND 903;
SELECT count(*) = 2 AND bool_and(CASE WHEN named.name = 'upgrade-0792 foreign creator'
    THEN named.creator_id IS NULL ELSE creator.realm_id = named.realm_id AND creator.id IS NOT NULL END)
FROM zulip.zerver_namedusergroup AS named
LEFT JOIN zulip.zerver_userprofile AS creator ON creator.id = named.creator_id
WHERE named.name IN ('upgrade-0792 foreign creator', 'upgrade-0792 local creator');
SELECT NOT is_deleted AND EXISTS (
    SELECT FROM information_schema.columns WHERE table_schema = 'zulip' AND table_name = 'zerver_userprofile'
    AND column_name = 'is_deleted' AND is_nullable = 'NO' AND column_default = 'false'
)
FROM zulip.zerver_userprofile WHERE delivery_email = 'peer-0792@example.test';
SQL
    PGDATABASE=upgrade_0792 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0792-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0792-status.json"

    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        avatars="$scratch/upgrade-0791-avatars"
        realm_id=$(
            psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0791 <<'SQL'
INSERT INTO zulip.zerver_realmemoji (name, file_name, is_animated, deactivated, author_id, realm_id)
SELECT 'legacy-0791', 'legacy.gif', false, false, id, realm_id
FROM zulip.zerver_userprofile WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1
RETURNING realm_id;
SQL
        )
        images="$avatars/$realm_id/emoji/images"
        mkdir -p "$images"
        base64 -d >"$images/legacy.gif" <<'GIF'
R0lGODlhDAAGAPAAAPBAMAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQADAAAACwAAAAADAAG
AAACB4SPqcvtrwoAIfkEAAwAAAAsAAAAAAwABgCAMEDwAAAAAgeEj6nL7a8KADs=
GIF
        if PGDATABASE=upgrade_0791 "$zulip_db" upgrade; then
            echo "Expected legacy emoji to require the local avatar directory" >&2
            exit 1
        fi
        PGDATABASE=upgrade_0791 "$zulip_db" upgrade "$avatars"
        test "$(od -An -tx1 -j16 -N8 "$images/still/legacy.png" | tr -d ' \n')" = 0000004000000040
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0791 \
            -c "SELECT is_animated FROM zulip.zerver_realmemoji WHERE name = 'legacy-0791'" | grep -Fx t
    fi
    PGDATABASE=upgrade_0791 "$zulip_db" upgrade
    PGDATABASE=upgrade_0791 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0791-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0791-status.json"

    PGDATABASE=upgrade_0788 "$zulip_db" upgrade
    PGDATABASE=upgrade_0788 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0788 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT to_regclass('zulip.fixture_0788_live_profile') IS NULL
   AND to_regclass('zulip.fixture_0788_archived_profile') IS NULL
   AND to_regclass('zulip.fixture_0788_live_pair') IS NOT NULL
   AND to_regclass('zulip.fixture_0788_archived_pair') IS NOT NULL;
SELECT external_auth_id IS NULL AND external_auth_method_name IS NULL
FROM zulip.zerver_preregistrationuser WHERE email = 'upgrade-0788-invite@example.test';
SELECT NOT EXISTS (SELECT FROM zulip.zerver_recipient WHERE type = 1)
  AND EXISTS (SELECT FROM zulip.zerver_message AS message
       JOIN zulip.zerver_recipient AS recipient ON recipient.id = message.recipient_id
       JOIN zulip.zerver_huddle AS huddle ON huddle.recipient_id = recipient.id
       JOIN zulip.zerver_usermessage AS receipt ON receipt.message_id = message.id
       WHERE message.subject = 'Upgrade 0797 fixture' AND message.content = 'preserve self'
       AND recipient.type = 3 AND huddle.group_size = 1 AND receipt.flags = 2049);
SQL
    PGDATABASE=upgrade_0788 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0788-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0788-status.json"

    PGDATABASE=upgrade_0780 "$zulip_db" upgrade
    PGDATABASE=upgrade_0780 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0780 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and(realm.media_preview_size = 100
    AND named.name = 'role:everyone' AND named.is_system_group AND named.realm_id = realm.id)
FROM zulip.zerver_realm AS realm
LEFT JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = realm.workplace_users_group_id;
SELECT pattern = 'legacy-(?P<id>[0-9]+)' AND url_template = 'https://example.test/legacy/{id}'
    AND example_input IS NULL AND reverse_template IS NULL AND alternative_url_templates = '[]'::jsonb
FROM zulip.zerver_realmfilter WHERE "order" = 780;
SELECT EXISTS (SELECT FROM zulip.zerver_usergroupmembership WHERE user_group_id = 708001)
   AND NOT EXISTS (SELECT FROM zulip.zerver_usergroup WHERE id = 708002)
   AND NOT EXISTS (SELECT FROM zulip.zerver_groupgroupmembership WHERE supergroup_id = 708002);
SELECT count(*) = 3 AND bool_and(column_default IS NULL AND is_nullable = 'NO')
FROM information_schema.columns WHERE table_schema = 'zulip' AND (
    (table_name = 'zerver_realm' AND column_name IN ('media_preview_size', 'workplace_users_group_id'))
    OR (table_name = 'zerver_realmfilter' AND column_name = 'alternative_url_templates')
);
SQL
    PGDATABASE=upgrade_0780 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0780-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0780-status.json"

    PGDATABASE=upgrade_0772 "$zulip_db" upgrade
    PGDATABASE=upgrade_0772 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0772 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT to_regclass('zulip.zerver_pushdevice') IS NULL
  AND to_regclass('zulip.zerver_device_user_id_0420cd51') IS NOT NULL
  AND to_regclass('zulip.zerver_device_user_push_token_id_idx') IS NOT NULL
  AND EXISTS (SELECT FROM zulip.zerver_pushdevicetoken WHERE token = 'retained-0772-legacy-token')
  AND (SELECT count(*) FROM zulip.zerver_device) = 0;
SELECT count(*) = 4 FROM pg_constraint WHERE conrelid = 'zulip.zerver_device'::regclass
AND conname IN ('zerver_device_pkey', 'push_key_id_lte_max_push_key_id',
    'zerver_device_push_key_id_check', 'zerver_device_user_id_0420cd51_fk_zerver_userprofile_id');
SELECT EXISTS (SELECT FROM zulip.zerver_realm WHERE gif_rating_policy = 2 AND default_avatar_source = 'J'
    AND rendered_description IS NULL AND rendered_description_version IS NULL)
  AND EXISTS (SELECT FROM zulip.zerver_realmuserdefault WHERE web_home_view = 'recent')
  AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE web_home_view = 'recent')
  AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE delivery_email = 'peer-0792@example.test'
              AND web_home_view = 'inbox');
SELECT count(*) = 2 AND bool_and(CASE column_name
    WHEN 'use_for_user_matching' THEN column_default = 'false'
    ELSE column_default IS NULL END)
FROM information_schema.columns WHERE table_schema = 'zulip' AND (
    (table_name = 'zerver_customprofilefield' AND column_name = 'use_for_user_matching')
    OR (table_name = 'zerver_realm' AND column_name = 'default_avatar_source')
);
SELECT EXISTS (SELECT FROM zulip.zilencer_remoterealm WHERE host = 'remote-0772.example.test'
    AND description = '' AND icon_url = '' AND invite_required AND NOT communities_directory_listing_requested)
  AND EXISTS (SELECT FROM pg_constraint WHERE conrelid = 'zulip.zilencer_remotepushdevice'::regclass
       AND conname = 'unique_remote_push_device_token_id_realm_remote_realm')
  AND to_regclass('zulip.zilencer_remoterealm_communities_directory_list_a1f2d6b1') IS NOT NULL;
SQL
    PGDATABASE=upgrade_0772 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0772-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0772-status.json"

    PGDATABASE=upgrade_0770 "$zulip_db" upgrade
    PGDATABASE=upgrade_0770 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0770 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*) = 3 AND bool_and(owner.role = 100 AND owner.realm_id = emoji.realm_id
    AND owner.is_active = (emoji.name = 'active-owner-0771'))
FROM zulip.zerver_realmemoji AS emoji
JOIN zulip.zerver_userprofile AS owner ON owner.id = emoji.author_id
WHERE emoji.name IN ('active-owner-0771', 'inactive-owner-0771', 'existing-owner-0771');
SELECT is_nullable = 'NO' FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_realmemoji' AND column_name = 'author_id';
SELECT array_agg(path_id ORDER BY path_id) = ARRAY['phase6-0772/archived-image.png', 'phase6-0772/live-image.png']
FROM zulip.zerver_imageattachment WHERE path_id LIKE 'phase6-0772/%';
SQL
    PGDATABASE=upgrade_0770 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0770-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0770-status.json"

    # Reconstruct missing emoji from historical audit records before repairing their still images.
    avatars="$scratch/upgrade-0769-avatars"
    mkdir "$avatars"
    if PGDATABASE=upgrade_0769 "$zulip_db" upgrade; then
        echo "Expected reconstructed emoji to require the local avatar directory" >&2
        exit 1
    fi
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        realm_id=$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0769 \
            -c "SELECT realm_id FROM zulip.zerver_realmemoji WHERE name = 'active-owner-0771'")
        images="$avatars/$realm_id/emoji/images"
        mkdir -p "$images"
        cp "$scratch/avatar-source/21/emoji/images/animated.gif" "$images/recovered.gif"
    fi
    PGDATABASE=upgrade_0769 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0769 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0769 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*) = 2 AND bool_and(owner.role = 100 AND owner.realm_id = emoji.realm_id
    AND owner.is_active = (emoji.id = 769001) AND emoji.is_animated = (emoji.id = 769001)
    AND emoji.deactivated = (emoji.id = 769001))
FROM zulip.zerver_realmemoji AS emoji
JOIN zulip.zerver_userprofile AS owner ON owner.id = emoji.author_id
WHERE (emoji.id, emoji.name, emoji.file_name) IN (
    (769001, 'recovered-0769', 'recovered.gif'), (769004, 'recovered-inactive-0769', 'fallback.png'));
SELECT NOT EXISTS (SELECT FROM zulip.zerver_realmemoji WHERE id = 769003 OR name = 'already-present-id-0769');
SQL
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        test "$(od -An -tx1 -j16 -N8 "$images/still/recovered.png" | tr -d ' \n')" = 0000004000000040
    fi
    PGDATABASE=upgrade_0769 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0769-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0769-status.json"

    avatars="$scratch/upgrade-0762-avatars"
    mkdir "$avatars"
    PGDATABASE=upgrade_0762 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0762 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0762 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((group_policy.is_system_group AND group_policy.name = 'role:everyone'
    AND group_policy.realm_id = stream.realm_id) IS TRUE)
FROM zulip.zerver_stream AS stream
LEFT JOIN zulip.zerver_namedusergroup AS group_policy ON group_policy.usergroup_ptr_id = stream.can_create_topic_group_id;
SELECT EXISTS (SELECT FROM zulip.zerver_realm WHERE gif_rating_policy = 4)
    AND EXISTS (SELECT FROM zulip.zerver_realm WHERE string_id = 'upgrade-0792-peer' AND gif_rating_policy = 1);
SELECT EXISTS (SELECT FROM zulip.zerver_userprofile
    WHERE third_party_api_state = '{"zoom":{"access_token":"synthetic-value"}}')
    AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE delivery_email = 'peer-0792@example.test'
        AND third_party_api_state = '{"zoom":null}');
SELECT EXISTS (SELECT FROM zulip.zerver_customprofilefield WHERE "order" = 761
    AND name = 'X username' AND field_data = '{"subtype":"x"}')
    AND EXISTS (SELECT FROM zulip.zerver_customprofilefield WHERE "order" = 762
        AND name = 'Other Twitter username' AND field_data = '{"subtype":"twitter"}');
SQL
    PGDATABASE=upgrade_0762 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0762-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0762-status.json"

    if PGDATABASE=upgrade_0756 "$zulip_db" upgrade "$avatars"; then
        echo "Expected the 0756 upgrade to reject a populated legacy push device table" >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0756 <<'SQL' | grep -Fx t
SELECT (SELECT max(substring(name FROM '^[0-9]{4}')) FROM zulip.django_migrations WHERE app = 'zerver') = '0756'
    AND EXISTS (SELECT FROM zulip.zerver_pushdevice WHERE push_public_key = 'legacy-fixture')
    AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
        AND table_name = 'zerver_userprofile' AND column_name = 'web_inbox_show_channel_folders');
SQL
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0756 -c 'DELETE FROM zulip.zerver_pushdevice'
    PGDATABASE=upgrade_0756 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0756 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0756 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and(send_channel_events_messages AND NOT owner_full_content_access)
FROM zulip.zerver_realm;
SELECT count(*) > 0 AND bool_and(web_inbox_show_channel_folders AND NOT is_imported_stub)
FROM zulip.zerver_userprofile;
SELECT count(*) > 0 AND bool_and(web_inbox_show_channel_folders) FROM zulip.zerver_realmuserdefault;
SELECT EXISTS (SELECT FROM zulip.zerver_preregistrationuser
    WHERE email = 'phase6-invite@example.test' AND NOT is_realm_importer);
SQL
    PGDATABASE=upgrade_0756 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0756-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0756-status.json"

    PGDATABASE=upgrade_0750 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0750 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0750 <<'SQL' | diff -u <(printf '%s\n' t t t) -
WITH memberships AS (
    SELECT f.group_id, f.user_id, f.subgroup_id, permission.id
    FROM public.phase6_0750_fixture f
    JOIN zulip.zerver_stream s ON s.id = ANY(f.stream_ids)
    CROSS JOIN LATERAL (VALUES (s.can_send_message_group_id), (s.can_subscribe_group_id)) AS permission(id)
)
SELECT count(*) = 4 AND count(DISTINCT id) = 4 AND count(*) FILTER (WHERE id = group_id) = 1
    AND bool_and(EXISTS (SELECT FROM zulip.zerver_usergroupmembership u
            WHERE u.user_group_id = memberships.id AND u.user_profile_id = memberships.user_id)
        AND EXISTS (SELECT FROM zulip.zerver_groupgroupmembership g
            WHERE g.supergroup_id = memberships.id AND g.subgroup_id = memberships.subgroup_id))
FROM memberships;
SELECT u.emojiset = 'google' AND defaults.emojiset = 'google'
FROM public.phase6_0750_fixture f JOIN zulip.zerver_userprofile u ON u.id = f.user_id
JOIN zulip.zerver_realmuserdefault defaults ON defaults.realm_id = f.realm_id;
SELECT to_regclass('zulip.zerver_usermessage_message_active_mobile_push_notification_idx') IS NOT NULL
    AND EXISTS (SELECT FROM pg_constraint WHERE conname = 'zerver_user_externalauth_uniq');
SQL
    PGDATABASE=upgrade_0750 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0750-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0750-status.json"

    PGDATABASE=upgrade_0747 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0747 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0747 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
WITH fixture AS (
    SELECT name, is_archived, realm_id, row_number() OVER (PARTITION BY realm_id ORDER BY "order") AS position
    FROM zulip.zerver_channelfolder WHERE name IN ('Alpha-phase6-upgrade', 'beta-phase6-upgrade', 'zeta-phase6-upgrade')
)
SELECT count(*) >= 3 AND bool_and(position = CASE name
    WHEN 'Alpha-phase6-upgrade' THEN 1
    WHEN 'beta-phase6-upgrade' THEN 2
    WHEN 'zeta-phase6-upgrade' THEN 3 END)
    AND count(*) FILTER (WHERE is_archived) = count(DISTINCT realm_id)
FROM fixture;
SELECT count(*) > 0 AND bool_and(welcome_message_custom_text = '') FROM zulip.zerver_realm;
SELECT NOT EXISTS (SELECT FROM zulip.zerver_multiuseinvite WHERE welcome_message_custom_text IS NOT NULL)
    AND NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser WHERE welcome_message_custom_text IS NOT NULL);
SELECT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_scheduledmessage' AND column_name = 'reminder_note' AND is_nullable = 'YES');
SQL
    PGDATABASE=upgrade_0747 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0747-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0747-status.json"

    ZULIP_NATIVE_REALM_CREATION_LINK_VALIDITY_DAYS=2 PGDATABASE=upgrade_0743 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0743 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0743 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) > 0 AND bool_and(web_left_sidebar_show_channel_folders) FROM zulip.zerver_userprofile;
SELECT count(*) > 0 AND bool_and(web_left_sidebar_show_channel_folders) FROM zulip.zerver_realmuserdefault;
SELECT to_regclass('zulip.confirmation_realmcreationkey') IS NULL
    AND to_regclass('zulip.unique_realm_folder_name_when_not_archived') IS NOT NULL
    AND (SELECT character_maximum_length = 60 FROM information_schema.columns
        WHERE table_schema = 'zulip' AND table_name = 'zerver_channelfolder' AND column_name = 'name');
SELECT count(*) = 2 AND bool_and(c.type = 11 AND s.status = 0 AND c.date_sent = s.date_created
    AND c.expiry_date - c.date_sent = interval '48 hours'
    AND s.presume_email_valid = (c.confirmation_key = 'phase6-0743-link'))
FROM zulip.confirmation_confirmation c
JOIN zulip.django_content_type ct ON ct.id = c.content_type_id
JOIN zulip.zerver_realmcreationstatus s ON s.id = c.object_id
WHERE c.confirmation_key IN ('phase6-0743-link', 'phase6-0743-unverified')
    AND ct.app_label = 'zerver' AND ct.model = 'realmcreationstatus';
SELECT count(*) = 4 FROM zulip.auth_permission p
JOIN zulip.django_content_type ct ON ct.id = p.content_type_id
WHERE ct.app_label = 'zerver' AND ct.model = 'realmcreationstatus';
SQL
    PGDATABASE=upgrade_0743 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0743-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0743-status.json"

    if ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT= PGDATABASE=upgrade_0739 "$zulip_db" upgrade "$avatars"; then
        echo "Expected the upgrade to require the legacy push redaction setting" >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0739 <<'SQL' | grep -Fx t
SELECT (SELECT max(substring(name FROM '^[0-9]{4}')) FROM zulip.django_migrations WHERE app = 'zerver') = '0739'
    AND (SELECT count(*) FROM zulip.zerver_pushdevicetoken WHERE kind = 1 AND lower(token) = 'a739') = 2;
SQL
    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=true PGDATABASE=upgrade_0739 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0739 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0739 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 1 AND bool_and(token = 'A739' AND last_updated = timestamptz '2025-07-27 11:00:00+00')
FROM zulip.zerver_pushdevicetoken WHERE kind = 1 AND lower(token) = 'a739';
SELECT count(*) = 2 FROM zulip.zerver_pushdevicetoken WHERE kind = 2 AND lower(token) = 'f739';
SELECT count(*) > 0 AND bool_and(require_e2ee_push_notifications) FROM zulip.zerver_realm;
SELECT to_regclass('zulip.zerver_usermessage_is_private_unread_message_id') IS NOT NULL;
SQL
    PGDATABASE=upgrade_0739 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0739-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0739-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0733 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0733 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0733 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*) > 0 AND bool_and((named.name = 'role:nobody' AND named.is_system_group
    AND named.realm_id = stream.realm_id) IS TRUE)
FROM zulip.zerver_stream stream
LEFT JOIN zulip.zerver_namedusergroup named ON named.usergroup_ptr_id = stream.can_delete_own_message_group_id;
SELECT count(*) > 0 AND bool_and((named.name = 'role:moderators' AND named.is_system_group
    AND base.realm_id = realm.id) IS TRUE)
FROM zulip.zerver_realm realm
LEFT JOIN zulip.zerver_usergroup base ON base.id = realm.can_set_delete_message_policy_group_id
LEFT JOIN zulip.zerver_namedusergroup named ON named.usergroup_ptr_id = base.id;
SELECT count(*) > 0 AND bool_and(NOT require_e2ee_push_notifications) FROM zulip.zerver_realm;
SQL
    PGDATABASE=upgrade_0733 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0733-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0733-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0728 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0728 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0728 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.name = 'role:nobody' AND named.is_system_group
    AND named.realm_id = stream.realm_id) IS TRUE)
FROM zulip.zerver_stream stream
LEFT JOIN zulip.zerver_namedusergroup named ON named.usergroup_ptr_id = stream.can_delete_any_message_group_id;
SELECT to_regclass('zulip.zerver_pushdevice') IS NULL AND to_regclass('zulip.zerver_device') IS NOT NULL;
SELECT count(*) = 2 FROM pg_constraint WHERE conrelid = 'zulip.zerver_externalauthid'::regclass
AND conname IN ('zerver_externalauthid_uniq', 'zerver_user_externalauth_uniq');
SELECT count(*) = 4 FROM zulip.auth_permission p
JOIN zulip.django_content_type ct ON ct.id = p.content_type_id
WHERE ct.app_label = 'zerver' AND ct.model = 'externalauthid';
SQL
    PGDATABASE=upgrade_0728 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0728-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0728-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0718 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0718 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0718 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.name = 'role:nobody' AND named.is_system_group
    AND named.realm_id = stream.realm_id) IS TRUE)
FROM zulip.zerver_stream stream
CROSS JOIN LATERAL (VALUES (stream.can_move_messages_within_channel_group_id),
    (stream.can_move_messages_out_of_channel_group_id), (stream.can_resolve_topics_group_id)) AS policies(group_id)
LEFT JOIN zulip.zerver_namedusergroup named ON named.usergroup_ptr_id = policies.group_id;
SELECT count(*) > 0 AND bool_and(web_left_sidebar_unreads_count_summary) FROM zulip.zerver_userprofile;
SELECT count(*) > 0 AND bool_and(web_left_sidebar_unreads_count_summary) FROM zulip.zerver_realmuserdefault;
SELECT count(*) = 10 FROM zulip.django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0719' AND '0728';
SQL
    PGDATABASE=upgrade_0718 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0718-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0718-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0716 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0716 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0716 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) > 0 AND bool_and(topics_policy = 1) FROM zulip.zerver_stream;
SELECT count(*) = 1 AND bool_and(column_default IS NULL AND is_nullable = 'NO' AND data_type = 'smallint')
FROM information_schema.columns WHERE table_schema = 'zulip' AND table_name = 'zerver_stream'
    AND column_name = 'topics_policy';
WITH messages AS (
    SELECT subject, content FROM zulip.zerver_message
    UNION ALL SELECT subject, content FROM zulip.zerver_archivedmessage
    UNION ALL SELECT subject, content FROM zulip.zerver_scheduledmessage
)
SELECT count(*) FILTER (WHERE content != 'Preserve channel topic') = 3
    AND count(*) FILTER (WHERE content = 'Preserve channel topic') = 3
    AND bool_and(subject = CASE WHEN content = 'Preserve channel topic' THEN 'Channel topic' ELSE chr(7) END)
FROM messages WHERE content IN ('preserve self', 'preserve archived', 'preserve scheduled', 'Preserve channel topic');
SELECT count(*) = 1 AND bool_and(message.content = 'preserve self')
FROM zulip.fts_update_log queue JOIN zulip.zerver_message message ON message.id = queue.message_id
WHERE message.content IN ('preserve self', 'Preserve channel topic');
SELECT count(*) = 2 FROM zulip.django_migrations WHERE app = 'zerver'
AND name IN ('0717_stream_topics_policy', '0718_fix_topics_for_direct_messages');
SQL
    PGDATABASE=upgrade_0716 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0716-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0716-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0709 "$zulip_db" upgrade "$avatars"
    PGDATABASE=upgrade_0709 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0709 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) FILTER (WHERE string_id = '') = 1 AND count(*) FILTER (WHERE string_id <> '') > 0
    AND bool_and(topics_policy = CASE WHEN string_id = '' THEN 3 ELSE 2 END)
FROM zulip.zerver_realm;
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_realm' AND column_name = 'mandatory_topics');
SELECT count(*) > 0 AND bool_and((named.name = 'role:members' AND named.is_system_group
    AND named.realm_id = realm.id) IS TRUE)
FROM zulip.zerver_realm realm LEFT JOIN zulip.zerver_namedusergroup named
    ON named.usergroup_ptr_id = realm.can_set_topics_policy_group_id;
SELECT count(*) = 7 FROM zulip.django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0710' AND '0716';
SQL
    PGDATABASE=upgrade_0709 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0709-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0709-status.json"

    if PGDATABASE=upgrade_0701 "$zulip_db" upgrade; then
        echo "Expected the 0701 upgrade to require the local avatar directory" >&2
        exit 1
    fi
    legacy_avatars="$scratch/upgrade-0701-avatars"
    mkdir "$legacy_avatars"
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        realm_id=$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0701 \
            -c "SELECT realm_id FROM zulip.zerver_realmemoji WHERE name = 'active-owner-0771'")
        legacy_images="$legacy_avatars/$realm_id/emoji/images"
        mkdir -p "$legacy_images"
        cp "$scratch/avatar-source/21/emoji/images/animated.gif" "$legacy_images/recovered.gif"
    fi
    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0701 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0701 "$zulip_db" upgrade
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        test "$(od -An -tx1 -j16 -N8 "$legacy_images/still/recovered.png" | tr -d ' \n')" = 0000004000000040
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0701 <<'SQL' | diff -u <(printf '%s\n' t t t t t t t) -
SELECT count(*) = 1 AND bool_and(client.name = 'ZulipDataImport')
FROM zulip.zerver_message message JOIN zulip.zerver_client client ON client.id = message.sending_client_id
WHERE message.content = 'Preserve channel topic';
SELECT (SELECT count(*) > 0 AND bool_and(resolved_topic_notice_auto_read_policy = 2)
    FROM zulip.zerver_realmuserdefault) AND
    (SELECT count(*) > 0 AND bool_and(resolved_topic_notice_auto_read_policy = 2)
    FROM zulip.zerver_userprofile);
SELECT bool_or(subscriber_count > 0) AND bool_and(subscriber_count = (
    SELECT count(*) FROM zulip.zerver_subscription subscription
    WHERE subscription.recipient_id = stream.recipient_id AND subscription.active AND subscription.is_user_active
)) FROM zulip.zerver_stream stream;
SELECT (SELECT count(*) = 0 FROM zulip.zerver_channelfolder)
    AND (SELECT count(*) = 0 FROM zulip.zerver_navigationview)
    AND NOT EXISTS (SELECT FROM zulip.zerver_stream WHERE folder_id IS NOT NULL)
    AND NOT EXISTS (SELECT FROM zulip.zerver_realmauditlog WHERE modified_channel_folder_id IS NOT NULL);
SELECT count(*) = 8 AND bool_and(permission.name LIKE 'Can %')
FROM zulip.auth_permission permission JOIN zulip.django_content_type content_type
    ON permission.content_type_id = content_type.id
WHERE content_type.app_label = 'zerver' AND content_type.model IN ('channelfolder', 'navigationview');
SELECT count(*) = 8 FROM zulip.django_migrations WHERE app = 'zerver'
AND substring(name FROM '^[0-9]{4}') BETWEEN '0702' AND '0709';
SELECT count(*) = 1 AND bool_and(is_animated AND file_name = 'recovered.gif')
FROM zulip.zerver_realmemoji WHERE id = 769001 AND name = 'recovered-0769';
SQL
    PGDATABASE=upgrade_0701 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0701-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0701-status.json"

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0697 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0697 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0697 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 1 AND bool_and(request_timestamp IS NOT NULL AND reminder_target_message_id IS NULL)
FROM zulip.zerver_scheduledmessage WHERE content = 'preserve scheduled';
SELECT count(*) = 1 AND bool_and(column_default IS NULL AND is_nullable = 'NO')
FROM information_schema.columns WHERE table_schema = 'zulip' AND table_name = 'zerver_scheduledmessage'
    AND column_name = 'request_timestamp';
WITH repaired_owner AS (
    SELECT profile.id, realm.id AS realm_id FROM zulip.zerver_realm AS realm
    JOIN zulip.zerver_userprofile AS profile ON profile.realm_id = realm.id
    WHERE realm.string_id = '' AND profile.role = 100 AND profile.is_active AND NOT profile.is_bot
    ORDER BY profile.id LIMIT 1
)
SELECT count(*) = 1 AND bool_and(named.name = 'role:owners')
FROM repaired_owner AS owner
JOIN zulip.zerver_usergroupmembership AS membership ON membership.user_profile_id = owner.id
JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = membership.user_group_id
WHERE named.realm_id = owner.realm_id AND named.is_system_group
    AND named.name IN ('role:owners', 'role:members', 'role:fullmembers');
SELECT count(*) = 1 AND bool_and(audit.extra_data->'10'->'11'->>'100' <> '0')
FROM zulip.zerver_realmauditlog AS audit
JOIN zulip.zerver_realm AS realm ON realm.id = audit.realm_id
WHERE realm.string_id = '' AND audit.event_type = 105 AND audit.backfilled
    AND audit.extra_data->>'1' = '400' AND audit.extra_data->>'2' = '100';
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0698' AND '0701';
SQL
    PGDATABASE=upgrade_0697 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0697-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0697-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0695 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0695 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0695 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) = 1 AND bool_and(message.subject = '' AND message.last_edit_time IS NOT NULL
    AND message.edit_history::jsonb->0->>'prev_topic' = '(no topic)'
    AND message.edit_history::jsonb->0->>'user_id' = bot.id::text
    AND (message.edit_history::jsonb->1->>'previous_entry')::boolean)
FROM zulip.zerver_message AS message CROSS JOIN zulip.zerver_userprofile AS bot
WHERE message.content = 'Preserve channel topic' AND bot.email = 'notification-bot@zulip.com';
SELECT count(*) = 1 AND bool_and(subject = '' AND last_edit_time IS NOT NULL
    AND edit_history::jsonb->0->>'prev_topic' = '(no topic)')
FROM zulip.zerver_archivedmessage WHERE content = 'Preserve channel topic';
SELECT count(*) = 1 AND bool_and(subject = '')
FROM zulip.zerver_scheduledmessage WHERE content = 'Preserve channel topic';
SELECT count(*) = 2 AND bool_and(subject = CASE WHEN content = 'Distinct empty topic' THEN '' ELSE '(no topic)' END
    AND edit_history IS NULL)
FROM zulip.zerver_message WHERE content IN ('Distinct empty topic', 'Preserve distinct legacy topic');
SELECT count(*) = 1 AND bool_and(preference.topic_name = '' AND preference.visibility_policy = 3)
FROM zulip.zerver_usertopic AS preference JOIN zulip.zerver_message AS message
    ON message.sender_id = preference.user_profile_id AND message.recipient_id = preference.recipient_id
WHERE message.content = 'Preserve channel topic' AND preference.last_updated = '2025-01-01 10:00:00+00';
SELECT count(*) = 2 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0696' AND '0697';
SQL
    PGDATABASE=upgrade_0695 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0695-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0695-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0689 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0689 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0689 <<'SQL' | diff -u <(printf '%s\n' t t t t t t t t) -
SELECT count(*) FILTER (WHERE is_channel_message) > 0 AND count(*) FILTER (WHERE NOT is_channel_message) > 0
    AND bool_and(is_channel_message = (recipient.type = 2))
FROM zulip.zerver_message AS message JOIN zulip.zerver_recipient AS recipient ON recipient.id = message.recipient_id;
SELECT count(*) FILTER (WHERE is_channel_message) > 0 AND count(*) FILTER (WHERE NOT is_channel_message) > 0
    AND bool_and(is_channel_message = (recipient.type = 2))
FROM zulip.zerver_archivedmessage AS message JOIN zulip.zerver_recipient AS recipient ON recipient.id = message.recipient_id;
SELECT count(*) = 3 AND bool_and(indexdef LIKE '%WHERE is_channel_message')
FROM pg_catalog.pg_indexes WHERE schemaname = 'zulip' AND tablename = 'zerver_message'
    AND indexname IN ('zerver_message_realm_upper_subject', 'zerver_message_realm_recipient_upper_subject',
                      'zerver_message_realm_recipient_subject');
SELECT count(*) = 1 AND bool_and(stxstattarget = 1500)
FROM pg_catalog.pg_statistic_ext WHERE stxname = 'zerver_message_subject_is_channel_message'
    AND stxrelid = 'zulip.zerver_message'::regclass;
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0690' AND '0695';
SELECT count(*) = 2 AND bool_and(last_updated = '2025-01-03 00:00:00+00'
    AND token IN ('LEGACY-APNS-ID', 'LEGACY-APNS-UUID'))
FROM zulip.zilencer_remotepushdevicetoken WHERE lower(token) IN ('legacy-apns-id', 'legacy-apns-uuid');
SELECT count(*) = 2 FROM zulip.zilencer_remotepushdevicetoken WHERE lower(token) = 'legacy-fcm';
SELECT count(*) = 7 FROM zulip.django_migrations WHERE app = 'zilencer'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0065' AND '0071';
SQL
    PGDATABASE=upgrade_0689 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0689-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0689-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0684 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0684 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0684 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 1 AND bool_and(realm.can_resolve_topics_group_id <> realm.can_move_messages_between_topics_group_id
    AND EXISTS (SELECT FROM zulip.zerver_usergroupmembership AS membership
        WHERE membership.user_group_id = realm.can_resolve_topics_group_id AND membership.user_profile_id = (
            SELECT id FROM zulip.zerver_userprofile WHERE realm_id = realm.id AND role = 100 ORDER BY id LIMIT 1))
    AND EXISTS (SELECT FROM zulip.zerver_groupgroupmembership AS membership
        JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = membership.subgroup_id
        WHERE membership.supergroup_id = realm.can_resolve_topics_group_id AND named.is_system_group AND named.name = 'role:members'))
FROM zulip.zerver_realm AS realm WHERE realm.string_id = '';
SELECT count(*) > 0 AND bool_and(realm.can_resolve_topics_group_id = realm.can_move_messages_between_topics_group_id)
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_move_messages_between_topics_group_id;
SELECT count(*) = 0 FROM information_schema.columns WHERE table_schema = 'zulip' AND column_name = 'dense_mode'
    AND table_name IN ('zerver_userprofile', 'zerver_realmuserdefault');
SELECT NOT EXISTS (
    SELECT FROM zulip.zerver_userprofile AS profile WHERE NOT profile.is_bot AND NOT profile.is_mirror_dummy
    AND NOT EXISTS (SELECT FROM zulip.zerver_onboardingstep AS step WHERE step.user_id = profile.id
        AND step.onboarding_step = 'navigation_tour_video'));
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0685' AND '0689';
SQL
    PGDATABASE=upgrade_0684 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0684-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0684-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0679 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0679 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0679 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
WITH messages AS (
    SELECT subject, content, edit_history FROM zulip.zerver_message
    UNION ALL SELECT subject, content, edit_history FROM zulip.zerver_archivedmessage
)
SELECT count(*) = 2 AND bool_and(subject = '' AND edit_history::jsonb->0->>'prev_topic' = 'general chat')
FROM messages WHERE content = 'Legacy general chat';
SELECT count(*) = 1 AND bool_and(subject = '') FROM zulip.zerver_scheduledmessage WHERE content = 'Legacy general chat';
SELECT count(*) = 1 AND bool_and(preference.topic_name = '' AND preference.visibility_policy = 2)
FROM zulip.zerver_usertopic AS preference JOIN zulip.zerver_message AS message
    ON message.sender_id = preference.user_profile_id AND message.recipient_id = preference.recipient_id
WHERE message.content = 'Legacy general chat' AND preference.last_updated = '2024-12-20 10:00:00+00';
SELECT count(*) = 1 AND bool_and(realm.can_manage_billing_group_id <> owners.usergroup_ptr_id
    AND EXISTS (SELECT FROM zulip.zerver_usergroupmembership AS membership
        WHERE membership.user_group_id = realm.can_manage_billing_group_id AND membership.user_profile_id = (
            SELECT id FROM zulip.zerver_userprofile WHERE realm_id = realm.id AND role = 100 ORDER BY id LIMIT 1))
    AND EXISTS (SELECT FROM zulip.zerver_groupgroupmembership AS membership
        WHERE membership.supergroup_id = realm.can_manage_billing_group_id AND membership.subgroup_id = owners.usergroup_ptr_id))
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_namedusergroup AS owners
    ON owners.realm_id = realm.id AND owners.is_system_group AND owners.name = 'role:owners'
WHERE realm.string_id = '';
SELECT count(*) > 0 AND bool_and(realm.can_manage_billing_group_id = owners.usergroup_ptr_id)
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_namedusergroup AS owners
    ON owners.realm_id = realm.id AND owners.is_system_group AND owners.name = 'role:owners'
WHERE realm.string_id <> '';
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0680' AND '0684';
SQL
    PGDATABASE=upgrade_0679 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0679-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0679-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0671 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0671 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0671 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) = 2 AND bool_and(realm.string_id = '') FROM zulip.zerver_attachment AS attachment
JOIN zulip.zerver_realm AS realm ON realm.id = attachment.realm_id
WHERE attachment.file_name IN ('0672-linked-live.txt', '0672-unlinked-path.txt');
SELECT count(*) = 1 AND bool_and(realm.string_id = '') FROM zulip.zerver_archivedattachment AS attachment
JOIN zulip.zerver_realm AS realm ON realm.id = attachment.realm_id WHERE attachment.file_name = '0672-linked-archive.txt';
SELECT count(*) = 1 AND bool_and(realm.string_id = 'system-test') FROM zulip.zerver_attachment AS attachment
JOIN zulip.zerver_realm AS realm ON realm.id = attachment.realm_id WHERE attachment.file_name = '0672-unknown-path.txt';
SELECT count(*) > 0 AND bool_and(named.is_system_group AND named.name = 'role:nobody' AND named.realm_id = stream.realm_id)
FROM zulip.zerver_stream AS stream JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = stream.can_subscribe_group_id;
SELECT count(*) FILTER (WHERE string_id = '') = 1 AND count(*) FILTER (WHERE string_id <> '') > 0
    AND bool_and(message_edit_history_visibility_policy = CASE WHEN string_id = '' THEN 3 ELSE 1 END)
FROM zulip.zerver_realm;
SELECT count(*) = 8 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0672' AND '0679';
SQL
    PGDATABASE=upgrade_0671 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0671-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0671-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0663 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0663 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0663 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.name = 'role:everyone' AND named.is_system_group) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_summarize_topics_group_id;
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group AND named.name = CASE realm.string_id
       WHEN '' THEN 'role:administrators' WHEN 'upgrade-0792-peer' THEN 'role:members' ELSE 'role:everyone' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_mention_many_users_group_id;
SELECT (SELECT count(*) > 0 AND bool_and(NOT hide_ai_features) FROM zulip.zerver_userprofile)
    AND (SELECT count(*) > 0 AND bool_and(NOT hide_ai_features) FROM zulip.zerver_realmuserdefault);
SELECT count(*) = 8 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0664' AND '0671';
SQL
    PGDATABASE=upgrade_0663 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0663-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0663-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0659 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0659 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0659 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 1 AND bool_and(content_type = 'image/png')
FROM zulip.zerver_imageattachment WHERE path_id = 'phase6-0659/legacy-image.png';
SELECT count(*) > 0 AND bool_and(NOT protect_from_deletion) FROM zulip.zerver_archivetransaction;
SELECT count(*) = 1 AND bool_and(realm.moderation_request_channel_id IS NULL
    AND realm.new_stream_announcements_stream_id IS NULL AND realm.zulip_update_announcements_stream_id IS NULL
    AND NOT signup.deactivated)
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_stream AS signup ON signup.id = realm.signup_announcements_stream_id
WHERE realm.string_id = '';
SELECT count(*) > 0 AND bool_and(enable_guest_user_dm_warning) FROM zulip.zerver_realm;
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0660' AND '0663';
SQL
    PGDATABASE=upgrade_0659 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0659-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0659-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0648 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0648 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0648 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group AND named.name = CASE realm.string_id
       WHEN '' THEN 'role:moderators' WHEN 'system-test' THEN 'role:fullmembers' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_add_subscribers_group_id;
SELECT count(*) > 0 AND bool_and((named.realm_id = stream.realm_id AND named.is_system_group AND named.name = 'role:nobody') IS TRUE)
FROM zulip.zerver_stream AS stream LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = stream.can_add_subscribers_group_id;
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group AND named.name = CASE
       WHEN realm.string_id IN ('', 'system-test') THEN 'role:administrators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_create_bots_group_id;
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group AND named.name = CASE
       WHEN realm.string_id = 'system-test' THEN 'role:administrators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_create_write_only_bots_group_id;
SELECT count(*) = 11 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0649' AND '0659';
SQL
    PGDATABASE=upgrade_0648 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0648-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0648-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0640 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0640 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0640 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 4 AND bool_and((named.realm_id = channel.realm_id AND named.is_system_group
    AND named.name = permissions.name) IS TRUE)
FROM (VALUES ('1', 'role:everyone'), ('2', 'role:administrators'),
             ('3', 'role:fullmembers'), ('4', 'role:moderators')) AS permissions(id, name)
JOIN zulip.zerver_stream AS channel ON channel.name = 'phase6-0640-post-policy-' || permissions.id
LEFT JOIN zulip.zerver_namedusergroup AS named ON named.usergroup_ptr_id = channel.can_send_message_group_id;
SELECT count(*) = 4 AND bool_and(is_recently_active = (name = 'phase6-0640-post-policy-1'))
FROM zulip.zerver_stream WHERE name LIKE 'phase6-0640-post-policy-%';
SELECT (SELECT count(*) > 0 AND bool_and(web_suggest_update_timezone) FROM zulip.zerver_userprofile)
    AND (SELECT count(*) > 0 AND bool_and(web_suggest_update_timezone) FROM zulip.zerver_realmuserdefault);
SELECT count(*) > 0 AND bool_and(scheduled_deletion_date IS NULL AND moderation_request_channel_id IS NULL
    AND pg_typeof(moderation_request_channel_id) = 'bigint'::regtype)
FROM zulip.zerver_realm;
SELECT count(*) = 8 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0641' AND '0648';
SQL
    PGDATABASE=upgrade_0640 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0640-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0640-status.json"

    for database in upgrade_0631 upgrade_0631_backport; do
        ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
            PGDATABASE="$database" "$zulip_db" upgrade "$legacy_avatars"
        PGDATABASE="$database" "$zulip_db" upgrade
        psql -XAt -v ON_ERROR_STOP=1 -d "$database" <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) > 0 AND bool_and((nobody.realm_id = named.realm_id AND nobody.is_system_group
    AND nobody.name = 'role:nobody') IS TRUE)
FROM zulip.zerver_namedusergroup AS named
LEFT JOIN zulip.zerver_namedusergroup AS nobody ON nobody.usergroup_ptr_id = named.can_remove_members_group_id;
SELECT count(*) > 0 AND bool_and((nobody.realm_id = channel.realm_id AND nobody.is_system_group
    AND nobody.name = 'role:nobody') IS TRUE)
FROM zulip.zerver_stream AS channel
LEFT JOIN zulip.zerver_namedusergroup AS nobody ON nobody.usergroup_ptr_id = channel.can_administer_channel_group_id;
SELECT count(*) = 1 AND bool_and(default_language = 'zh-tw' AND data_import_metadata = '{}'::jsonb)
FROM zulip.zerver_preregistrationrealm WHERE string_id = 'legacy-import';
SELECT count(*) > 0 AND bool_and(realm.default_language = 'zh-tw' AND account.default_language = 'zh-tw')
FROM zulip.zerver_realm AS realm JOIN zulip.zerver_userprofile AS account ON account.realm_id = realm.id
WHERE realm.string_id = '' AND account.role = 100;
SELECT count(*) = 9 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0632' AND '0640';
SQL
        PGDATABASE="$database" "$zulip_db" export-realm-migration-status >"$scratch/$database-status.json"
        cmp "$scratch/native-status.json" "$scratch/$database-status.json"
    done
    test "$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0631_backport -c         "SELECT applied = '2024-12-10 15:49:00+00'::timestamptz FROM zulip.django_migrations
         WHERE app = 'zerver' AND name = '0639_zh_hant_tw_rename'")" = t

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0628 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0628 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0628 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(address.id) = count(channel.id) AND count(channel.id) > 0
    AND bool_and((address.email_token = lpad(channel.id::text, 32, '0')
        AND address.realm_id = channel.realm_id AND address.creator_id IS NOT DISTINCT FROM channel.creator_id
        AND address.date_created = channel.date_created AND address.deactivated = channel.deactivated
        AND gateway.email = 'emailgateway@zulip.com') IS TRUE)
FROM zulip.zerver_stream AS channel
LEFT JOIN zulip.zerver_channelemailaddress AS address ON address.channel_id = channel.id
LEFT JOIN zulip.zerver_userprofile AS gateway ON gateway.id = address.sender_id;
SELECT to_regclass('zulip.zerver_preregistrationuser_groups') IS NOT NULL
    AND to_regclass('zulip.zerver_multiuseinvite_groups') IS NOT NULL;
SELECT (SELECT count(*) FROM zulip.zerver_preregistrationuser_groups) = 0
    AND (SELECT count(*) FROM zulip.zerver_multiuseinvite_groups) = 0;
SELECT count(*) = 3 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0629' AND '0631';
SQL
    PGDATABASE=upgrade_0628 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0628-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0628-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0622 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0622 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0622 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group
    AND named.name = CASE realm.string_id WHEN '' THEN 'role:nobody'
         WHEN 'system-test' THEN 'role:moderators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_invite_users_group_id;
SELECT count(*) = 1 AND bool_and(tarball_size_bytes = 2147483647
    AND pg_typeof(tarball_size_bytes) = 'bigint'::regtype)
FROM zulip.zerver_realmexport WHERE export_path = 'phase6-0622-package';
WITH updated AS (
    UPDATE zulip.zerver_realmexport SET tarball_size_bytes = 5368709120
    WHERE export_path = 'phase6-0622-package' RETURNING tarball_size_bytes
) SELECT count(*) = 1 AND bool_and(tarball_size_bytes = 5368709120) FROM updated;
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0623' AND '0628';
SQL
    PGDATABASE=upgrade_0622 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0622-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0622-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        PGDATABASE=upgrade_0616 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0616 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0616 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group
    AND named.name = CASE realm.string_id WHEN '' THEN 'role:everyone'
         WHEN 'system-test' THEN 'role:nobody' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_move_messages_between_topics_group_id;
SELECT count(*) = 1 AND bool_and(deactivated)
FROM zulip.zerver_stream WHERE name = 'legacy topic archive';
SELECT count(*) = 1 AND bool_and(deactivated)
FROM zulip.zerver_stream WHERE name = '!DEACTIVATED:GENERAL';
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0617' AND '0622';
SQL
    PGDATABASE=upgrade_0616 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0616-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0616-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0610 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0610 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0610 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group
    AND named.name = CASE realm.string_id WHEN '' THEN 'role:administrators'
         WHEN 'system-test' THEN 'role:nobody' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_move_messages_between_channels_group_id;
SELECT count(*) = 3 AND bool_and(avatar_source = 'U') FROM zulip.zerver_userprofile
WHERE email IN ('emailgateway@zulip.com', 'notification-bot@zulip.com', 'custom-welcome@example.test');
SELECT count(*) > 0 AND bool_and(NOT can_change_user_emails) FROM zulip.zerver_userprofile;
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0611' AND '0616';
SQL
    PGDATABASE=upgrade_0610 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0610-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0610-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0606 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0606 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0606 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) > 0 AND bool_and((everyone.realm_id = target.realm_id AND everyone.is_system_group
    AND everyone.name = 'role:everyone') IS TRUE)
FROM zulip.zerver_namedusergroup AS target LEFT JOIN zulip.zerver_namedusergroup AS everyone
    ON everyone.usergroup_ptr_id = target.can_leave_group_id;
SELECT count(*) = 2 AND count(*) FILTER (WHERE timestamp = '2024-10-14 08:00:00+00'::timestamptz) = 1
FROM zulip.zerver_onboardingstep WHERE onboarding_step = 'intro_resolve_topic';
SELECT count(DISTINCT user_profile_id) = 2 AND bool_and(EXISTS (
    SELECT FROM zulip.zerver_onboardingstep AS step WHERE step.user_id = activity.user_profile_id
    AND step.onboarding_step = 'intro_resolve_topic'))
FROM zulip.zerver_useractivity AS activity WHERE activity.query = 'update_message_backend';
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0607' AND '0610';
SQL
    PGDATABASE=upgrade_0606 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0606-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0606-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0602 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0602 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0602 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*) > 0 AND bool_and((named.realm_id = realm.id AND named.is_system_group
    AND named.name = CASE realm.string_id WHEN '' THEN 'role:administrators'
         WHEN 'system-test' THEN 'role:moderators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS named
    ON named.usergroup_ptr_id = realm.can_add_custom_emoji_group_id;
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0603' AND '0606';
SQL
    PGDATABASE=upgrade_0602 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0602-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0602-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0598 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0598 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0598 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*) > 0 AND bool_and((CASE realm.string_id WHEN '' THEN target.can_add_members_group_id = target.usergroup_ptr_id
    ELSE allowed.realm_id = realm.id AND allowed.is_system_group AND
        allowed.name = CASE realm.string_id WHEN 'system-test' THEN 'role:owners' ELSE 'role:moderators' END END) IS TRUE)
FROM zulip.zerver_namedusergroup AS target JOIN zulip.zerver_realm AS realm ON realm.id = target.realm_id
LEFT JOIN zulip.zerver_namedusergroup AS allowed ON allowed.usergroup_ptr_id = target.can_add_members_group_id;
SELECT count(*) > 0 AND bool_and((manager.realm_id = realm.id AND manager.is_system_group
    AND manager.name = 'role:administrators') IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS manager
    ON manager.usergroup_ptr_id = realm.can_manage_all_groups_id;
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0599' AND '0602';
SQL
    PGDATABASE=upgrade_0598 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0598-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0598-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0594 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0594 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0594 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT array_agg(status ORDER BY id) = ARRAY[1, 2, 3, 4, 5]::smallint[]
    AND bool_and(type = 1 AND acting_user_id IS NOT NULL AND date_succeeded IS NULL)
FROM zulip.zerver_realmexport;
SELECT count(*) = 1 AND bool_and(date_started = to_timestamp(1700000010) AND date_failed = to_timestamp(1700000020)
    AND date_deleted = to_timestamp(1700000030) AND export_path = 'older-deleted.tar.gz')
FROM zulip.zerver_realmexport WHERE status = 5;
SELECT count(*) > 0 AND bool_and((nobody.realm_id = target.realm_id AND nobody.is_system_group AND nobody.name = 'role:nobody') IS TRUE)
FROM zulip.zerver_namedusergroup AS target LEFT JOIN zulip.zerver_namedusergroup AS nobody
    ON nobody.usergroup_ptr_id = target.can_join_group_id;
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0595' AND '0598';
SQL
    PGDATABASE=upgrade_0594 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0594-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0594-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0587 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0587 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0587 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) >= 3 AND bool_and((allowed.realm_id = realm.id AND allowed.is_system_group AND allowed.name =
    CASE realm.string_id WHEN '' THEN 'role:fullmembers' WHEN 'system-test' THEN 'role:moderators'
        WHEN 'upgrade-0792-peer' THEN 'role:administrators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS allowed
    ON allowed.usergroup_ptr_id = realm.can_create_groups_id;
SELECT count(*) >= 3 AND bool_and((allowed.realm_id = target.realm_id AND allowed.is_system_group
    AND allowed.name = CASE realm.string_id WHEN 'upgrade-0792-peer' THEN 'role:administrators'
        ELSE 'role:moderators' END) IS TRUE)
FROM zulip.zerver_namedusergroup AS target JOIN zulip.zerver_realm AS realm ON realm.id = target.realm_id
LEFT JOIN zulip.zerver_namedusergroup AS allowed ON allowed.usergroup_ptr_id = target.can_add_members_group_id
WHERE realm.string_id IN ('', 'system-test', 'upgrade-0792-peer');
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_realm' AND column_name = 'user_group_edit_policy');
SELECT count(*) = 7 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0588' AND '0594';
SQL
    PGDATABASE=upgrade_0587 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0587-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0587-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0582 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0582 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0582 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) = 1 AND bool_and((named.creator_id = owner.id AND named.date_created = to_timestamp(1700000100)) IS TRUE)
FROM zulip.zerver_namedusergroup AS named JOIN zulip.zerver_realm AS realm ON realm.id = named.realm_id
JOIN LATERAL (
    SELECT id FROM zulip.zerver_userprofile
    WHERE realm_id = realm.id AND role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1
) AS owner ON true
WHERE realm.string_id = '' AND named.is_system_group AND named.name = 'role:fullmembers';
SELECT count(*) = 1 AND bool_and(named.creator_id IS NULL AND named.date_created = to_timestamp(1700000200))
FROM zulip.zerver_namedusergroup AS named JOIN zulip.zerver_realm AS realm ON realm.id = named.realm_id
WHERE realm.string_id = '' AND named.name = 'role:moderators';
SELECT NOT EXISTS (SELECT FROM zulip.zerver_userprofile WHERE allow_private_data_export)
    AND NOT EXISTS (SELECT FROM zulip.zerver_realmuserdefault WHERE allow_private_data_export);
SELECT count(*) = 1 AND bool_and(editable_by_user)
FROM zulip.zerver_customprofilefield WHERE name = 'Historical profile field';
WITH new_snippet AS (
    INSERT INTO zulip.zerver_savedsnippet (title, content, date_created, realm_id, user_profile_id)
    SELECT 'First migrated snippet', 'Saved body', now(), owner.realm_id, owner.id
    FROM zulip.zerver_userprofile AS owner JOIN zulip.zerver_realm AS realm ON realm.id = owner.realm_id
    WHERE realm.string_id = '' AND owner.role = 100 ORDER BY owner.id LIMIT 1 RETURNING id
)
SELECT count(*) = 1 AND bool_and(id = 1) FROM new_snippet;
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0583' AND '0587';
SQL
    PGDATABASE=upgrade_0582 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0582-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0582-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0577 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0577 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0577 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) >= 3 AND bool_and((allowed.realm_id = realm.id AND allowed.is_system_group AND allowed.name =
    CASE realm.string_id WHEN '' THEN 'role:everyone' WHEN 'system-test' THEN 'role:fullmembers'
        WHEN 'upgrade-0792-peer' THEN 'role:administrators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS allowed
    ON allowed.usergroup_ptr_id = realm.can_delete_own_message_group_id;
SELECT NOT EXISTS (SELECT FROM zulip.zerver_namedusergroup WHERE deactivated);
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_realm' AND column_name = 'delete_own_message_policy');
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0578' AND '0582';
SQL
    PGDATABASE=upgrade_0577 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0577-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0577-status.json"

    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        legacy_files="$scratch/upgrade-0622-files"
        mkdir -p "$legacy_files/legacy-image-fixture"
        base64 -d >"$legacy_files/legacy-image-fixture/animated.gif" <<'GIF'
R0lGODlhDAAGAPAAAPBAMAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQADAAAACwAAAAADAAG
AAACB4SPqcvtrwoAIfkEAAwAAAAsAAAAAAwABgCAMEDwAAAAAgeEj6nL7a8KADs=
GIF
        cp "$legacy_files/legacy-image-fixture/animated.gif" "$legacy_files/legacy-image-fixture/uppercase.GIF"
        printf 'invalid image\n' >"$legacy_files/legacy-image-fixture/invalid.jpg"
        if PGDATABASE=upgrade_image_backfill "$zulip_db" upgrade "$legacy_avatars"; then
            echo "Expected legacy attachment images to require their storage location" >&2
            exit 1
        fi
        ZULIP_NATIVE_LOCAL_FILES_DIR="$legacy_files" ZULIP_SYSTEM_BOT_REALM=system-test \
            ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_image_backfill \
            "$zulip_db" upgrade "$legacy_avatars"
        PGDATABASE=upgrade_image_backfill "$zulip_db" upgrade
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_image_backfill <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*) = 1 AND bool_and(original_width_px = 12 AND original_height_px = 6 AND frames = 2
    AND thumbnail_metadata = '[]'::jsonb)
FROM zulip.zerver_imageattachment WHERE path_id = 'legacy-image-fixture/animated.gif';
SELECT count(*) = 1 AND bool_and(original_width_px = 11 AND original_height_px = 12 AND frames = 1)
FROM zulip.zerver_imageattachment WHERE path_id = 'legacy-image-fixture/existing.gif';
SELECT count(*) = 2 FROM zulip.zerver_imageattachment WHERE path_id LIKE 'legacy-image-fixture/%';
SQL
        PGDATABASE=upgrade_image_backfill "$zulip_db" export-realm-migration-status >"$scratch/upgrade-image-status.json"
        cmp "$scratch/native-status.json" "$scratch/upgrade-image-status.json"

        psql -X -v ON_ERROR_STOP=1 -d upgrade_0569 -f "$(dirname "$0")/seed_native_upgrade_0622_images.sql"
    fi

    ZULIP_NATIVE_LOCAL_FILES_DIR="$scratch/upgrade-0622-files" ZULIP_SYSTEM_BOT_REALM=system-test \
        ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0569 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0569 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0569 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*) > 0 AND bool_and((nobody.realm_id = target.realm_id
    AND nobody.is_system_group AND nobody.name = 'role:nobody') IS TRUE)
FROM zulip.zerver_namedusergroup AS target LEFT JOIN zulip.zerver_namedusergroup AS nobody
    ON nobody.usergroup_ptr_id = target.can_manage_group_id;
SELECT count(*) > 0 AND bool_and(group_size = (
    SELECT count(*) FROM zulip.zerver_subscription AS subscriber WHERE subscriber.recipient_id = huddle.recipient_id
))
FROM zulip.zerver_huddle AS huddle;
SELECT count(*) = 8 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0570' AND '0577';
SQL
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0569 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*) = 1 AND bool_and(original_width_px = 12 AND original_height_px = 6 AND frames = 2
    AND thumbnail_metadata = '[]'::jsonb)
FROM zulip.zerver_imageattachment WHERE path_id = 'legacy-image-fixture/animated.gif';
SELECT count(*) = 2 FROM zulip.zerver_imageattachment WHERE path_id LIKE 'legacy-image-fixture/%';
SQL
    fi
    PGDATABASE=upgrade_0569 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0569-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0569-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
        PGDATABASE=upgrade_0558 "$zulip_db" upgrade "$legacy_avatars"
    PGDATABASE=upgrade_0558 "$zulip_db" upgrade
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0558 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) >= 3 AND bool_and((allowed.realm_id = realm.id AND allowed.is_system_group AND allowed.name =
    CASE realm.string_id WHEN '' THEN 'role:administrators' WHEN 'system-test' THEN 'role:moderators'
        WHEN 'upgrade-0792-peer' THEN 'role:owners' ELSE 'role:nobody' END) IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS allowed
    ON allowed.usergroup_ptr_id = realm.can_create_web_public_channel_group_id;
SELECT count(*) >= 3 AND bool_and((allowed.realm_id = realm.id AND allowed.is_system_group
    AND allowed.name = 'role:administrators') IS TRUE)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS allowed
    ON allowed.usergroup_ptr_id = realm.can_delete_any_message_group_id;
SELECT count(*) > 0 AND bool_and(realm.string_id = '' AND profile.role = 100 AND NOT profile.is_bot)
FROM zulip.zerver_onboardingstep AS step JOIN zulip.zerver_userprofile AS profile ON profile.id = step.user_id
JOIN zulip.zerver_realm AS realm ON realm.id = profile.realm_id
WHERE step.onboarding_step = 'narrow_to_dm_with_welcome_bot_new_user';
SELECT NOT EXISTS (SELECT FROM zulip.zerver_message WHERE content = 'Legacy Nagios fixture')
    AND EXISTS (SELECT FROM zulip.zerver_message WHERE content = 'Unrelated monitoring message')
    AND EXISTS (
        SELECT FROM zulip.zerver_attachment AS attachment
        WHERE attachment.path_id = 'legacy-nagios-fixture/nagios.txt'
            AND NOT EXISTS (SELECT FROM zulip.zerver_attachment_messages AS link WHERE link.attachment_id = attachment.id)
    );
SELECT count(*) = 11 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0559' AND '0569';
SQL
    PGDATABASE=upgrade_0558 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0558-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0558-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0552_empty \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0552_empty "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0552-empty-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0552-empty-status.json"

    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0546 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0546 "$zulip_db" upgrade
    PGDATABASE=upgrade_0546 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0546-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0546-status.json"
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0543_empty \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0543_empty "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0543-empty-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0543-empty-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0543_empty <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*) = 2 AND bool_and(is_nullable = 'YES' AND data_type = 'text')
FROM information_schema.columns WHERE table_schema = 'zulip' AND column_name = 'content_type'
AND table_name IN ('zerver_attachment', 'zerver_archivedattachment');
SELECT count(*) = 4 AND bool_and(right(permission.codename, length('directmessagegroup')) = 'directmessagegroup')
FROM zulip.auth_permission AS permission JOIN zulip.django_content_type AS kind ON kind.id = permission.content_type_id
WHERE (kind.app_label, kind.model) = ('zerver', 'directmessagegroup');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0540 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0540 "$zulip_db" upgrade
    PGDATABASE=upgrade_0540 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0540-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0540-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0540 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 3 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0541' AND '0543';
SELECT count(*) = 1 AND bool_and(notify_referrer_on_join)
    FROM zulip.zerver_preregistrationuser WHERE email = 'before-0543@example.test';
SELECT count(*) = 4 FROM zulip.auth_permission AS permission
    JOIN zulip.django_content_type AS kind ON kind.id = permission.content_type_id
    WHERE (kind.app_label, kind.model) = ('zerver', 'onboardingusermessage');
SELECT count(*) = 2 AND bool_and(condeferrable AND condeferred) FROM pg_catalog.pg_constraint
    WHERE conrelid = 'zulip.zerver_onboardingusermessage'::regclass AND contype = 'f';
SQL
    if PGDATABASE=upgrade_0535 "$zulip_db" upgrade; then
        echo 'Expected the unknown private channel policy to prevent the migration' >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0535 <<'SQL' | grep -Fx t
SELECT NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0536' AND '0540')
    AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
        AND (table_name, column_name) IN (('zerver_message', 'type'), ('zerver_realm', 'can_create_private_channel_group_id')));
UPDATE zulip.zerver_realm SET create_private_stream_policy = 1 WHERE string_id = '';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0535 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0535 "$zulip_db" upgrade
    PGDATABASE=upgrade_0535 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0535-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0535-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0535 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0536' AND '0540';
SELECT count(*) > 0 AND bool_and(kind.realm_id = realm.id AND kind.is_system_group
    AND kind.name = CASE WHEN realm.string_id = '' THEN 'role:members'
        WHEN realm.string_id = 'upgrade-0792-peer' THEN 'role:administrators'
        WHEN realm.string_id = 'system-test' THEN 'role:fullmembers' ELSE 'role:moderators' END)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_namedusergroup AS kind ON kind.usergroup_ptr_id = realm.can_create_private_channel_group_id;
SELECT count(*) = 2 AND bool_and(is_nullable = 'NO' AND data_type = 'smallint' AND column_default IS NOT NULL)
FROM information_schema.columns WHERE table_schema = 'zulip' AND column_name = 'type'
    AND table_name IN ('zerver_message', 'zerver_archivedmessage');
SELECT count(*) > 0 AND bool_and(type = 1) FROM zulip.zerver_message;
SQL
    if PGDATABASE=upgrade_0531 "$zulip_db" upgrade; then
        echo 'Expected the unknown public channel policy to prevent the migration' >&2
        exit 1
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0531 <<'SQL' | grep -Fx t
SELECT NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0532' AND '0535')
    AND NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
        AND table_name = 'zerver_realm' AND column_name = 'can_create_public_channel_group_id');
UPDATE zulip.zerver_realm SET create_public_stream_policy = 1 WHERE string_id = '';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0531 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0531 "$zulip_db" upgrade
    PGDATABASE=upgrade_0531 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0531-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0531-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0531 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0532' AND '0535';
SELECT count(*) > 0 AND bool_and(kind.realm_id = realm.id AND kind.is_system_group
    AND kind.name = CASE WHEN realm.string_id = '' THEN 'role:members'
        WHEN realm.string_id = 'upgrade-0792-peer' THEN 'role:administrators'
        WHEN realm.string_id = 'system-test' THEN 'role:fullmembers' ELSE 'role:moderators' END)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_namedusergroup AS kind ON kind.usergroup_ptr_id = realm.can_create_public_channel_group_id;
SELECT count(*) = 1 AND bool_and(condeferrable AND condeferred)
FROM pg_catalog.pg_constraint WHERE conrelid = 'zulip.zerver_realm'::regclass
    AND conname = 'zerver_realm_can_create_public_ch_6eb35b68_fk_zerver_us';
SELECT count(*) = 1 AND bool_and(column_name = 'can_create_public_channel_group_id' AND is_nullable = 'NO')
FROM information_schema.columns WHERE table_schema = 'zulip' AND table_name = 'zerver_realm'
    AND column_name IN ('can_create_public_channel_group_id', 'create_public_stream_policy');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0530 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0530 "$zulip_db" upgrade
    PGDATABASE=upgrade_0530 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0530-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0530-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0530 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 1 FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0531_convert_most_ids_to_bigints';
SELECT count(*) = 3 AND bool_and(data_type = 'bigint')
FROM information_schema.columns WHERE table_schema = 'zulip' AND (table_name, column_name) IN (
    ('zerver_usergroup', 'id'), ('zerver_usergroupmembership', 'user_group_id'),
    ('zerver_attachment_messages', 'id'));
SELECT count(*) = 2 AND bool_and(data_type = 'bigint'::regtype)
FROM pg_sequences WHERE schemaname = 'zulip' AND sequencename IN (
    'zerver_usergroup_id_seq', 'zerver_attachment_messages_id_seq');
SELECT count(*) > 0 AND bool_and(kind.is_system_group AND kind.realm_id = realm.id)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_namedusergroup AS kind ON kind.usergroup_ptr_id = realm.can_create_public_channel_group_id;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0524 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0524 "$zulip_db" upgrade
    PGDATABASE=upgrade_0524 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0524-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0524-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0524 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0525' AND '0530';
SELECT count(*) = 1 AND bool_and(presence.last_update_id = 0
    AND presence.last_active_time = '2020-03-01 00:00:00+00'::timestamptz)
FROM zulip.zerver_userpresence AS presence
JOIN zulip.zerver_userprofile AS account ON account.id = presence.user_profile_id
JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
WHERE realm.string_id = '' AND lower(account.delivery_email::text) = 'owner@example.test';
SELECT count(*) > 0 AND bool_and(presence.last_update_id = 0)
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_presencesequence AS presence ON presence.realm_id = realm.id
HAVING count(*) = count(presence.realm_id);
SELECT count(*) = 3 AND bool_and(column_name = 'id' AND data_type = 'bigint')
FROM information_schema.columns WHERE table_schema = 'zulip' AND column_name = 'id'
    AND table_name IN ('fts_update_log', 'zerver_useractivity', 'zerver_useractivityinterval');
SELECT count(*) = 4 FROM zulip.auth_permission AS permission
JOIN zulip.django_content_type AS kind ON kind.id = permission.content_type_id
WHERE (kind.app_label, kind.model) = ('zerver', 'presencesequence');
SELECT count(*) = 3 FROM pg_indexes WHERE schemaname = 'zulip' AND indexname IN (
    'zerver_userpresence_last_update_id_63c97509', 'zerver_userpresence_realm_last_update_id_idx',
    'zerver_realmauditlog_user_activations_idx');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0518 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0518 "$zulip_db" upgrade
    PGDATABASE=upgrade_0518 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0518-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0518-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0518 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 6 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0519' AND '0524';
SELECT count(*) = 4 AND bool_and(include_realm_default_subscriptions = (email = 'public-0518@example.test'))
FROM zulip.zerver_preregistrationuser WHERE email IN (
    'public-0518@example.test', 'direct-0518@example.test',
    'reusable-0518@example.test', 'subscribed-0518@example.test');
SELECT count(*) = 1 AND bool_and(NOT invite.include_realm_default_subscriptions)
FROM zulip.zerver_multiuseinvite AS invite
JOIN zulip.zerver_preregistrationuser AS preregistration ON preregistration.multiuse_invite_id = invite.id
WHERE preregistration.email = 'reusable-0518@example.test';
SELECT count(*) = 2 FROM pg_indexes WHERE schemaname = 'zulip' AND indexname IN (
    'zerver_archivetransaction_restored_timestamp_7bf02066', 'zerver_attachment_realm_create_time');
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_userprofile' AND column_name = 'onboarding_steps');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0515 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0515 "$zulip_db" upgrade
    PGDATABASE=upgrade_0515 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0515-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0515-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0515 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 3 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0516' AND '0518';
SELECT count(*) = 1 AND bool_and(confirmation.confirmation_key = 'duplicate-0515-fixture-1')
FROM zulip.confirmation_confirmation AS confirmation
JOIN zulip.zerver_preregistrationuser AS preregistration ON preregistration.id = confirmation.object_id
JOIN zulip.django_content_type AS kind ON kind.id = confirmation.content_type_id
WHERE preregistration.email = 'duplicate-0515@example.test' AND (kind.app_label, kind.model) = ('zerver', 'preregistrationuser');
SELECT count(*) = 2 FROM zulip.confirmation_confirmation AS confirmation
JOIN zulip.zerver_preregistrationuser AS preregistration ON preregistration.id = confirmation.object_id
JOIN zulip.django_content_type AS kind ON kind.id = confirmation.content_type_id
WHERE preregistration.email = 'public-0515@example.test' AND (kind.app_label, kind.model) = ('zerver', 'preregistrationuser');
SELECT NOT EXISTS (SELECT FROM zulip.zerver_preregistrationuser WHERE email = 'orphan-0515@example.test')
    AND NOT EXISTS (
        SELECT FROM zulip.zerver_preregistrationuser_streams AS subscription
        LEFT JOIN zulip.zerver_preregistrationuser AS preregistration ON preregistration.id = subscription.preregistrationuser_id
        WHERE preregistration.id IS NULL);
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0511 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0511 "$zulip_db" upgrade
    PGDATABASE=upgrade_0511 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0511-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0511-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0511 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*) = 4 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0512' AND '0515';
SELECT count(*) = 1 AND bool_and(named.description = 'Imported group description'
    AND NOT named.is_system_group AND named.can_mention_group_id = named.usergroup_ptr_id
    AND base.id = named.usergroup_ptr_id AND base.realm_id = named.realm_id)
FROM zulip.zerver_namedusergroup AS named
JOIN zulip.zerver_usergroup AS base ON base.id = named.usergroup_ptr_id
WHERE named.name = 'Legacy dispatch';
SELECT count(*) = 1 FROM zulip.zerver_groupgroupmembership AS membership
JOIN zulip.zerver_namedusergroup AS parent ON parent.usergroup_ptr_id = membership.supergroup_id
JOIN zulip.zerver_namedusergroup AS child ON child.usergroup_ptr_id = membership.subgroup_id
WHERE parent.name = 'role:members' AND child.name = 'Legacy dispatch' AND parent.realm_id = child.realm_id;
SELECT count(*) = 3 AND bool_and(fk.convalidated AND column_info.atttypid = 'bigint'::regtype)
FROM pg_catalog.pg_constraint AS fk
JOIN pg_catalog.pg_attribute AS column_info
    ON column_info.attrelid = fk.conrelid AND fk.conkey = ARRAY[column_info.attnum]
WHERE fk.contype = 'f' AND fk.confrelid = 'zulip.zerver_namedusergroup'::regclass
AND column_info.attname IN ('modified_user_group_id', 'mentioned_user_group_id', 'subgroup_id');
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_usergroup' AND column_name IN ('name', 'description', 'is_system_group', 'can_mention_group_id'));
SQL
    createdb --template=upgrade_0509 upgrade_0509_invalid_audit
    psql -X -v ON_ERROR_STOP=1 -d upgrade_0509_invalid_audit <<'SQL'
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, event_time, event_type, backfilled, acting_user_id, extra_data)
SELECT account.realm_id, clock_timestamp(), 601, false, account.id, '{}'
FROM zulip.zerver_userprofile AS account JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
WHERE realm.string_id = '' AND lower(account.delivery_email::text) = 'owner@example.test';
SQL
    if PGDATABASE=upgrade_0509_invalid_audit "$zulip_db" upgrade >"$scratch/upgrade-0509-invalid.log" 2>&1; then
        exit 1
    fi
    grep -Fq 'Channel creation audit has an actor but no channel' "$scratch/upgrade-0509-invalid.log"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0509_invalid_audit <<'SQL' | grep -Fx t
SELECT to_regclass('zulip.zerver_realmauditlog_realm__event_type__event_time') IS NULL
    AND NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver'
        AND substring(name FROM '^[0-9]{4}') BETWEEN '0510' AND '0511');
SQL
    dropdb upgrade_0509_invalid_audit
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0509 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0509 "$zulip_db" upgrade
    PGDATABASE=upgrade_0509 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0509-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0509-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0509 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) = 2 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0510' AND '0511';
SELECT count(*) = 2 AND bool_and(channel.creator_id IS NOT DISTINCT FROM audit.acting_user_id)
    AND count(channel.creator_id) = 1
FROM zulip.zerver_stream AS channel
JOIN zulip.zerver_realmauditlog AS audit ON audit.modified_stream_id = channel.id
WHERE audit.extra_data ? 'fixture_0509';
SELECT count(*) = 2 AND bool_and(indisvalid) FROM pg_catalog.pg_index
WHERE indexrelid IN ('zulip.zerver_realmauditlog_realm__event_type__event_time'::regclass,
    'zulip.zerver_stream_creator_id_65aeba7e'::regclass);
SELECT count(*) = 1 AND bool_and(convalidated AND confrelid = 'zulip.zerver_userprofile'::regclass)
FROM pg_catalog.pg_constraint WHERE conrelid = 'zulip.zerver_stream'::regclass
    AND conname = 'zerver_stream_creator_id_65aeba7e_fk_zerver_userprofile_id';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0508 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0508 "$zulip_db" upgrade
    PGDATABASE=upgrade_0508 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0508-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0508-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0508 <<'SQL' | grep -Fx t
SELECT count(*) = 1 FROM zulip.django_migrations
WHERE app = 'zerver' AND name = '0509_fix_emoji_metadata';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0504 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0504 "$zulip_db" upgrade
    PGDATABASE=upgrade_0504 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0504-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0504-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0504 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*)=4 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0505' AND '0508';
SELECT count(*)>0 AND bool_and(receives_typing_notifications
    AND web_font_size_px=16 AND web_line_height_percent=140) FROM zulip.zerver_realmuserdefault;
SELECT count(*)>0 AND bool_and(receives_typing_notifications
    AND web_font_size_px=16 AND web_line_height_percent=140) FROM zulip.zerver_userprofile;
SELECT count(*)=1 AND bool_and(NOT require_unique_names AND custom_upload_quota_gb IS NULL)
FROM zulip.zerver_realm WHERE string_id='';
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema='zulip'
    AND table_name='zerver_realm' AND column_name='upload_quota_gb');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0502 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0502 "$zulip_db" upgrade
    PGDATABASE=upgrade_0502 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0502-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0502-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0502 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=2 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0503' AND '0504';
SELECT count(*)>0 AND bool_and(zulip_update_announcements_level IS NULL) FROM zulip.zerver_realm;
SELECT count(*)>0 AND bool_and(NOT required) FROM zulip.zerver_customprofilefield;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0500 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0500 "$zulip_db" upgrade
    PGDATABASE=upgrade_0500 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0500-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0500-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0500 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0501' AND '0502';
SELECT NOT EXISTS (
    SELECT FROM zulip.zerver_userprofile AS profile
    LEFT JOIN zulip.zerver_onboardingstep AS step ON step.user_id=profile.id
        AND step.onboarding_step IN ('intro_inbox_view_modal', 'intro_recent_view_modal')
    GROUP BY profile.id HAVING count(step.id) <> CASE WHEN NOT profile.is_bot AND NOT profile.is_mirror_dummy
        THEN 2 ELSE 0 END
);
SELECT count(*)=2 FROM zulip.zerver_message WHERE id IN (1, 2);
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0497 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0497 "$zulip_db" upgrade
    PGDATABASE=upgrade_0497 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0497-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0497-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0497 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0498' AND '0500';
SELECT count(*)=2 AND count(DISTINCT name)=2 FROM zulip.django_migrations WHERE app='zerver'
    AND name IN ('0501_delete_dangling_usermessages', '0517_resort_edit_history');
SELECT count(*)=1 AND bool_and(realm.new_stream_announcements_stream_id=general.id
    AND realm.zulip_update_announcements_stream_id=general.id AND realm.signup_announcements_stream_id=signup.id)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_stream AS general ON general.realm_id=realm.id AND general.name='general'
JOIN LATERAL (
    SELECT id FROM zulip.zerver_stream WHERE realm_id=realm.id AND name<>'general' AND NOT deactivated ORDER BY id LIMIT 1
) AS signup ON true
WHERE realm.string_id='';
SELECT count(*)=3 AND bool_and(indisvalid) FROM pg_catalog.pg_index
WHERE indexrelid IN ('zulip.zerver_realm_new_stream_announcements_stream_id_dc0a0303'::regclass,
    'zulip.zerver_realm_signup_announcements_stream_id_9bdc4b8b'::regclass,
    'zulip.zerver_realm_zulip_update_announcements_stream_id_b7809c68'::regclass);
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0494 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0494 "$zulip_db" upgrade
    PGDATABASE=upgrade_0494 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0494-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0494-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0494 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0495' AND '0497';
SELECT count(*)=3 AND bool_and(read_by_sender = (content='Website scheduled to channel'))
FROM zulip.zerver_scheduledmessage
WHERE content IN ('Website scheduled to channel', 'Website scheduled to self', 'Integration scheduled to channel');
SELECT count(*)=2 AND bool_and(edit_history::jsonb->0->>'timestamp' = CASE id WHEN 1 THEN '2' ELSE '1' END)
FROM zulip.zerver_message WHERE id IN (1, 2);
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0490 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0490 "$zulip_db" upgrade
    PGDATABASE=upgrade_0490 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0490-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0490-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0490 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*)=4 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0491' AND '0494';
SELECT count(*)=1 AND bool_and(step.timestamp='2023-11-22 12:34:56+00'::timestamptz
    AND lower(profile.delivery_email::text)='owner@example.test')
FROM zulip.zerver_onboardingstep AS step JOIN zulip.zerver_userprofile AS profile ON profile.id=step.user_id
WHERE step.onboarding_step='legacy-checklist';
SELECT to_regclass('zulip.zerver_userhotspot') IS NULL
    AND pg_get_serial_sequence('zulip.zerver_onboardingstep', 'id')='zulip.zerver_onboardingstep_id_seq'
    AND to_regclass('zulip.zerver_onboardingstep_user_id_3ced3a3a') IS NOT NULL;
SELECT count(*)=4 FROM zulip.auth_permission AS perm JOIN zulip.django_content_type AS kind ON kind.id=perm.content_type_id
WHERE kind.app_label='zerver' AND kind.model='onboardingstep' AND perm.codename LIKE '%_onboardingstep';
SELECT count(*)>0 AND bool_and(automatically_follow_topics_where_mentioned) FROM zulip.zerver_realmuserdefault;
SELECT count(*)>0 AND bool_and(automatically_follow_topics_where_mentioned) FROM zulip.zerver_userprofile;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0486 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0486 "$zulip_db" upgrade
    PGDATABASE=upgrade_0486 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0486-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0486-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0486 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=4 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0487' AND '0490';
SELECT count(*)>0 AND bool_and((group_row.name='role:everyone' AND group_row.is_system_group
    AND group_row.realm_id=realm.id) IS TRUE)
FROM zulip.zerver_realm AS realm
LEFT JOIN zulip.zerver_namedusergroup AS group_row ON group_row.usergroup_ptr_id=realm.can_access_all_users_group_id;
SELECT count(*)=1 AND bool_and(profile.desktop_icon_count_display=3)
FROM zulip.zerver_userprofile AS profile JOIN zulip.zerver_realm AS realm ON realm.id=profile.realm_id
WHERE realm.string_id='' AND lower(profile.delivery_email::text)='owner@example.test';
SELECT count(*)=1 AND bool_and(settings.desktop_icon_count_display=4)
FROM zulip.zerver_realmuserdefault AS settings JOIN zulip.zerver_realm AS realm ON realm.id=settings.realm_id
WHERE realm.string_id='';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0483 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0483 "$zulip_db" upgrade
    PGDATABASE=upgrade_0483 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0483-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0483-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0483 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0484' AND '0486';
SELECT count(*)=1 AND bool_and(default_language='en')
FROM zulip.zerver_preregistrationrealm WHERE email='legacy-language@example.test';
SELECT count(*)=1 AND bool_and(flags=11)
FROM zulip.zerver_usermessage AS user_message
JOIN zulip.zerver_userprofile AS account ON account.id=user_message.user_profile_id
JOIN zulip.zerver_realm AS realm ON realm.id=account.realm_id
WHERE realm.string_id='' AND lower(account.delivery_email::text)='owner@example.test' AND user_message.message_id=1;
SELECT count(*)=1 AND bool_and(indisvalid) FROM pg_catalog.pg_index
WHERE indexrelid='zulip.zerver_usermessage_any_mentioned_message_id'::regclass;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0480 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0480 "$zulip_db" upgrade
    PGDATABASE=upgrade_0480 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0480-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0480-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0480 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0481' AND '0483';
SELECT count(*)=1 AND bool_and(uuid='5b2234c4-6df1-4673-9a6d-20ce5637943f'::uuid
    AND uuid_owner_secret='zuliprealm_abcdefghijklmnopqrstuvwx12345678')
FROM zulip.zerver_realm WHERE string_id='';
SELECT count(*)=1 AND bool_and(settings.automatically_follow_topics_policy=3
    AND settings.automatically_unmute_topics_in_muted_streams_policy=2
    AND settings.web_home_view='inbox' AND NOT settings.web_escape_navigates_to_home_view)
FROM zulip.zerver_realmuserdefault AS settings JOIN zulip.zerver_realm AS realm ON realm.id=settings.realm_id
WHERE realm.string_id='';
SELECT count(*)=1 AND bool_and(profile.automatically_follow_topics_policy=3
    AND profile.automatically_unmute_topics_in_muted_streams_policy=2
    AND profile.web_home_view='inbox' AND NOT profile.web_escape_navigates_to_home_view)
FROM zulip.zerver_userprofile AS profile JOIN zulip.zerver_realm AS realm ON realm.id=profile.realm_id
WHERE realm.string_id='' AND lower(profile.delivery_email::text)='owner@example.test';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0478 \
        "$zulip_db" upgrade
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0478 <<'SQL' >"$scratch/upgrade-0478-identity"
SELECT id, uuid, uuid_owner_secret FROM zulip.zerver_realm ORDER BY id;
SQL
    PGDATABASE=upgrade_0478 "$zulip_db" upgrade
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0478 <<'SQL' | cmp - "$scratch/upgrade-0478-identity"
SELECT id, uuid, uuid_owner_secret FROM zulip.zerver_realm ORDER BY id;
SQL
    PGDATABASE=upgrade_0478 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0478-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0478-status.json"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0478 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=2 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0479' AND '0480';
SELECT count(*)>0 AND count(DISTINCT uuid)=count(*) AND bool_and(substr(uuid::text, 15, 1)='4')
FROM zulip.zerver_realm;
SELECT count(*)>0 AND count(DISTINCT uuid_owner_secret)=count(*)
    AND bool_and(uuid_owner_secret ~ '^zuliprealm_[A-Za-z0-9]{32}$') FROM zulip.zerver_realm;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0475 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0475 "$zulip_db" upgrade
    PGDATABASE=upgrade_0475 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0475-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0475-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0475 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0476' AND '0478';
SELECT count(*)>0 AND bool_and(enable_guest_user_indicator) FROM zulip.zerver_realm;
SELECT count(*)>0 AND bool_and(automatically_follow_topics_policy=3
    AND automatically_unmute_topics_in_muted_streams_policy=2) FROM zulip.zerver_realmuserdefault;
SELECT count(*)>0 AND bool_and(automatically_follow_topics_policy=3
    AND automatically_unmute_topics_in_muted_streams_policy=2) FROM zulip.zerver_userprofile;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0471 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0471 "$zulip_db" upgrade
    PGDATABASE=upgrade_0471 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0471-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0471-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0471 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*)=4 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0472' AND '0475';
SELECT count(*)>0 AND bool_and(web_stream_unreads_count_display_policy=2) FROM zulip.zerver_realmuserdefault;
SELECT count(*)>0 AND bool_and(web_stream_unreads_count_display_policy=2) FROM zulip.zerver_userprofile;
SELECT count(*)>0 AND bool_and(jitsi_server_url IS NULL) FROM zulip.zerver_realm;
SELECT to_regclass('zulip.zerver_message_realm_recipient_id') IS NOT NULL
    AND to_regclass('zulip.zerver_realm_unsent_scheduled_messages_by_user') IS NOT NULL
    AND to_regclass('zulip.zerver_message_recipient_subject') IS NULL
    AND to_regclass('zulip.zerver_unsent_scheduled_messages_by_user') IS NULL;
SELECT count(*)=2 FROM pg_statistic_ext WHERE stxnamespace='zulip'::regnamespace
    AND stxname IN ('zerver_message_realm_recipient', 'zerver_message_realm_sender');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0468 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0468 "$zulip_db" upgrade
    PGDATABASE=upgrade_0468 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0468-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0468-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0468 <<'SQL' | diff -u <(printf '%s\n' t t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0469' AND '0471';
SELECT count(*)>0 AND bool_and(admins.usergroup_ptr_id IS NOT NULL
    AND admins.realm_id=realm.id AND admins.is_system_group AND admins.name='role:administrators')
FROM zulip.zerver_realm AS realm LEFT JOIN zulip.zerver_namedusergroup AS admins
ON admins.usergroup_ptr_id=realm.create_multiuse_invite_group_id;
SELECT to_regclass('zulip.zerver_realm_create_multiuse_invite_group_id_28a8b9cb') IS NOT NULL;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0464 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0464 "$zulip_db" upgrade
    PGDATABASE=upgrade_0464 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0464-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0464-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0464 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*)=4 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0465' AND '0468';
SELECT count(*)=1 AND bool_and(filter."order"=filter.id) FROM zulip.zerver_realmfilter AS filter
WHERE filter.pattern='fixture-(?P<num>[0-9]+)';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog WHERE extra_data->>'legacy_notification_fixture'='true';
SELECT count(*)=3 AND bool_and(data::jsonb->>'fixture'='true' AND data::jsonb->>'template_prefix' = CASE address
    WHEN 'day-one@example.test' THEN 'zerver/emails/account_registered'
    WHEN 'day-two@example.test' THEN 'zerver/emails/onboarding_zulip_topics'
    ELSE 'zerver/emails/followup_day1' END)
FROM zulip.zerver_scheduledemail WHERE address IN ('day-one@example.test', 'day-two@example.test', 'other@example.test');
SELECT count(*)=1 FROM zulip.zerver_scheduledmessagenotificationemail AS notice
JOIN zulip.zerver_message AS message ON message.id=notice.message_id
WHERE notice.trigger='direct_message' AND message.content='Native visible message';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0461 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0461 "$zulip_db" upgrade
    PGDATABASE=upgrade_0461 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0461-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0461-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0461 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*)=3 FROM zulip.django_migrations WHERE app='zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0462' AND '0464';
SELECT count(*)=2 AND bool_and(url_template='https://example.test/%7Bfolder%7D/?code={code}')
FROM zulip.zerver_realmplayground WHERE name IN ('Legacy Playground', 'Encoded Playground');
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0460 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0460 "$zulip_db" upgrade
    PGDATABASE=upgrade_0460 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0460-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0460-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0460 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*)=1 FROM zulip.django_migrations WHERE app='zerver'
    AND name='0461_alter_realm_default_code_block_language';
SELECT count(*)>1 AND bool_and(default_code_block_language=CASE WHEN string_id='' THEN '' ELSE 'python' END)
FROM zulip.zerver_realm;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0459 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0459 "$zulip_db" upgrade
    PGDATABASE=upgrade_0459 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0459-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0459-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0459 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*)=1 FROM zulip.django_migrations WHERE app='zerver'
    AND name='0460_backfill_realmauditlog_extradata_to_json_field';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog WHERE extra_data @> '{"fixture_kind":"plain-json","value":7}';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog
    WHERE extra_data @> '{"fixture_kind":"python-literal","tuple":[1,null,true],"delta":-17}';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog WHERE extra_data @> '{"fixture_kind":"conflict","flag":true,
    "inconsistent_old_extra_data_json":{"flag":false}}' AND extra_data ? 'inconsistent_old_extra_data';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog WHERE event_type=124
    AND extra_data @> '{"1":"Former Fixture Name","2":null}';
SELECT count(*)=1 FROM zulip.zerver_realmauditlog WHERE event_type=209
    AND extra_data @> '{"fixture_kind":"existing-discount"}';
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0458 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0458 "$zulip_db" upgrade
    PGDATABASE=upgrade_0458 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0458-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0458-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0458 <<'SQL' | diff -u <(printf '%s\n' t t t t t) -
SELECT count(*)=1 FROM zulip.django_migrations WHERE app='zerver'
    AND name='0459_remove_invalid_characters_from_user_group_name';
SELECT count(*)=1 FROM zulip.zerver_namedusergroup WHERE description='prefix removal' AND name='Incident review';
SELECT count(*)=3 AND bool_and(name='group:' || usergroup_ptr_id)
FROM zulip.zerver_namedusergroup WHERE description IN ('rename collision', 'existing collision', 'empty name');
SELECT count(*)=1 FROM zulip.zerver_namedusergroup WHERE name='Legacy dispatch' AND description='Imported group description';
SELECT count(*)>0 AND bool_and(NOT starts_with(name, '@')) FROM zulip.zerver_namedusergroup WHERE is_system_group;
SQL
    ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
        ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0456 \
        "$zulip_db" upgrade
    PGDATABASE=upgrade_0456 "$zulip_db" upgrade
    PGDATABASE=upgrade_0456 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0456-status.json"
    cmp "$scratch/native-status.json" "$scratch/upgrade-0456-status.json"
    psql -XAtq -v ON_ERROR_STOP=1 -d upgrade_0456 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*)=2 FROM zulip.django_migrations WHERE app='zerver'
    AND name IN ('0457_backfill_scheduledmessagenotificationemail_trigger', '0458_realmauditlog_modified_user_group');
SELECT count(*)=3 AND count(DISTINCT trigger)=3 FROM zulip.zerver_scheduledmessagenotificationemail
    WHERE trigger IN ('stream_wildcard_mentioned', 'stream_wildcard_mentioned_in_followed_topic', 'direct_message');
SELECT count(*)=1 AND bool_and(modified_user_group_id IS NULL)
FROM zulip.zerver_realmauditlog WHERE extra_data @> '{"fixture_kind":"plain-json"}';
SELECT count(*)=1 AND to_regclass('zulip.zerver_realmauditlog_modified_user_group_id_56329312') IS NOT NULL
FROM pg_catalog.pg_constraint WHERE conrelid='zulip.zerver_realmauditlog'::regclass
    AND confrelid='zulip.zerver_namedusergroup'::regclass AND condeferrable AND condeferred;
SQL
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        upgrade_avatars="$scratch/upgrade-0543-avatars"
        read -r avatar_realm avatar_user <<<"$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0543 -c \
            "SELECT realm.id || ' ' || profile.id FROM zulip.zerver_realm AS realm
             JOIN zulip.zerver_userprofile AS profile ON profile.realm_id = realm.id
             WHERE realm.string_id='' AND profile.avatar_source='U'")"
        avatar_missing=$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0543 -c \
            "SELECT profile.id FROM zulip.zerver_realm AS realm JOIN zulip.zerver_userprofile AS profile
               ON profile.realm_id = realm.id WHERE realm.string_id='upgrade-0792-peer' AND profile.avatar_source='U'")
        test -n "$avatar_missing"
        mkdir -p "$upgrade_avatars/$avatar_realm"
        printf %s 'legacy-avatar-salt-0543' >"$upgrade_avatars/.avatar-salt"
        old_digest=$(printf '%slegacy-avatar-salt-0543' "$avatar_user" | sha1sum)
        new_digest=$(printf '%s:6:legacy-avatar-salt-0543' "$avatar_user" | sha256sum)
        old_base="$upgrade_avatars/$avatar_realm/${old_digest:0:40}"
        new_base="$upgrade_avatars/$avatar_realm/${new_digest:0:40}"
        cp "$scratch/avatar-source/21/realm/icon.png" "$old_base.original"
        ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
            ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0543 \
            "$zulip_db" upgrade "$upgrade_avatars"
        PGDATABASE=upgrade_0543 "$zulip_db" upgrade
        PGDATABASE=upgrade_0543 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0543-status.json"
        cmp "$scratch/native-status.json" "$scratch/upgrade-0543-status.json"
        cmp "$old_base.original" "$new_base.original"
        test "$(od -An -tx1 -j16 -N8 "$new_base.png" | tr -d ' \n')" = 0000006400000064
        test "$(od -An -tx1 -j16 -N8 "$new_base-medium.png" | tr -d ' \n')" = 000001f4000001f4
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0543 -v valid="$avatar_user" -v missing="$avatar_missing" <<'SQL' | grep -Fx t
SELECT EXISTS (SELECT FROM zulip.zerver_userprofile WHERE id = :valid AND avatar_source = 'U' AND avatar_version = 6)
    AND EXISTS (SELECT FROM zulip.zerver_userprofile WHERE id = :missing AND avatar_source = 'G' AND avatar_version = 7)
    AND EXISTS (SELECT FROM zulip.zerver_realmauditlog WHERE modified_user_id = :missing AND event_type = 123
        AND acting_user_id IS NULL AND extra_data = '{"avatar_source":"G"}');
SQL
    fi
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0546 <<'SQL' | diff -u <(printf '%s\n' t t t t) -
SELECT count(*) FILTER (WHERE realm.string_id = 'upgrade-0792-peer') = 1
    AND bool_and(initiator.name = 'role:everyone' AND initiator.is_system_group AND initiator.realm_id = realm.id
        AND permitted.is_system_group AND permitted.realm_id = realm.id
        AND permitted.name = CASE WHEN realm.string_id = 'upgrade-0792-peer' THEN 'role:nobody' ELSE 'role:everyone' END)
FROM zulip.zerver_realm AS realm
JOIN zulip.zerver_namedusergroup AS initiator ON initiator.usergroup_ptr_id = realm.direct_message_initiator_group_id
JOIN zulip.zerver_namedusergroup AS permitted ON permitted.usergroup_ptr_id = realm.direct_message_permission_group_id;
SELECT count(*) > 0 AND bool_and(web_navigate_to_sent_message AND web_channel_default_view = 1)
FROM zulip.zerver_realmuserdefault;
SELECT count(*) > 0 AND bool_and(web_navigate_to_sent_message AND web_channel_default_view = 1)
FROM zulip.zerver_userprofile;
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE table_schema = 'zulip'
    AND table_name = 'zerver_realm' AND column_name = 'private_message_policy');
SQL

    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        old_avatars="$scratch/upgrade-0552-avatars"
        old_realm=$(psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0552 -c \
            'SELECT realm_id FROM zulip.zerver_realmemoji WHERE id = 552001')
        images="$old_avatars/$old_realm/emoji/images"
        mkdir -p "$images"
        cp "$scratch/avatar-source/21/realm/icon.png" "$images/imported.gif"
        cp "$scratch/upgrade-0622-files/legacy-image-fixture/animated.gif" "$images/animation.jpg.original"
        printf 'invalid PNG\n' >"$images/corrupt.png"
        if PGDATABASE=upgrade_0552 "$zulip_db" upgrade "$old_avatars"; then
            echo "Expected copying legacy emoji to require the original avatar salt" >&2
            exit 1
        fi
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0552 <<'SQL' | grep -Fx t
SELECT NOT EXISTS (SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0553_copy_emoji_images')
    AND EXISTS (SELECT FROM zulip.zerver_realmemoji WHERE id = 552002 AND file_name = 'animation.jpg');
SQL
        printf %s 'legacy-avatar-salt-0552' >"$scratch/upgrade-0552-avatar-salt"
        ZULIP_NATIVE_LEGACY_AVATAR_SALT_FILE="$scratch/upgrade-0552-avatar-salt" \
            ZULIP_SYSTEM_BOT_REALM=system-test ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false \
            ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test PGDATABASE=upgrade_0552 \
            "$zulip_db" upgrade "$old_avatars"
        PGDATABASE=upgrade_0552 "$zulip_db" upgrade
        PGDATABASE=upgrade_0552 "$zulip_db" export-realm-migration-status >"$scratch/upgrade-0552-status.json"
        cmp "$scratch/native-status.json" "$scratch/upgrade-0552-status.json"
        fixture_name() {
            local digest
            digest=$(printf 'legacy-avatar-salt-0552:%s' "$1" | sha256sum)
            printf '%s.%s' "${digest:0:8}" "$2"
        }
        imported=$(fixture_name 552001 png)
        animation=$(fixture_name 552002 gif)
        missing=$(fixture_name 552003 png)
        corrupt=$(fixture_name 552004 png)
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0552 \
            -v imported="$imported" -v animation="$animation" -v missing="$missing" -v corrupt="$corrupt" <<'SQL' | grep -Fx t
SELECT count(*) = 4 AND bool_and(CASE id
    WHEN 552001 THEN file_name = :'imported' AND NOT is_animated AND NOT deactivated
    WHEN 552002 THEN file_name = :'animation' AND is_animated AND NOT deactivated
    WHEN 552003 THEN file_name = :'missing' AND NOT is_animated AND deactivated
    WHEN 552004 THEN file_name = :'corrupt' AND NOT is_animated AND deactivated END)
FROM zulip.zerver_realmemoji WHERE id BETWEEN 552001 AND 552004;
SQL
        cmp "$images/imported.gif" "$images/$imported.original"
        cmp "$images/animation.jpg.original" "$images/$animation.original"
        test "$(od -An -tx1 -j16 -N8 "$images/$imported" | tr -d ' \n')" = 0000004000000040
        test "$(od -An -tx1 -j6 -N4 "$images/$animation" | tr -d ' \n')" = 40004000
        test -s "$images/still/${animation%.gif}.png"
        cmp "$images/$missing" "$images/$corrupt"
        printf '%s  %s\n' 660843caeb16b9be03579090bf0111a25a2730e3d7bf784e3b98677b9bf9d213 \
            "$images/$missing" | sha256sum --check
    fi

    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        psql -X -v ON_ERROR_STOP=1 -d upgrade_0553 <<'SQL'
DELETE FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0622_backfill_imageattachment_again';
INSERT INTO zulip.zerver_attachment (file_name, path_id, create_time, size, owner_id, realm_id)
SELECT 'animated.gif', 'legacy-image-fixture/animated.gif', now(), 100, id, realm_id
FROM zulip.zerver_userprofile WHERE role = 100 AND is_active AND NOT is_bot ORDER BY id LIMIT 1;
SQL
    fi
    for database in upgrade_0553 upgrade_0557; do
        ZULIP_NATIVE_LOCAL_FILES_DIR="$scratch/upgrade-0622-files" ZULIP_SYSTEM_BOT_REALM=system-test \
            ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false ZULIP_NATIVE_LEGACY_WELCOME_BOT=custom-welcome@example.test \
            PGDATABASE="$database" "$zulip_db" upgrade "$legacy_avatars"
        PGDATABASE="$database" "$zulip_db" upgrade
        PGDATABASE="$database" "$zulip_db" export-realm-migration-status >"$scratch/$database-status.json"
        cmp "$scratch/native-status.json" "$scratch/$database-status.json"
    done
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0553 <<'SQL' | diff -u <(printf '%s\n' t t t t t t) -
SELECT count(*) > 0 AND bool_and(web_font_size_px = 16
    AND web_line_height_percent = 140 AND web_animate_image_previews = 'on_hover')
FROM zulip.zerver_userprofile;
SELECT count(*) > 0 AND bool_and(web_font_size_px = 16
    AND web_line_height_percent = 140 AND web_animate_image_previews = 'on_hover')
FROM zulip.zerver_realmuserdefault;
SELECT NOT EXISTS (SELECT FROM information_schema.columns WHERE
    table_schema = 'zulip' AND table_name IN ('zerver_userprofile', 'zerver_realmuserdefault')
    AND column_name = 'dense_mode');
SELECT character_maximum_length = 40 FROM information_schema.columns WHERE
    (table_schema, table_name, column_name) = ('zulip', 'zerver_onboardingstep', 'onboarding_step');
SELECT count(*) = 4 FROM zulip.auth_permission AS permission
JOIN zulip.django_content_type AS kind ON kind.id = permission.content_type_id
WHERE (kind.app_label, kind.model) = ('zerver', 'imageattachment');
SELECT count(*) = 5 FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0554' AND '0558';
SQL
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0557 <<'SQL' | diff -u <(printf '%s\n' t t) -
SELECT count(*) > 0 AND bool_and(web_font_size_px = 14
    AND web_line_height_percent = 125 AND web_animate_image_previews = 'on_hover')
FROM zulip.zerver_userprofile;
SELECT count(*) > 0 AND bool_and(web_font_size_px = 14
    AND web_line_height_percent = 125 AND web_animate_image_previews = 'on_hover')
FROM zulip.zerver_realmuserdefault;
SQL
    if [ "${ZULIP_TEST_MEDIA_RENDER:-0}" = 1 ]; then
        psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0553 <<'SQL' | diff -u <(printf '%s\n' t) -
SELECT count(*) = 1 AND bool_and(original_width_px = 12 AND original_height_px = 6 AND frames = 2
    AND thumbnail_metadata = '[]'::jsonb)
FROM zulip.zerver_imageattachment WHERE path_id = 'legacy-image-fixture/animated.gif';
SQL
    fi

    ZULIP_NATIVE_LEGACY_PUSH_REDACT_CONTENT=false PGDATABASE=upgrade_0714 "$zulip_db" upgrade "$avatars"
    psql -XAt -v ON_ERROR_STOP=1 -d upgrade_0714 <<'SQL' | diff -u <(printf '%s\n' t) -
SELECT count(*) FILTER (WHERE realm.string_id = '') = 1 AND bool_and((named.is_system_group
    AND named.realm_id = realm.id AND named.name = CASE WHEN realm.string_id = ''
        THEN 'role:administrators' ELSE 'role:members' END) IS TRUE)
FROM zulip.zerver_realm realm LEFT JOIN zulip.zerver_namedusergroup named
    ON named.usergroup_ptr_id = realm.can_set_topics_policy_group_id;
SQL

    createdb occupied
    psql -X -v ON_ERROR_STOP=1 -d occupied <<'SQL'
CREATE TABLE public.existing_application (value text);
INSERT INTO public.existing_application VALUES ('untouched');
SQL
    if PGDATABASE=occupied "$zulip_db" initialize; then
        echo "Initialization unexpectedly accepted an occupied database" >&2
        exit 1
    fi
    test "$(psql -XAt -d occupied -c 'SELECT value FROM public.existing_application')" = untouched
    test -z "$(psql -XAt -d occupied -c "SELECT nspname FROM pg_namespace WHERE nspname = 'zulip'")"
fi
