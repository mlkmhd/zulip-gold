#[cfg(feature = "python")]
pub(crate) const LINK_SQL: &str = "
    INSERT INTO zulip.zerver_attachment_scheduled_messages
        (attachment_id, scheduledmessage_id)
    VALUES (%s, %s)
    ON CONFLICT DO NOTHING
";

#[cfg(feature = "python")]
pub(crate) const LOOK_UP_ATTACHMENT_SQL: &str = "
    SELECT id, owner_id, realm_id, is_realm_public
    FROM zulip.zerver_attachment WHERE path_id = %s
";

#[cfg(feature = "python")]
pub(crate) const RELOAD_ATTACHMENT_SQL: &str = "
    SELECT id, owner_id, realm_id, is_realm_public
    FROM zulip.zerver_attachment WHERE id = %s
";

#[cfg(feature = "python")]
pub(crate) const LINK_EXISTING_SQL: &str = "
    WITH attachment AS MATERIALIZED (
        SELECT id FROM zulip.zerver_attachment
        WHERE id = %s
        FOR KEY SHARE
    ), linked AS (
        INSERT INTO zulip.zerver_attachment_scheduled_messages
            (attachment_id, scheduledmessage_id)
        SELECT id, %s FROM attachment
        ON CONFLICT DO NOTHING
    )
    SELECT EXISTS (SELECT 1 FROM attachment)
";

// Keep the attachment row locks used by the ORM path before removing links.
pub(crate) const UNLINK_SQL: &str = "
    WITH locked_attachments AS (
        SELECT id FROM zulip.zerver_attachment
        WHERE path_id = ANY(%s::text[])
        FOR NO KEY UPDATE
    )
    DELETE FROM zulip.zerver_attachment_scheduled_messages AS link
    USING locked_attachments AS attachment
    WHERE link.attachment_id = attachment.id AND link.scheduledmessage_id = %s
";
