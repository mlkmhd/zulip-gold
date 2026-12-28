-- Django records a replacement once the migrations it replaces have run.
INSERT INTO zulip.django_migrations (app, name, applied)
SELECT replacement.app, replacement.squashed, clock_timestamp()
FROM (VALUES
    ('analytics', '0021_alter_fillstate_id', '0001_squashed_0021_alter_fillstate_id'),
    ('confirmation', '0014_confirmation_confirmatio_content_80155a_idx', '0001_squashed_0014_confirmation_confirmatio_content_80155a_idx'),
    ('corporate', '0044_convert_ids_to_bigints', '0001_squashed_0044_convert_ids_to_bigints'),
    ('phonenumber', '0001_initial', '0001_squashed_0001_initial'),
    ('zerver', '0569_remove_userprofile_tutorial_status', '0001_squashed_0569'),
    ('zilencer', '0064_remotezulipserver_last_merge_base', '0001_squashed_0064_remotezulipserver_last_merge_base')
) AS replacement(app, last_original, squashed)
WHERE EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = replacement.app AND name = replacement.last_original
) AND NOT EXISTS (
    SELECT FROM zulip.django_migrations WHERE app = replacement.app AND name = replacement.squashed
);
