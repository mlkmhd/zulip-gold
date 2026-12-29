DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0525' AND '0530';
DROP TABLE zulip.zerver_presencesequence;
DELETE FROM zulip.auth_permission WHERE content_type_id = (
    SELECT id FROM zulip.django_content_type WHERE (app_label, model) = ('zerver', 'presencesequence')
);
DELETE FROM zulip.django_content_type WHERE (app_label, model) = ('zerver', 'presencesequence');
ALTER TABLE zulip.zerver_userpresence DROP COLUMN last_update_id;
INSERT INTO zulip.zerver_userpresence (last_connected_time, last_active_time, realm_id, user_profile_id)
SELECT '2020-03-01 00:00:00+00'::timestamptz, '2020-03-01 00:00:00+00'::timestamptz, account.realm_id, account.id
FROM zulip.zerver_userprofile AS account JOIN zulip.zerver_realm AS realm ON realm.id = account.realm_id
WHERE realm.string_id = '' AND account.role = 100 AND NOT account.is_bot
ON CONFLICT (user_profile_id) DO UPDATE SET
    last_connected_time = EXCLUDED.last_connected_time, last_active_time = EXCLUDED.last_active_time;
DROP INDEX zulip.zerver_realmauditlog_user_activations_idx;
ALTER TABLE zulip.fts_update_log ALTER COLUMN id TYPE integer;
ALTER SEQUENCE zulip.fts_update_log_id_seq AS integer;
ALTER TABLE zulip.zerver_useractivityinterval ALTER COLUMN id TYPE integer;
ALTER SEQUENCE zulip.zerver_useractivityinterval_id_seq AS integer;
ALTER TABLE zulip.zerver_useractivity ALTER COLUMN id TYPE integer;
ALTER SEQUENCE zulip.zerver_useractivity_id_seq AS integer;
