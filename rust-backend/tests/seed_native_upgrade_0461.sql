DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0462' AND '0464';
ALTER TABLE zulip.zerver_realmplayground ADD COLUMN url_prefix text;
UPDATE zulip.zerver_realmplayground SET url_prefix = replace(url_template, '{code}', '');
ALTER TABLE zulip.zerver_realmplayground DROP COLUMN url_template, ALTER COLUMN url_prefix SET NOT NULL;
INSERT INTO zulip.zerver_realmplayground (name, pygments_language, url_prefix, realm_id)
SELECT entry.name, 'python', entry.prefix, realm.id
FROM zulip.zerver_realm AS realm CROSS JOIN (VALUES
    ('Legacy Playground', 'https://example.test/{folder}/?code='),
    ('Encoded Playground', 'https://example.test/%7Bfolder%7D/?code=')
) AS entry(name, prefix)
WHERE realm.string_id='';
