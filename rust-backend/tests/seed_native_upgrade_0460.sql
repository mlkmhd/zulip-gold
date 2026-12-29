DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND name = '0461_alter_realm_default_code_block_language';
ALTER TABLE zulip.zerver_realm ALTER COLUMN default_code_block_language DROP NOT NULL;
UPDATE zulip.zerver_realm SET default_code_block_language = CASE WHEN string_id = '' THEN NULL ELSE 'python' END;
