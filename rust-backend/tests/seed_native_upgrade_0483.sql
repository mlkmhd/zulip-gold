DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0484' AND '0486';
ALTER TABLE zulip.zerver_preregistrationrealm DROP COLUMN default_language;
DROP INDEX zulip.zerver_usermessage_any_mentioned_message_id;

INSERT INTO zulip.zerver_preregistrationrealm (name, org_type, string_id, email, status)
VALUES ('Historical language fixture', 0, 'legacy-language', 'legacy-language@example.test', 0);

UPDATE zulip.zerver_usermessage AS user_message SET flags = 480 | 11
FROM zulip.zerver_userprofile AS account, zulip.zerver_realm AS realm
WHERE user_message.user_profile_id=account.id AND account.realm_id=realm.id AND realm.string_id=''
    AND lower(account.delivery_email::text)='owner@example.test' AND user_message.message_id=1;
