-- Include private attachment links and the clients referenced by private state.
, scheduled_attachment_links AS (
    SELECT link.attachment_id, s.id AS scheduled_id
    FROM scheduled s
    JOIN zulip.zerver_attachment_scheduled_messages link ON link.scheduledmessage_id = s.id
    WHERE :'include_content'::boolean
), private_clients AS (
    SELECT sending_client_id AS id FROM scheduled
    UNION
    SELECT a.client_id FROM zulip.zerver_useractivity a JOIN private_profiles p ON p.id = a.user_profile_id
    WHERE :'include_scheduled'::boolean
    UNION
    SELECT a.client_id FROM zulip.zerver_userstatus a JOIN private_profiles p ON p.id = a.user_profile_id
    WHERE :'include_scheduled'::boolean
)
