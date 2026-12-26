-- Organization and profile consent policy used by private data exports.
WITH realm AS MATERIALIZED (
    SELECT id, string_id FROM zulip.zerver_realm WHERE string_id = :'realm'
), consenting_humans AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u
    JOIN realm r ON r.id = u.realm_id
    WHERE u.allow_private_data_export AND NOT u.is_bot
), consenting AS MATERIALIZED (
    SELECT u.id FROM zulip.zerver_userprofile u
    JOIN realm r ON r.id = u.realm_id
    WHERE u.allow_private_data_export
        OR (u.is_bot AND u.bot_owner_id IN (SELECT id FROM consenting_humans))
        OR (u.is_mirror_dummy AND NOT u.is_deleted)
),
