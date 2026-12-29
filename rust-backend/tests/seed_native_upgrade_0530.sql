DELETE FROM zulip.django_migrations WHERE app = 'zerver' AND name = '0531_convert_most_ids_to_bigints';
UPDATE zulip.zerver_realm SET create_public_stream_policy = 1 WHERE string_id = '';
ALTER TABLE zulip.zerver_usergroupmembership ALTER COLUMN user_group_id TYPE integer;
ALTER TABLE zulip.zerver_usergroup ALTER COLUMN id TYPE integer;
ALTER SEQUENCE zulip.zerver_usergroup_id_seq AS integer;
ALTER TABLE zulip.zerver_attachment_messages ALTER COLUMN id TYPE integer;
ALTER SEQUENCE zulip.zerver_attachment_messages_id_seq AS integer;
