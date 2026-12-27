BEGIN;
SELECT owner.id AS viewer, owner.realm_id AS realm, bot.id AS sender, client.id AS client
FROM zulip.zerver_userprofile owner
JOIN zulip.zerver_realm root ON root.id = owner.realm_id AND root.string_id = ''
CROSS JOIN zulip.zerver_userprofile bot
JOIN zulip.zerver_realm internal ON internal.id = bot.realm_id AND internal.string_id = 'zulipinternal'
CROSS JOIN zulip.zerver_client client
WHERE owner.role = 100 AND owner.is_active AND bot.is_bot AND bot.is_active
  AND bot.email = 'welcome-bot@zulip.com' AND client.name = 'Internal' \gset

INSERT INTO zulip.zerver_huddle (huddle_hash, group_size) VALUES (:'huddle_hash', 2)
RETURNING id AS group_id \gset
INSERT INTO zulip.zerver_recipient (type_id, type) VALUES (:group_id, 3)
RETURNING id AS recipient_id \gset
UPDATE zulip.zerver_huddle SET recipient_id = :recipient_id WHERE id = :group_id;
INSERT INTO zulip.zerver_subscription
    (recipient_id, user_profile_id, active, is_user_active, is_muted, color, pin_to_top)
VALUES (:recipient_id, :viewer, true, true, false, '#c2c2c2', false),
       (:recipient_id, :sender, true, true, false, '#c2c2c2', false);
INSERT INTO zulip.zerver_message
    (realm_id, sender_id, recipient_id, sending_client_id, subject, content, rendered_content,
     rendered_content_version, date_sent, has_attachment, has_image, has_link, is_channel_message)
VALUES (:realm, :sender, :recipient_id, :client, '', 'Native system bot greeting',
        '<p>Native system bot greeting</p>', 1, clock_timestamp(), false, false, false, false)
RETURNING id AS message_id \gset
INSERT INTO zulip.zerver_usermessage (user_profile_id, message_id, flags)
VALUES (:viewer, :message_id, 2048);
SELECT json_build_object('sender', :sender, 'id', :message_id);
COMMIT;
