pub(crate) const INSERT_MEMBERSHIPS: &str = "
INSERT INTO zulip.zerver_usergroupmembership (user_profile_id, user_group_id)
SELECT %s::integer, group_id
FROM unnest(%s::bigint[]) WITH ORDINALITY AS membership(group_id, position)
ORDER BY position";

pub(crate) const INSERT_AUDIT: &str = "
WITH request(realm, actor, target, joined, count_data, groups) AS (
    VALUES (%s::integer, %s::integer, %s::integer, %s::timestamptz,
            %s::text::jsonb, %s::bigint[])
)
INSERT INTO zulip.zerver_realmauditlog
    (realm_id, acting_user_id, modified_user_id, modified_user_group_id,
     event_type, event_time, extra_data, backfilled)
SELECT request.realm, request.actor, request.target, ordered.group_id,
       CASE WHEN ordered.group_id IS NULL THEN 101 ELSE 703 END,
       request.joined,
       CASE WHEN ordered.group_id IS NULL THEN request.count_data ELSE '{}'::jsonb END,
       false
FROM request CROSS JOIN LATERAL (
    SELECT NULL::bigint AS group_id, 0 AS position
    UNION ALL
    SELECT group_id, position
    FROM unnest(request.groups) WITH ORDINALITY AS membership(group_id, position)
) AS ordered
ORDER BY ordered.position";
