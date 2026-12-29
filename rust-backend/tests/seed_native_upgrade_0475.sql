DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0476' AND '0478';
ALTER TABLE zulip.zerver_realmuserdefault
    DROP COLUMN automatically_follow_topics_policy,
    DROP COLUMN automatically_unmute_topics_in_muted_streams_policy;
ALTER TABLE zulip.zerver_userprofile
    DROP COLUMN automatically_follow_topics_policy,
    DROP COLUMN automatically_unmute_topics_in_muted_streams_policy;
ALTER TABLE zulip.zerver_realm DROP COLUMN enable_guest_user_indicator;
