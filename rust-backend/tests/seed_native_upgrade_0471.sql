DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0472' AND '0475';
ALTER TABLE zulip.zerver_realm DROP COLUMN jitsi_server_url;
ALTER TABLE zulip.zerver_realmuserdefault DROP COLUMN web_stream_unreads_count_display_policy;
ALTER TABLE zulip.zerver_userprofile DROP COLUMN web_stream_unreads_count_display_policy;
DROP INDEX zulip.zerver_message_realm_recipient_id, zulip.zerver_message_realm_recipient_date_sent,
    zulip.zerver_message_realm_sender_recipient, zulip.zerver_message_realm_date_sent,
    zulip.zerver_message_realm_upper_subject, zulip.zerver_message_realm_recipient_upper_subject,
    zulip.zerver_message_realm_recipient_subject, zulip.zerver_message_realm_id,
    zulip.zerver_realm_unsent_scheduled_messages_by_user;
DROP STATISTICS zulip.zerver_message_realm_recipient, zulip.zerver_message_realm_sender;
CREATE INDEX upper_subject_idx ON zulip.zerver_message (upper(subject));
CREATE INDEX zerver_message_recipient_upper_subject
    ON zulip.zerver_message (recipient_id, upper(subject), id DESC NULLS LAST);
CREATE INDEX zerver_message_recipient_subject ON zulip.zerver_message (recipient_id, subject, id DESC NULLS LAST);
CREATE INDEX zerver_unsent_scheduled_messages_by_user
    ON zulip.zerver_scheduledmessage (sender_id, delivery_type, scheduled_timestamp) WHERE NOT delivered;
