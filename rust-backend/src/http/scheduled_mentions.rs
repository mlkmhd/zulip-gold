//! User and group mentions for scheduled writes. Collect candidates from the
//! original Markdown, then resolve only syntactic spans during rendering.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use tokio_postgres::{Error, Transaction};

use super::database::postgres_sql;
use super::scheduled_channels::Channels;
use crate::{
    draft_recipients::is_cross_realm_bot,
    markdown_code::escape_code,
    markdown_inline_mentions::{
        MentionNotification, MentionUser, UserPolicy, UserReference, group_mention_span,
        prepare_user,
    },
    markdown_mention_syntax::{Kind, find},
    markdown_mentions::{possible_group_mentions, possible_user_mentions},
    send_permissions::RECURSIVE_GROUP_IDS_SQL,
};

static POLICY: LazyLock<UserPolicy> = LazyLock::new(|| UserPolicy {
    unicode_decimal: HashMap::new(),
    max_id_digits: 4300,
});

struct Group {
    id: i32,
    name: String,
    system: bool,
    deactivated: bool,
    allowed: bool,
}

impl Group {
    fn display_name(&self) -> Option<&str> {
        if !self.system {
            return Some(&self.name);
        }
        // Django's unsafe_timeout runs Markdown in a separate thread
        // using LANGUAGE_CODE (en-us), even on localized HTTP requests.
        Some(match self.name.as_str() {
            "role:nobody" => "Nobody",
            "role:owners" => "Owners",
            "role:administrators" => "Administrators",
            "role:moderators" => "Moderators",
            "role:fullmembers" => "Full members",
            "role:members" => "Members",
            "role:everyone" => "Everyone",
            "role:internet" => "Everyone on the internet",
            _ => return None,
        })
    }
}

struct User {
    name: String,
    active: bool,
}

#[derive(Default)]
pub(super) struct Mentions {
    pub(super) channels: Channels,
    groups: HashMap<String, Group>,
    users: HashMap<i32, User>,
    names: HashMap<String, Option<i32>>,
    checked_users: HashSet<String>,
    checked_groups: HashSet<String>,
    possible_topic: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Wildcards {
    pub channel: bool,
    pub topic: bool,
}

impl Mentions {
    fn insert(&mut self, id: i32, name: String, active: bool) {
        // Django relies on database iteration order for duplicate names.
        // Leave ambiguous name-only mentions to its resolver.
        self.names
            .entry(name.to_lowercase())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(id));
        self.users.insert(id, User { name, active });
    }

