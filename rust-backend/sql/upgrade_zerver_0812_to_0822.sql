-- Keep Django's migration ledger during the transition so the same database
-- can still be opened by the matching Django release.
LOCK TABLE zulip.django_migrations IN SHARE ROW EXCLUSIVE MODE;

DO $upgrade$
DECLARE
    migration record;
    statement text;
    predecessor text;
BEGIN
    FOR migration IN
        SELECT * FROM (VALUES
            (1, ARRAY['0812_delete_inaccessible_user_topics'],
                '0813_alter_preregistrationuser_external_auth_id_and_more', ARRAY[
                    'ALTER TABLE zulip.zerver_preregistrationuser ALTER COLUMN external_auth_id TYPE text',
                    'ALTER TABLE zulip.zerver_preregistrationuser ALTER COLUMN external_auth_method_name TYPE text'
                ]),
            (2, ARRAY['0801_realmexport_backfill_export_from_prior_server_status'],
                '0814_backfill_userprofile_is_deleted', ARRAY[$sql$
                    UPDATE zulip.zerver_userprofile AS profile
                    SET is_deleted = true
                    WHERE profile.is_mirror_dummy AND NOT profile.is_active AND NOT profile.is_deleted
                        AND EXISTS (
                            SELECT FROM zulip.zerver_realmauditlog AS audit
                            WHERE audit.realm_id = profile.realm_id
                                AND audit.modified_user_id = profile.id
                                -- USER_DELETED and USER_DELETED_PRESERVING_MESSAGES
                                AND audit.event_type IN (106, 107)
                        )
                $sql$]),
            (3, ARRAY['0813_alter_preregistrationuser_external_auth_id_and_more',
                      '0814_backfill_userprofile_is_deleted'], '0815_merge', ARRAY[]::text[]),
            (4, ARRAY['0815_merge'], '0816_enable_full_width_by_default', ARRAY[
                'UPDATE zulip.zerver_realmuserdefault SET fluid_layout_width = true WHERE NOT fluid_layout_width',
                'UPDATE zulip.zerver_userprofile SET fluid_layout_width = true WHERE NOT fluid_layout_width'
            ]),
            (5, ARRAY['0816_enable_full_width_by_default'], '0817_userprofile_web_ui_version', ARRAY[
                -- Historical data updates and this schema change share a transaction.
                'SET CONSTRAINTS ALL IMMEDIATE',
                'SET CONSTRAINTS ALL DEFERRED',
                $sql$ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_ui_version varchar(7) DEFAULT '' NOT NULL$sql$,
                'ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_ui_version DROP DEFAULT'
            ]),
            (6, ARRAY['0817_userprofile_web_ui_version'], '0818_userprofile_web_display_preferences', ARRAY[
                $sql$ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_calendar varchar(12) DEFAULT 'auto' NOT NULL$sql$,
                'ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_calendar DROP DEFAULT',
                $sql$ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_font varchar(12) DEFAULT 'auto' NOT NULL$sql$,
                'ALTER TABLE zulip.zerver_userprofile ALTER COLUMN web_font DROP DEFAULT'
            ]),
            (7, ARRAY['0818_userprofile_web_display_preferences'], '0819_fork_stream_icon_key', ARRAY[
                'ALTER TABLE zulip.zerver_stream ADD COLUMN icon_key uuid NULL'
            ]),
            (8, ARRAY['0819_fork_stream_icon_key'], '0820_realm_enable_reaction_notifications', ARRAY[
                'ALTER TABLE zulip.zerver_realm ADD COLUMN enable_reaction_notifications boolean DEFAULT true NOT NULL'
            ]),
            (9, ARRAY['0820_realm_enable_reaction_notifications'], '0821_realm_expire_saved_messages', ARRAY[
                'ALTER TABLE zulip.zerver_realm ADD COLUMN expire_saved_messages boolean DEFAULT false NOT NULL'
            ]),
            (10, ARRAY['0821_realm_expire_saved_messages'], '0822_userprofile_web_left_sidebar_show_avatars', ARRAY[
                'ALTER TABLE zulip.zerver_userprofile ADD COLUMN web_left_sidebar_show_avatars boolean DEFAULT true NOT NULL'
            ])
        ) AS steps(step, predecessors, name, statements)
        ORDER BY step
    LOOP
        FOREACH predecessor IN ARRAY migration.predecessors LOOP
            IF NOT EXISTS (
                SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = predecessor
            ) THEN
                RAISE EXCEPTION 'Missing prerequisite zerver migration %', predecessor;
            END IF;
        END LOOP;

        IF EXISTS (
            SELECT FROM zulip.django_migrations WHERE app = 'zerver' AND name = migration.name
        ) THEN
            CONTINUE;
        END IF;

        FOREACH statement IN ARRAY migration.statements LOOP
            EXECUTE statement;
        END LOOP;
        INSERT INTO zulip.django_migrations (app, name, applied)
        VALUES ('zerver', migration.name, clock_timestamp());
    END LOOP;
END
$upgrade$;
