use std::fmt::Write as _;

use tokio_postgres::{Error, GenericClient};

use super::public_settings::BrandingPolicy;

const TEMPLATE: &str = include_str!("../../../zerver/lib/llms_txt.template");

pub(super) enum Document {
    Delegate,
    NoPublicChannels,
    Text(String),
}

pub(super) async fn read(
    db: &impl GenericClient,
    subdomain: &str,
    policy: &BrandingPolicy,
) -> Result<Document, Error> {
    let rows = db
        .query(
            "SELECT realm.name AS realm_name, stream.id::bigint AS channel_id,
                    stream.name AS channel_name
             FROM zulip.zerver_realm AS realm
             LEFT JOIN zulip.zerver_stream AS stream
               ON stream.realm_id = realm.id
              AND $2 AND realm.plan_type::integer <> $3 AND realm.enable_spectator_access
              AND stream.is_web_public AND NOT stream.invite_only
              AND stream.history_public_to_subscribers
             WHERE realm.string_id = $1 AND NOT realm.deactivated
             ORDER BY stream.name",
            &[
                &subdomain,
                &policy.web_public_streams_enabled,
                &policy.limited_plan,
            ],
        )
        .await?;
    let Some(first) = rows.first() else {
        return Ok(Document::Delegate);
    };
    let Some(initial_id) = first.try_get::<_, Option<i64>>("channel_id")? else {
        return Ok(Document::NoPublicChannels);
    };
    let mut listing = String::new();
    for (index, row) in rows.iter().enumerate() {
        let id: i64 = row.try_get("channel_id")?;
        let name: &str = row.try_get("channel_name")?;
        if index != 0 {
            listing.push('\n');
        }
        write!(&mut listing, "- {name} ({id})").expect("writing to a String is infallible");
    }
    let realm_name: &str = first.try_get("realm_name")?;
    Ok(Document::Text(render(
        realm_name,
        &policy.realm_url(subdomain),
        initial_id,
        &listing,
    )))
}

fn render(realm_name: &str, server_url: &str, channel_id: i64, channel_list: &str) -> String {
    let narrow = format!(
        r#"[{{"operator":"channels","operand":"web-public"}},{{"operator":"channel","operand":{channel_id}}},{{"operator":"topic","operand":"TOPIC_NAME"}}]"#
    );
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("anchor", "oldest")
        .append_pair("num_before", "0")
        .append_pair("num_after", "100")
        .append_pair("narrow", &narrow)
        .finish();
    let example_url = format!("{server_url}/json/messages?{query}");

    let mut fragments = TEMPLATE.split("${");
    let mut output = fragments.next().unwrap_or_default().to_owned();
    for fragment in fragments {
        let (key, remainder) = fragment
            .split_once('}')
            .expect("valid document placeholder");
        let value = match key {
            "realm_name" => realm_name,
            "server_url" => server_url,
            "example_url" => &example_url,
            "channel_list" => channel_list,
            _ => panic!("unknown document placeholder {key}"),
        };
        output.push_str(value);
        output.push_str(remainder);
    }
    output.push('\n');
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_preserves_literal_channel_names_and_encodes_a_numeric_example() {
        let document = render("تیم", "https://zulip.test", 17, "- ${server_url} (17)");
        assert!(document.starts_with("# تیم\n"));
        assert!(document.contains(
            "GET https://zulip.test/json/messages?anchor=oldest&num_before=0&num_after=100&narrow=%5B%7B%22operator%22%3A%22channels%22%2C%22operand%22%3A%22web-public%22%7D%2C%7B%22operator%22%3A%22channel%22%2C%22operand%22%3A17%7D"
        ));
        assert!(document.ends_with("- ${server_url} (17)\n\n"));
    }

    #[tokio::test]
    #[ignore = "requires an empty PostgreSQL database"]
    async fn only_channels_in_the_selected_realm_with_web_public_history_are_listed() {
        let dsn = std::env::var("ZULIP_LLMS_TEST_DATABASE_URL").unwrap();
        let (mut client, connection) = tokio_postgres::connect(&dsn, tokio_postgres::NoTls)
            .await
            .unwrap();
        let driver = tokio::spawn(connection);
        let tx = client.transaction().await.unwrap();
        tx.batch_execute(
            "CREATE SCHEMA zulip;
             CREATE TABLE zulip.zerver_realm (id int, string_id text, name text,
               plan_type smallint, enable_spectator_access bool, deactivated bool);
             CREATE TABLE zulip.zerver_stream (id int, realm_id int, name text,
               is_web_public bool, invite_only bool, history_public_to_subscribers bool);
             INSERT INTO zulip.zerver_realm VALUES
               (1, 'main', 'تیم', 1, true, false), (2, 'other', 'Other', 1, true, false),
               (3, 'limited', 'Limited', 2, true, false), (4, 'closed', 'Closed', 1, false, false),
               (5, 'inactive', 'Inactive', 1, true, true);
             INSERT INTO zulip.zerver_stream VALUES
               (10, 1, 'Zeta', true, false, true), (20, 1, 'Alpha', true, false, true),
               (21, 1, 'Private', true, true, true), (22, 1, 'Restricted', true, false, false),
               (23, 1, 'Public', false, false, true), (30, 2, 'Another realm', true, false, true),
               (40, 3, 'Limited channel', true, false, true),
               (50, 4, 'Closed channel', true, false, true),
               (60, 5, 'Inactive organization', true, false, true);",
        )
        .await
        .unwrap();
        let mut policy = BrandingPolicy {
            root_domain_uri: "https://testserver".to_owned(),
            external_host: "testserver".to_owned(),
            external_uri_scheme: "https://".to_owned(),
            realm_hosts: Default::default(),
            markdown_version: 0,
            default_description: String::new(),
            web_public_streams_enabled: true,
            limited_plan: 2,
            enable_gravatar: false,
            default_icon_url: String::new(),
            public_upload_base: None,
        };
        let Document::Text(text) = read(&tx, "main", &policy).await.unwrap() else {
            panic!("expected the web-public channel listing");
        };
        assert_eq!(
            text,
            render(
                "تیم",
                "https://main.testserver",
                20,
                "- Alpha (20)\n- Zeta (10)"
            )
        );
        for subdomain in ["closed", "limited"] {
            assert!(matches!(
                read(&tx, subdomain, &policy).await.unwrap(),
                Document::NoPublicChannels
            ));
        }
        for subdomain in ["inactive", "missing"] {
            assert!(matches!(
                read(&tx, subdomain, &policy).await.unwrap(),
                Document::Delegate
            ));
        }
        policy.web_public_streams_enabled = false;
        assert!(matches!(
            read(&tx, "main", &policy).await.unwrap(),
            Document::NoPublicChannels
        ));
        tx.rollback().await.unwrap();
        drop(client);
        driver.await.unwrap().unwrap();
    }
}