    async fn load_groups(
        &mut self,
        tx: &Transaction<'_>,
        realm: i32,
        sender: i32,
        content: &str,
        bots: Option<&HashSet<String>>,
    ) -> Result<bool, Error> {
        let candidates = possible_group_mentions(content);
        if candidates.is_empty() {
            return Ok(true);
        }
        // Walk from the active sender to all parent groups once. Each
        // subgroup is a NamedUserGroup, but a policy itself may be an
        // anonymous group. The message length bounds the set of names.
        let names: Vec<_> = candidates.keys().collect();
        let query = format!(
            "SELECT g.usergroup_ptr_id, g.name, g.deactivated, g.is_system_group,
                    policy.name AS policy, sender.delivery_email,
                    (sender.is_active AND g.can_mention_group_id IN ({})) AS member
             FROM zulip.zerver_namedusergroup g
             JOIN zulip.zerver_userprofile sender ON sender.id = $1 AND sender.realm_id = g.realm_id
             LEFT JOIN zulip.zerver_namedusergroup policy
               ON policy.usergroup_ptr_id = g.can_mention_group_id
             WHERE g.realm_id = $2 AND g.name = ANY($3::text[])",
            postgres_sql(RECURSIVE_GROUP_IDS_SQL)
        );
        let rows = tx.query(&query, &[&sender, &realm, &names]).await?;
        self.checked_groups = candidates.into_keys().collect();
        for row in rows {
            let name: String = row.try_get("name")?;
            let Some(id) = i32::try_from(row.try_get::<_, i64>("usergroup_ptr_id")?).ok() else {
                return Ok(false);
            };
            let deactivated: bool = row.try_get("deactivated")?;
            let allowed = if deactivated
                || row.try_get::<_, Option<&str>>("policy")? == Some("role:everyone")
            {
                true
            } else {
                let Some(bots) = bots else {
                    return Ok(false);
                };
                !is_cross_realm_bot(row.try_get("delivery_email")?, bots)
                    && row.try_get::<_, bool>("member")?
            };
            let key = name.to_lowercase();
            if self
                .groups
                .insert(
                    key,
                    Group {
                        id,
                        name,
                        system: row.try_get("is_system_group")?,
                        deactivated,
                        allowed,
                    },
                )
                .is_some()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) async fn load(
        tx: &Transaction<'_>,
        realm: i32,
        sender: i32,
        content: &str,
        bots: Option<&HashSet<String>>,
    ) -> Result<Option<Self>, Error> {
        let mut result = Self::default();
        if content.contains("#**") {
            result.channels = Channels::load(tx, realm, sender, content).await?;
        }
        if !content.contains("@*") && !content.contains("@_*") {
            return Ok(Some(result));
        }
        if content.contains(['\x02', '\x03']) {
            return Ok(None);
        }
        if !result.load_groups(tx, realm, sender, content, bots).await? {
            return Ok(None);
        }
        let (candidates, topic, _) = possible_user_mentions(content);
        result.possible_topic = topic;
        if candidates.is_empty() {
            return Ok(Some(result));
        }
        let mut ids = Vec::new();
        let mut expected = Vec::new();
        let mut names = Vec::new();
        for name in &candidates {
            if let Some((prefix, digits)) = name.rsplit_once('|') {
                if digits.is_empty()
                    || digits.len() > POLICY.max_id_digits
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return Ok(None);
                }
                if let Ok(id) = digits.parse::<i32>() {
                    ids.push(id);
                    expected.push(prefix);
                }
            } else {
                // A foreign bot can share a local user's display name.
                if bots.is_none() {
                    return Ok(None);
                }
                names.push(name.as_str());
            }
        }
        let emails: Vec<_> = bots.into_iter().flatten().map(String::as_str).collect();
        // Match UserFilter.Q before building either lookup. Even a
        // mention inside code can contribute candidates to the snapshot.
        // A name can match many accounts. Cap duplicate results without
        // limiting how many distinct users a message can mention.
        let max_rows = candidates.len().max(64);
        let limit = max_rows as i64 + 1;
        let rows = tx
            .query(
                "SELECT u.id, u.full_name, u.is_active, sender.role, r.can_access_all_users_group_id
             FROM zulip.zerver_userprofile u
             JOIN zulip.zerver_userprofile sender ON sender.id = $1 AND sender.realm_id = $2
             JOIN zulip.zerver_realm r ON r.id = sender.realm_id
             WHERE (u.realm_id = $2 OR u.email = ANY($3::text[]))
               AND (EXISTS (SELECT 1 FROM unnest($4::integer[], $5::text[]) AS refs(id, name)
                            WHERE u.id = refs.id AND (refs.name = '' OR upper(u.full_name) = upper(refs.name)))
                    OR upper(u.full_name) IN
                    (SELECT upper(name) FROM unnest($6::text[]) AS names(name)))
             LIMIT $7",
                &[&sender, &realm, &emails, &ids, &expected, &names, &limit],
            )
            .await?;
        if rows.len() > max_rows {
            return Ok(None);
        }
        let mut hidden = HashSet::new();
        if let Some(first) = rows.first()
            && first.try_get::<_, i16>("role")? == 600
        {
            let users = rows
                .iter()
                .map(|row| row.try_get("id"))
                .collect::<Result<Vec<i32>, _>>()?;
            hidden = super::scheduled_permissions::inaccessible_users(
                tx,
                sender,
                first.try_get("can_access_all_users_group_id")?,
                &users,
            )
            .await?;
        }
        for row in rows {
            let id = row.try_get(0)?;
            if !hidden.contains(&id) {
                result.insert(id, row.try_get(1)?, row.try_get(2)?);
            }
        }
        if bots.is_some() {
            result.checked_users = candidates;
        }
        Ok(Some(result))
    }

