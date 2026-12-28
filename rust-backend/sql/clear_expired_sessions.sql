DELETE FROM zulip.django_session WHERE expire_date < statement_timestamp();
