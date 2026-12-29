# Source from a running native installation fixture with its query and schedule_request helpers.
query <rust-backend/tests/seed_native_full_members.sql >"$scratch/full-members-fixtures"
full_members_channel=$(jq -er '.channel | numbers' "$scratch/full-members-fixtures")
full_members_group=$(jq -er '.group | numbers' "$scratch/full-members-fixtures")
full_members_audits=$(query -c "SELECT count(*) FROM zulip.zerver_realmauditlog
    WHERE event_type = 725 AND extra_data->>'trigger' = 'user_membership_changed'")
for transition in promotion demotion; do
    jq -er --arg name "full-$transition" '.accounts[$name] | "user = \"" + .email + ":" + .key + "\""' \
        "$scratch/full-members-fixtures" >"$scratch/full-$transition-auth"
    schedule_request register --config "$scratch/full-$transition-auth" --data-urlencode 'event_types=["stream","user_group"]' \
        | jq -ejr 'select(.last_event_id == -1) | .queue_id | strings' >"$scratch/full-$transition-queue"
done
docker compose restart scheduled-worker
for transition in promotion demotion; do
    if [ "$transition" = promotion ]; then stream_op=create; group_op=add_members; else stream_op=delete; group_op=remove_members; fi
    full_member=$(jq -er --arg name "full-$transition" '.accounts[$name].id | numbers' "$scratch/full-members-fixtures")
    for attempt in $(seq 1 30); do
        events=$(schedule_request events --config "$scratch/full-$transition-auth" --get \
            --data-urlencode "queue_id@$scratch/full-$transition-queue" --data-urlencode 'last_event_id=-1' \
            --data-urlencode 'dont_block=true')
        if jq -e --arg stream_op "$stream_op" --arg group_op "$group_op" --argjson channel "$full_members_channel" \
            --argjson group "$full_members_group" --argjson user "$full_member" '
                any(.events[]; .type == "stream" and .op == $stream_op and (any(.streams[]?; .stream_id == $channel) or ((.stream_ids // []) | index($channel) != null)))
                and any(.events[]; .type == "user_group" and .op == $group_op and .group_id == $group and (.user_ids | index($user) != null))
            ' <<<"$events" >/dev/null; then
            break
        fi
        test "$attempt" -lt 30
        sleep 1
    done
    schedule_request events --config "$scratch/full-$transition-auth" --request DELETE \
        --data-urlencode "queue_id@$scratch/full-$transition-queue" | jq -e '.result == "success"' >/dev/null
done
test "$(query --set=group="$full_members_group" --set=previous="$full_members_audits" <<'SQL'
SELECT ARRAY['full-promotion@example.test'] = ARRAY(
    SELECT account.email::text FROM zulip.zerver_usergroupmembership AS membership
    JOIN zulip.zerver_userprofile AS account ON account.id = membership.user_profile_id
    WHERE membership.user_group_id = :group AND account.email IN (
        'full-promotion@example.test', 'full-demotion@example.test', 'full-provisional@example.test'
    ) ORDER BY account.email
) AND 2 = (
    SELECT count(*) FROM zulip.zerver_realmauditlog AS audit
    JOIN zulip.zerver_userprofile AS account ON account.id = audit.modified_user_id
    WHERE audit.modified_user_group_id = :group AND audit.acting_user_id IS NULL
        AND ((audit.event_type = 703 AND account.email = 'full-promotion@example.test')
          OR (audit.event_type = 704 AND account.email = 'full-demotion@example.test'))
) AND :previous + 2 = (
    SELECT count(*) FROM zulip.zerver_realmauditlog
    WHERE event_type = 725 AND extra_data->>'trigger' = 'user_membership_changed'
);
SQL
)" = t
query --set=realm="$(jq -er '.realm | numbers' "$scratch/full-members-fixtures")" \
    --set=waiting="$(jq -er '.waiting_period | numbers' "$scratch/full-members-fixtures")" \
    --set=workplace="$(jq -er '.workplace_group | numbers' "$scratch/full-members-fixtures")" <<'SQL' >/dev/null
UPDATE zulip.zerver_realm SET waiting_period_threshold=:waiting, workplace_users_group_id=:workplace WHERE id=:realm;
SQL
printf 'Native full member reconciliation updated memberships, audit records, and channel access events.\n'
