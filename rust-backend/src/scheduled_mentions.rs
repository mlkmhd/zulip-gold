//! User and group mentions for scheduled writes. Collect candidates from the
//! original Markdown, then resolve only syntactic spans during rendering.
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

#[cfg(feature = "http")]
use tokio_postgres::{Error, Transaction};

use super::scheduled_channels::Channels;
#[cfg(feature = "http")]
use crate::{
    draft_recipients::is_cross_realm_bot,
    http::{database::postgres_sql, scheduled_permissions},
    markdown_inline_mentions::user_reference,
    markdown_mentions::{possible_group_mentions, possible_user_mentions},
    mention_data::GROUP_MEMBERS_SQL,
    send_permissions::RECURSIVE_GROUP_IDS_SQL,
};
use crate::{
    markdown_code::escape_code,
    markdown_inline_mentions::{
        MentionNotification, MentionUser, UserPolicy, UserReference, group_mention_span,
        prepare_user,
    },
    markdown_mention_syntax::{Kind, find},
};

static POLICY: LazyLock<UserPolicy> = LazyLock::new(|| {
    // Non-ASCII decimal zeroes in Unicode 13, the Python 3.10 baseline.
    // Each decimal set contains ten consecutive characters in value order.
    let zeroes = [
        0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66, 0xde6,
        0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
        0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0,
        0xff10, 0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0,
        0x11650, 0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x16a60, 0x16b50,
        0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e950, 0x1fbf0,
    ];
    let mut unicode_decimal = HashMap::new();
    for zero in zeroes {
        for value in 0..10u8 {
            let digit = char::from_u32(zero + u32::from(value)).expect("decimal digit");
            unicode_decimal.insert(digit, value);
        }
    }
    UserPolicy {
        unicode_decimal,
        max_id_digits: 4300,
    }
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
    #[cfg(feature = "database-admin")]
    require_exact_names: bool,
}

#[cfg(feature = "database-admin")]
pub struct ArchiveMentions(pub(super) Mentions);

#[cfg(feature = "database-admin")]
impl Default for ArchiveMentions {
    fn default() -> Self {
        Self(Mentions {
            require_exact_names: true,
            ..Mentions::default()
        })
    }
}

#[cfg(feature = "database-admin")]
impl ArchiveMentions {
    pub fn add_user(&mut self, id: i32, name: &str, active: bool) {
        self.0.insert(id, name.to_owned(), active);
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Wildcards {
    pub channel: bool,
    pub topic: bool,
}

#[derive(Default)]
pub(super) struct NotificationEffects {
    pub(super) wildcards: Wildcards,
    pub(super) denied_group: Option<String>,
    pub(super) users: BTreeSet<i32>,
    pub(super) groups: BTreeSet<i32>,
}

#[cfg(feature = "http")]
pub(super) async fn group_recipients(
    tx: &Transaction<'_>,
    realm: i32,
    groups: &BTreeSet<i32>,
    members: &[i32],
    individual: &BTreeSet<i32>,
) -> Result<std::collections::BTreeMap<i32, i64>, Error> {
    use std::collections::BTreeMap;
    if groups.is_empty() {
        return Ok(BTreeMap::new());
    }
    let groups = groups.iter().copied().collect::<Vec<_>>();
    let rows = tx
        .query(&postgres_sql(GROUP_MEMBERS_SQL), &[&groups, &realm])
        .await?;
    let mut membership = BTreeMap::<i64, BTreeSet<i32>>::new();
    for row in rows {
        let group = row.try_get::<_, i64>(0)?;
        let user = row.try_get::<_, i32>(1)?;
        membership.entry(group).or_default().insert(user);
    }
    let mut membership = membership.into_iter().collect::<Vec<_>>();
    // The smallest mentioned group takes precedence for a member.
    membership.sort_by_key(|(id, users)| (users.len(), *id));
    let mut recipients = BTreeMap::new();
    for (group, users) in membership {
        for user in users {
            if members.binary_search(&user).is_ok() && !individual.contains(&user) {
                recipients.entry(user).or_insert(group);
            }
        }
    }
    Ok(recipients)
}

impl Mentions {
    #[cfg(any(feature = "http", feature = "database-admin", test))]
    fn insert(&mut self, id: i32, name: String, active: bool) {
        // Django relies on database iteration order for duplicate names.
        // Leave ambiguous name-only mentions to its resolver.
        self.names
            .entry(name.to_lowercase())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(id));
        self.users.insert(id, User { name, active });
    }

    #[cfg(feature = "http")]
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
             JOIN zulip.zerver_userprofile sender ON sender.id = $1
               AND (sender.realm_id = g.realm_id OR (sender.is_bot AND sender.delivery_email = ANY($4::text[])))
             LEFT JOIN zulip.zerver_namedusergroup policy
               ON policy.usergroup_ptr_id = g.can_mention_group_id
             WHERE g.realm_id = $2 AND g.name = ANY($3::text[])",
            postgres_sql(RECURSIVE_GROUP_IDS_SQL)
        );
        let emails: Vec<_> = bots.into_iter().flatten().map(String::as_str).collect();
        let rows = tx
            .query(&query, &[&sender, &realm, &names, &emails])
            .await?;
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

    #[cfg(feature = "http")]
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
            match user_reference(name, &POLICY) {
                Ok(Some((UserReference::Id(id), prefix))) => {
                    ids.push(id);
                    expected.push(prefix.unwrap_or_default());
                }
                // A foreign bot can share a local user's display name.
                // An unrecognized suffix may use a newer Unicode version.
                Ok(Some((UserReference::Name(name), _)))
                    if bots.is_some() && !name.contains('|') =>
                {
                    names.push(name);
                }
                Ok(None) => continue,
                _ => return Ok(None),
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
            hidden = scheduled_permissions::inaccessible_users(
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
        effects: &mut NotificationEffects,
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
                    if effects
                        .denied_group
                        .as_ref()
                        .is_some_and(|other| other != &group.name)
                    {
                        return None;
                    }
                    effects.denied_group = Some(group.name.clone());
                }
                span
            }
            Kind::User => match prepare_user(name, candidate.silent, &POLICY, |reference| {
                let id = match reference {
                    UserReference::Id(id) => id,
                    UserReference::Name(name) => {
                        let id = (*self.names.get(&name.to_lowercase())?)?;
                        #[cfg(feature = "database-admin")]
                        if self.require_exact_names && self.users.get(&id)?.name != name {
                            return None;
                        }
                        id
                    }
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
            Some(MentionNotification::Channel) => effects.wildcards.channel = true,
            // Django collects participants only if its raw candidate
            // scan found a topic wildcard, before Markdown normalization.
            Some(MentionNotification::Topic) => effects.wildcards.topic = self.possible_topic,
            Some(MentionNotification::User(id)) => {
                effects.users.insert(id);
            }
            Some(MentionNotification::Group(id)) => {
                effects.groups.insert(id);
            }
            None => {}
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
    use crate::{scheduled_body::Body, scheduled_emoji::Emoji};

    fn render(mentions: &Mentions, text: &str) -> Option<String> {
        Body::render_message(text.into(), None, &Emoji::default(), "", mentions)
            .map(|body| body.html)
    }

    #[test]
    fn decimal_sets_match_the_unicode_baseline() {
        let decimal = regex::Regex::new(r"^\d$").unwrap();
        let mut count = 0;
        for ch in ('\u{80}'..=char::MAX).filter(|&ch| {
            decimal.is_match(ch.encode_utf8(&mut [0; 4]))
                && !crate::markdown_lists::is_decimal_digit_after_unicode_13(ch)
        }) {
            assert_eq!(
                POLICY.unicode_decimal.get(&ch),
                Some(&((count % 10) as u8)),
                "{ch:?}"
            );
            count += 1;
        }
        assert_eq!(count, POLICY.unicode_decimal.len());
    }

    #[test]
    fn names_are_case_insensitive_but_id_prefixes_are_exact() {
        let mut mentions = Mentions::default();
        mentions.insert(8, "Alice".to_owned(), true);
        let html = r#"<p><span class="user-mention" data-user-id="8">@Alice</span></p>"#;
        for text in [
            "@**Alice**",
            "@**alice**",
            "@**|8**",
            "@**Alice|8**",
            "@**|۰٨**",
            "@**Alice|०８**",
        ] {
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
