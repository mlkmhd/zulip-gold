DO $set_password$
DECLARE
    input_subdomain text;
    input_email text;
    input_hash text;
    target_user integer;
    target_realm integer;
BEGIN
    SELECT value INTO STRICT input_subdomain FROM pg_temp.zulip_password_input WHERE name = 'subdomain';
    SELECT value INTO STRICT input_email FROM pg_temp.zulip_password_input WHERE name = 'email';
    SELECT value INTO STRICT input_hash FROM pg_temp.zulip_password_input WHERE name = 'password_hash';
    SELECT u.id, r.id INTO target_user, target_realm
    FROM zulip.zerver_userprofile AS u JOIN zulip.zerver_realm AS r ON r.id = u.realm_id
    WHERE r.string_id = input_subdomain AND upper(u.delivery_email) = upper(input_email)
        AND NOT r.deactivated AND u.is_active AND NOT u.is_bot
        AND NOT u.is_mirror_dummy AND NOT u.is_deleted
    FOR NO KEY UPDATE OF u FOR SHARE OF r;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'No active human account with that delivery email in the organization';
    END IF;
    UPDATE zulip.zerver_userprofile SET password = input_hash WHERE id = target_user;

    -- USER_PASSWORD_CHANGED, attributed to the affected account. An
    -- offline administrator has no authenticated Zulip acting user.
    INSERT INTO zulip.zerver_realmauditlog (
        realm_id, modified_user_id, event_type, event_time, backfilled, extra_data
    ) VALUES (target_realm, target_user, 122, transaction_timestamp(), false, '{}'::jsonb);
END
$set_password$;