    pub(super) fn render<'a>(
        &self,
        html: &mut String,
        token: &'a str,
        wildcards: &mut Wildcards,
        denied: &mut Option<String>,
    ) -> Option<&'a str> {
        let kind = if token.starts_with("@**") || token.starts_with("@_**") {
            Kind::User
        } else {
            Kind::Group
        };
        let candidate = find(token, 0, kind).ok()??;
        if candidate.range.start != 0 || token[candidate.range.end..].starts_with('*') {
            return None;
        }
        let name = &token[candidate.name];
        if name.contains(['<', '>', '`', '[', ']', '\\']) || name.chars().any(char::is_control) {
            return None;
        }
        // Unresolved mentions are ordinary Markdown. Leave the stars for
        // the emphasis parser and never copy any hidden account metadata.
        let unresolved = |html: &mut String| {
            let prefix = if candidate.silent { "@_" } else { "@" };
            html.push_str(prefix);
            token.strip_prefix(prefix)
        };
        let mut span = match kind {
            Kind::Group => {
                let Some(group) = self.groups.get(&name.to_lowercase()) else {
                    if self.checked_groups.contains(name) {
                        return unresolved(html);
                    }
                    return None;
                };
                let span = group_mention_span(
                    group.id,
                    group.display_name()?,
                    candidate.silent,
                    group.deactivated,
                );
                if span.notification.is_some() && !group.allowed {
                    // The order of multiple group permission failures depends
                    // on database iteration order in the reference backend.
                    if denied.as_ref().is_some_and(|other| other != &group.name) {
                        return None;
                    }
                    *denied = Some(group.name.clone());
                }
                span
            }
            Kind::User => match prepare_user(name, candidate.silent, &POLICY, |reference| {
                let id = match reference {
                    UserReference::Id(id) => id,
                    UserReference::Name(name) => (*self.names.get(&name.to_lowercase())?)?,
                };
                let user = self.users.get(&id)?;
                Some(MentionUser {
                    id,
                    full_name: &user.name,
                    is_active: user.active,
                })
            })
            .ok()?
            {
                Some(span) => span,
                None if self.checked_users.contains(name)
                    && self.names.get(&name.to_lowercase()) != Some(&None) =>
                {
                    return unresolved(html);
                }
                None => return None,
            },
        };
        match span.notification {
            Some(MentionNotification::Channel) => wildcards.channel = true,
            // Django collects participants only if its raw candidate
            // scan found a topic wildcard, before Markdown normalization.
            Some(MentionNotification::Topic) => wildcards.topic = self.possible_topic,
            _ => {}
        }
        if span.text.contains(['&', '<', '>']) || span.text.chars().any(char::is_control) {
            return None;
        }
        // Scheduled messages notify only the owner. The delivery worker
        // resolves the mentions and sends notifications at delivery time.
        span.attributes.sort_unstable_by_key(|&(key, _)| key);
        html.push_str("<span");
        for (key, value) in span.attributes {
            html.push(' ');
            html.push_str(&super::scheduled_body::attribute(key, &value));
        }
        html.push('>');
        html.push_str(&escape_code(&span.text));
        html.push_str("</span>");
        Some(&token[candidate.range.end..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{scheduled_body::Body, scheduled_emoji::Emoji};

    fn render(mentions: &Mentions, text: &str) -> Option<String> {
        Body::render_message(text.into(), None, &Emoji::default(), "", mentions)
            .map(|body| body.html)
    }

    #[test]
    fn names_are_case_insensitive_but_id_prefixes_are_exact() {
        let mut mentions = Mentions::default();
        mentions.insert(8, "Alice".to_owned(), true);
        let html = r#"<p><span class="user-mention" data-user-id="8">@Alice</span></p>"#;
        for text in ["@**Alice**", "@**alice**", "@**|8**", "@**Alice|8**"] {
            assert_eq!(render(&mentions, text).as_deref(), Some(html));
        }
        for text in ["@**Bob|8**", "@**alice|8**", "@**|9**", "x@**Alice**"] {
            assert!(render(&mentions, text).is_none());
        }
        mentions.insert(9, "ALICE".to_owned(), true);
        assert!(render(&mentions, "@**alice**").is_none());
        assert_eq!(render(&mentions, "@**Alice|8**").as_deref(), Some(html));
    }

    #[test]
    fn unresolved_candidates_use_emphasis_without_exposing_account_data() {
        let mut mentions = Mentions::default();
        mentions.insert(8, "Alice".to_owned(), true);
        mentions
            .checked_users
            .extend(["Bob|8".to_owned(), "|9".to_owned()]);
        mentions.checked_groups.insert("Unknown".to_owned());
        assert_eq!(
            render(&mentions, "@**Bob|8** @_**|9** @*Unknown*").unwrap(),
            "<p>@<strong>Bob|8</strong> @_<strong>|9</strong> @<em>Unknown</em></p>"
        );
        assert!(render(&mentions, "@**|7**").is_none());
    }

    #[test]
    fn quoted_and_inactive_mentions_are_silent() {
        let mut mentions = Mentions::default();
        mentions.insert(7, "سارا".to_owned(), true);
        let silent = r#"<span class="user-mention silent" data-user-id="7">سارا</span>"#;
        let quote = render(&mentions, "> @**سارا**").unwrap();
        assert_eq!(
            quote,
            format!("<blockquote>\n<p>{silent}</p>\n</blockquote>")
        );
        let explicit = render(&mentions, "@_**|7**").unwrap();
        assert_eq!(explicit, format!("<p>{silent}</p>"));
        mentions.insert(8, "Bob".to_owned(), false);
        assert_eq!(
            render(&mentions, "@**|8**").unwrap(),
            r#"<p><span class="user-mention silent" data-user-id="8">Bob</span></p>"#
        );
    }

    #[test]
    fn denied_group_mentions_ignore_silent_and_literal_references() {
        let mut mentions = Mentions::default();
        for (id, name) in [(1, "Team"), (2, "Old"), (3, "Others")] {
            mentions.groups.insert(
                name.to_lowercase(),
                Group {
                    id,
                    name: name.to_owned(),
                    system: false,
                    deactivated: id == 2,
                    allowed: false,
                },
            );
        }
        let parse =
            |text: &str| Body::render_message(text.into(), None, &Emoji::default(), "", &mentions);
        let active = parse("@*Team* @*Team*").unwrap();
        assert_eq!(active.denied_group(), Some("Team"));
        assert!(parse("@*Team* @*Others*").is_none());
        for raw in ["@_*Team*", "> @*Team*", "@*Old*"] {
            let body = parse(raw).unwrap();
            assert!(body.denied_group().is_none());
            assert!(body.html.contains("user-group-mention silent"));
        }
        let code = parse("`@*Team*`").unwrap();
        assert_eq!(code.html, "<p><code>@*Team*</code></p>");
        assert!(code.denied_group().is_none());
    }

    #[test]
    fn system_labels_are_for_display_only() {
        let mut mentions = Mentions::default();
        for name in ["role:fullmembers", "role:unknown"] {
            mentions.groups.insert(
                name.to_owned(),
                Group {
                    id: 8,
                    name: name.to_owned(),
                    system: true,
                    deactivated: false,
                    allowed: false,
                },
            );
        }
        let body = Body::render_message(
            "@*role:fullmembers*".into(),
            None,
            &Emoji::default(),
            "",
            &mentions,
        )
        .unwrap();
        assert_eq!(body.denied_group(), Some("role:fullmembers"));
        assert_eq!(
            body.html,
            r#"<p><span class="user-group-mention" data-user-group-id="8">@Full members</span></p>"#
        );
        assert!(render(&mentions, "@_*role:unknown*").is_none());
    }

    #[test]
    fn only_active_wildcards_apply_to_the_audience() {
        let mentions = Mentions {
            possible_topic: true,
            ..Default::default()
        };
        let flags = |text: &str| {
            Body::render_message(text.into(), None, &Emoji::default(), "", &mentions)
                .unwrap()
                .wildcards()
        };
        for text in ["@**stream**", "@**everyone**", "@**all**", "@**channel**"] {
            assert!(flags(text).channel);
            assert!(!flags(text).topic);
        }
        assert!(flags("- @**topic**").topic);
        assert!(!flags("@_**topic**").topic);
        assert!(!flags("> @**all**").channel);
        assert!(!flags("`@**topic**`").topic);
    }
}
