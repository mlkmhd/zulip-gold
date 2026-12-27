use std::{
    collections::HashSet,
    io,
    path::Path,
    time::{Duration, SystemTime},
};

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_postgres::{Error, GenericClient, Transaction};

use super::{
    ScheduledWriteConfig,
    form::Form,
    locale::Locales,
    scheduled_write::{Preparation, Resolution, ScheduledWrite},
};
use crate::draft_recipients::is_cross_realm_bot;

pub(super) const PATH: &str = "/api/v1/users/me/onboarding_steps";
pub(super) const SESSION_PATH: &str = "/json/users/me/onboarding_steps";
pub(super) const FIELDS: &[&str] = &[
    "client",
    "onboarding_step",
    "schedule_navigation_tour_video_reminder_delay",
];
const NAVIGATION_VIDEO: &str = "navigation_tour_video";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Step {
    #[serde(rename = "type")]
    kind: StepKind,
    name: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum StepKind {
    OneTimeNotice,
    OneTimeAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    tutorial_enabled: bool,
    navigation_tour_video_url: Option<String>,
    steps: Vec<Step>,
}

impl Policy {
    pub fn from_file(path: &Path) -> io::Result<Self> {
        let settings: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        let mut names = HashSet::new();
        if settings.steps.is_empty()
            || settings.steps.iter().any(|step| {
                step.name.is_empty()
                    || step.name.len() > 40
                    || !step.name.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                    })
                    || !names.insert(step.name.as_str())
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid onboarding step catalog",
            ));
        }
        Ok(settings)
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.steps.iter().any(|step| step.name == name)
    }

    pub(super) async fn mark(
        &self,
        tx: &Transaction<'_>,
        actor: i32,
        step: &str,
    ) -> Result<Value, Error> {
        tx.execute(
            "INSERT INTO zulip.zerver_onboardingstep (user_id, onboarding_step, timestamp)
             VALUES ($1, $2, clock_timestamp()) ON CONFLICT (user_id, onboarding_step) DO NOTHING",
            &[&actor, &step],
        )
        .await?;
        Ok(json!({"type": "onboarding_steps", "onboarding_steps": self.unseen(tx, actor).await?}))
    }

    pub(super) fn navigation_tour_video_url(&self) -> Option<&str> {
        self.navigation_tour_video_url.as_deref()
    }

    pub(super) async fn unseen(
        &self,
        database: &impl GenericClient,
        actor: i32,
    ) -> Result<Value, Error> {
        let mut unseen = Vec::new();
        if self.tutorial_enabled {
            let seen: HashSet<String> = database
                .query(
                    "SELECT onboarding_step FROM zulip.zerver_onboardingstep WHERE user_id=$1",
                    &[&actor],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<Result<_, _>>()?;
            unseen.extend(self.steps.iter().filter(|step| {
                !seen.contains(&step.name)
                    && (self.navigation_tour_video_url.is_some() || step.name != NAVIGATION_VIDEO)
            }));
        }
        Ok(json!(unseen))
    }
}

pub(super) struct Input {
    pub step: String,
    pub delay: Option<Duration>,
}

impl Input {
    pub(super) fn from_form(form: &Form) -> Option<Self> {
        if form.value("method").is_some() {
            return None;
        }
        let step = form.value("onboarding_step")?;
        let delay = match form.value("schedule_navigation_tour_video_reminder_delay") {
            Some(value) => Some(serde_json::from_str::<u64>(value).ok()?),
            None => None,
        };
        if delay
            .is_some_and(|seconds| step != NAVIGATION_VIDEO || seconds == 0 || seconds > 31_536_000)
        {
            return None;
        }
        Some(Self {
            step: step.to_owned(),
            delay: delay.map(Duration::from_secs),
        })
    }
}

pub(super) struct Reminder<'a> {
    pub request: ScheduledWrite,
    pub job: super::scheduled_write::Prepared<'a, super::scheduled_write::Resolved>,
    pub client: i32,
    pub delivery: SystemTime,
}

pub(super) async fn prepare_reminder<'a>(
    tx: Transaction<'a>,
    policy: &Policy,
    config: &ScheduledWriteConfig,
    (actor, realm): (i32, i32),
    delay: Duration,
    (locales, language): (&Locales, &str),
) -> Result<Option<Reminder<'a>>, Error> {
    let (Some(email), Some(bots), Some(url)) = (
        &config.welcome_bot,
        &config.cross_realm_bot_emails,
        &policy.navigation_tour_video_url,
    ) else {
        return Ok(None);
    };
    if !is_cross_realm_bot(email, bots) || super::video_call_create::origin(url).is_none() {
        return Ok(None);
    }
    let Some(row) = tx
        .query_opt(
            "SELECT bot.id, c.id, clock_timestamp()
         FROM zulip.zerver_userprofile bot
         JOIN zulip.zerver_client c ON c.name = 'Internal'
         WHERE upper(bot.email::text) = upper($1::text) AND bot.is_bot AND bot.is_active",
            &[email],
        )
        .await?
    else {
        return Ok(None);
    };
    let sender: i32 = row.try_get(0)?;
    let time: SystemTime = row.try_get(2)?;
    let Some(delivery) = time.checked_add(delay) else {
        return Ok(None);
    };
    let content = locales.gettext(language,
        "\nYou asked to watch the [Welcome to Zulip video]({navigation_tour_video_url}) later. Is this a good time?\n",
    ).replace("{navigation_tour_video_url}", url);
    let request = ScheduledWrite::internal_direct(actor, content, config.clone());
    let Preparation::Ready(prepared) = request.prepare(tx, sender, realm, locales).await? else {
        return Ok(None);
    };
    if !prepared.thumbnails.is_empty() {
        return Ok(None);
    }
    let Resolution::Ready(job) = prepared.resolve(false).await? else {
        return Ok(None);
    };
    Ok(Some(Reminder {
        request,
        job,
        client: row.try_get(1)?,
        delivery,
    }))
}

pub(super) fn django_fallback(browser: bool) -> Response {
    let destination = if browser {
        "@zulip_django_onboarding_write_web"
    } else {
        "@zulip_django_onboarding_write_api"
    };
    (
        StatusCode::NOT_IMPLEMENTED,
        [("x-accel-redirect", destination)],
    )
        .into_response()
}
