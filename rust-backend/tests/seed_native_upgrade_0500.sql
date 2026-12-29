DELETE FROM zulip.django_migrations WHERE app = 'zerver'
    AND substring(name FROM '^[0-9]{4}') BETWEEN '0501' AND '0502';
DELETE FROM zulip.zerver_onboardingstep
WHERE onboarding_step IN ('intro_inbox_view_modal', 'intro_recent_view_modal');
