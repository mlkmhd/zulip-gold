use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use tokio_postgres::{Error, Row, Transaction};

use super::{
    ScheduledWriteConfig,
    form::Form,
    native_website_previews,
    scheduled_body::{Body, Linkifiers},
    scheduled_emoji::Emoji,
    scheduled_mentions::Mentions,
    scheduled_previews::{self, Thumbnail},
};

pub(super) const PATH: &str = "/api/v1/messages/render";
pub(super) const SESSION_PATH: &str = "/json/messages/render";
pub(super) const FIELDS: &[&str] = &["content", "populate_url_embed_data", "client"];

pub(super) fn django_fallback(browser: bool) -> Response {
    let location = if browser {
        "@zulip_django_message_render_web"
    } else {
        "@zulip_django_message_render_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", location)],
    )
        .into_response()
}

pub(super) struct Input {
    pub content: String,
    populate_url_embed_data: bool,
}

impl Input {
    pub fn from_form(form: &Form, config: &ScheduledWriteConfig) -> Option<Self> {
        let content = form.value("content")?;
        let populate_url_embed_data = form
            .json_bool("populate_url_embed_data")
            .ok()?
            .unwrap_or(false);
        if form.post_value("method").is_some()
            || (populate_url_embed_data && !config.native_website_previews)
            || content.chars().count() > config.max_message_length
            || content.contains('\0')
            || content != content.trim()
        {
            return None;
        }
        Some(Self {
            content: content.to_owned(),
            populate_url_embed_data,
        })
    }
}

pub(super) struct Preview {
    pub html: String,
    pub thumbnails: Vec<Thumbnail>,
    pub website_draft: Option<(String, Vec<String>)>,
}

pub(super) async fn preview(
    transaction: &Transaction<'_>,
    config: &ScheduledWriteConfig,
    realm: i32,
    sender: i32,
    input: &Input,
) -> Result<Option<Preview>, Error> {
    let content = &input.content;
    let Some(snapshot) = Snapshot::load(transaction, config, realm, sender, content).await? else {
        return Ok(None);
    };
    let origin = config.realm_urls.get(&realm).map(String::as_str);
    let rules = snapshot.rules()?;
    let Some(mut body) = snapshot.render(content.clone(), origin, &rules) else {
        return Ok(None);
    };
    let Some(thumbnails) =
        scheduled_previews::prepare(transaction, realm, &mut body, config).await?
    else {
        return Ok(None);
    };
    let website_draft = if input.populate_url_embed_data {
        let settings = transaction.query_one(
            "SELECT realm.inline_url_embed_preview, realm.inline_image_preview,
                NOT realm.deactivated AND NOT account.is_bot AS eligible
             FROM zulip.zerver_userprofile account JOIN zulip.zerver_realm realm ON account.realm_id=realm.id
             WHERE account.id=$1 AND realm.id=$2",
            &[&sender, &realm],
        ).await?;
        let eligible: bool = settings.try_get("eligible")?;
        let settings = native_website_previews::PreviewSettings {
            cards: settings.try_get("inline_url_embed_preview")?,
            images: settings.try_get("inline_image_preview")?,
        };
        let urls = origin.filter(|_| eligible).map_or_else(Vec::new, |origin| {
            native_website_previews::candidates(&body.html, origin, settings)
        });
        Some((content.clone(), urls))
    } else {
        None
    };
    Ok(Some(Preview {
        html: body.html,
        thumbnails,
        website_draft,
    }))
}

pub(super) struct Snapshot<'a> {
    emoji: Emoji<'a>,
    mentions: Mentions,
    language: String,
    filters: Vec<Row>,
}

impl<'a> Snapshot<'a> {
    pub async fn load(
        transaction: &Transaction<'_>,
        config: &'a ScheduledWriteConfig,
        realm: i32,
        sender: i32,
        content: &str,
    ) -> Result<Option<Self>, Error> {
        let emoji = match &config.emoji {
            Some(catalog) => {
                // Removing control bytes can form emoji names that were absent
                // when Django chose which custom emoji and emoticons to load.
                if content.contains([':', ';', '<']) && content.contains(['\x02', '\x03']) {
                    return Ok(None);
                }
                catalog
                    .for_message(transaction, realm, sender, content)
                    .await?
            }
            None => Emoji::default(),
        };
        let language = if content.contains("```")
            || content.contains("~~~")
            || content.contains(['\x02', '\x03'])
        {
            transaction
                .query_one(
                    "SELECT default_code_block_language FROM zulip.zerver_realm WHERE id = $1",
                    &[&realm],
                )
                .await?
                .try_get(0)?
        } else {
            String::new()
        };
        let Some(mentions) = Mentions::load(
            transaction,
            realm,
            sender,
            content,
            config.cross_realm_bot_emails.as_deref(),
        )
        .await?
        else {
            return Ok(None);
        };
        let filters = transaction
            .query(
                r#"SELECT pattern, url_template FROM zulip.zerver_realmfilter
                   WHERE realm_id = $1 ORDER BY "order""#,
                &[&realm],
            )
            .await?;
        Ok(Some(Self {
            emoji,
            mentions,
            language,
            filters,
        }))
    }

    pub fn rules(&self) -> Result<Linkifiers<'_>, Error> {
        let mut rules = Linkifiers::default();
        for filter in &self.filters {
            rules.add(filter.try_get(0)?, filter.try_get(1)?);
        }
        Ok(rules)
    }

    pub fn render(
        &self,
        content: String,
        origin: Option<&str>,
        rules: &Linkifiers<'_>,
    ) -> Option<Body> {
        Body::render_with_rules(
            content,
            origin,
            &self.emoji,
            &self.language,
            &self.mentions,
            rules,
        )
    }
}
