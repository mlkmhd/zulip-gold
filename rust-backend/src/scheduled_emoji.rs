#[cfg(feature = "http")]
use std::path::Path;
use std::{collections::HashMap, fmt::Write, sync::LazyLock};

use regex::Regex;
#[cfg(any(feature = "http", feature = "database-admin", test))]
use serde::Deserialize;
#[cfg(feature = "http")]
use tokio_postgres::{Error, Transaction};

use crate::markdown_native_inline::{EMOTICON_CONVERSIONS, emoticon_terminal};
use crate::markdown_unicode_emoji::{self, UnicodeEmoji};

static SHORTCODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":[\p{L}\p{N}_+-]+:").expect("valid emoji pattern"));

#[cfg(any(feature = "http", feature = "database-admin", test))]
#[derive(Deserialize)]
struct Codes {
    emoticon_conversions: HashMap<String, String>,
    codepoint_to_name: HashMap<String, String>,
    name_to_codepoint: HashMap<String, String>,
}

#[cfg(any(feature = "http", feature = "database-admin"))]
#[derive(Deserialize)]
struct Names {
    canonical_name: String,
    aliases: Vec<String>,
}

pub struct ScheduledEmoji {
    unicode: UnicodeEmoji,
    names: HashMap<String, String>,
    #[cfg(feature = "http")]
    url_base: Option<String>,
}

impl ScheduledEmoji {
    #[cfg(feature = "http")]
    pub(super) fn code_for_name(&self, name: &str) -> Option<&str> {
        self.names.get(name).map(String::as_str)
    }

    #[cfg(feature = "http")]
    pub(super) fn contains_code(&self, code: &str) -> bool {
        self.unicode.names.contains_key(code)
    }

    #[cfg(feature = "http")]
    pub fn load(path: &Path, url_base: Option<&str>) -> Result<Self, Box<dyn std::error::Error>> {
        let codes: Codes = serde_json::from_slice(&std::fs::read(path)?)?;
        if codes.emoticon_conversions.len() != EMOTICON_CONVERSIONS.len()
            || EMOTICON_CONVERSIONS.iter().any(|&(raw, syntax)| {
                codes.emoticon_conversions.get(raw).map(String::as_str) != Some(syntax)
                    || !codes
                        .name_to_codepoint
                        .contains_key(&syntax[1..syntax.len() - 1])
            })
        {
            return Err("Unsupported scheduled message emoticon catalog".into());
        }
        Self::new(codes, url_base).map_err(Into::into)
    }

    #[cfg(any(feature = "http", feature = "database-admin"))]
    pub fn builtin() -> Result<Self, Box<dyn std::error::Error>> {
        let catalog: HashMap<String, Names> =
            serde_json::from_str(include_str!("../data/emoji_names.json"))?;
        let mut codepoint_to_name = HashMap::with_capacity(catalog.len());
        let mut name_to_codepoint = HashMap::new();
        for (code, entry) in catalog {
            name_to_codepoint.insert(entry.canonical_name.clone(), code.clone());
            for alias in entry.aliases {
                name_to_codepoint.insert(alias, code.clone());
            }
            codepoint_to_name.insert(code, entry.canonical_name);
        }
        Self::new(
            Codes {
                emoticon_conversions: HashMap::new(),
                codepoint_to_name,
                name_to_codepoint,
            },
            None,
        )
        .map_err(Into::into)
    }

    #[cfg(any(feature = "http", feature = "database-admin", test))]
    fn new(codes: Codes, url_base: Option<&str>) -> Result<Self, &'static str> {
        #[cfg(not(feature = "http"))]
        let _ = (url_base, &codes.emoticon_conversions);
        // The catalog supplies text and class names in generated HTML.
        if codes.codepoint_to_name.is_empty()
            || codes.name_to_codepoint.is_empty()
            || codes.codepoint_to_name.values().any(|name| {
                name.is_empty()
                    || !name
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '+'))
            })
            || codes.name_to_codepoint.values().any(|code| {
                code.split('-').any(|part| {
                    !(4..=6).contains(&part.len()) || !part.bytes().all(|b| b.is_ascii_hexdigit())
                })
            })
        {
            return Err("Invalid scheduled message emoji catalog");
        }
        Ok(Self {
            unicode: UnicodeEmoji {
                regex_version: markdown_unicode_emoji::REGEX_VERSION.to_owned(),
                names: codes.codepoint_to_name,
            },
            names: codes.name_to_codepoint,
            #[cfg(feature = "http")]
            url_base: url_base.map(str::to_owned),
        })
    }

    #[cfg(feature = "http")]
    pub(super) async fn for_message<'a>(
        &'a self,
        tx: &Transaction<'_>,
        realm: i32,
        sender: i32,
        content: &str,
    ) -> Result<Emoji<'a>, Error> {
        let mut emoji = Emoji {
            catalog: Some(self),
            ..Default::default()
        };
        if EMOTICON_CONVERSIONS
            .iter()
            .any(|&(literal, _)| content.contains(literal))
        {
            emoji.translate = tx
                .query_one(
                    "SELECT translate_emoticons FROM zulip.zerver_userprofile
                 WHERE id = $1",
                    &[&sender],
                )
                .await?
                .try_get(0)?;
        }
        let names: Vec<_> = SHORTCODE
            .find_iter(content)
            .map(|token| &content[token.start() + 1..token.end() - 1])
            .collect();
        if !names.is_empty() {
            for row in tx
                .query(
                    "SELECT name, file_name FROM zulip.zerver_realmemoji
                 WHERE realm_id = $1 AND NOT deactivated AND file_name IS NOT NULL
                   AND name = ANY($2::text[])",
                    &[&realm, &names],
                )
                .await?
            {
                let name: String = row.try_get(0)?;
                let file: String = row.try_get(1)?;
                let url = self
                    .url_base
                    .as_ref()
                    .filter(|_| !file.contains('/') && !matches!(file.as_str(), "" | "." | ".."))
                    .map(|base| format!("{base}{realm}/emoji/images/{file}"));
                emoji.custom.insert(name, url);
            }
        }
        Ok(emoji)
    }
}

#[derive(Default)]
pub(super) struct Emoji<'a> {
    catalog: Option<&'a ScheduledEmoji>,
    translate: bool,
    custom: HashMap<String, Option<String>>,
}

fn span(html: &mut String, code: &str, syntax: &str) {
    let title = syntax[1..syntax.len() - 1].replace('_', " ");
    write!(html, r#"<span aria-label="{title}" class="emoji emoji-{code}" role="img" title="{title}">{syntax}</span>"#).unwrap();
}

fn image(html: &mut String, src: &str, syntax: &str) -> Option<()> {
    if !(src.starts_with("https://")
        || src.starts_with("http://")
        || (src.starts_with('/') && !src.starts_with("//")))
        || !src.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'/' | b'-' | b'_' | b'~')
        })
    {
        return None;
    }
    let title = syntax[1..syntax.len() - 1].replace('_', " ");
    write!(
        html,
        r#"<img alt="{syntax}" class="emoji" src="{src}" title="{title}">"#
    )
    .unwrap();
    Some(())
}

#[cfg(feature = "database-admin")]
impl Emoji<'static> {
    pub(super) fn for_archive(
        content: &str,
        allow_builtin: bool,
        emoticon_translation: Option<bool>,
    ) -> Option<Self> {
        let has_emoticon = EMOTICON_CONVERSIONS
            .iter()
            .any(|&(literal, _)| content.contains(literal));
        let catalog = if allow_builtin && (emoticon_translation.is_some() || !has_emoticon) {
            static BUILTIN: LazyLock<Option<ScheduledEmoji>> =
                LazyLock::new(|| ScheduledEmoji::builtin().ok());
            BUILTIN.as_ref()
        } else {
            None
        };
        // Without the catalog any matching emoticon must be deferred.
        if has_emoticon && emoticon_translation == Some(true) && catalog.is_none() {
            return None;
        }
        Some(Self {
            catalog,
            translate: emoticon_translation.unwrap_or(false),
            ..Self::default()
        })
    }
}

impl Emoji<'_> {
    pub(super) fn text(
        &self,
        html: &mut String,
        input: &str,
        at_start: bool,
        at_end: bool,
    ) -> Option<()> {
        let Some(catalog) = self.catalog else {
            // Some emoji sequences consist only of letters or numbers
            // and combining marks, which also occur in ordinary text.
            if input.contains("(:")
                || (!input.is_ascii()
                    && markdown_unicode_emoji::POSSIBLE_EMOJI
                        .find_iter(input)
                        .any(|token| !token.as_str().is_ascii()))
            {
                return None;
            }
            return super::scheduled_body::plain(html, input);
        };
        // Stashed inline elements, including named emoji, are not
        // terminal symbols for the subsequent emoticon pattern.
        let render = |html: &mut String, start: usize, end: usize| {
            catalog.emoticons(
                html,
                &input[start..end],
                self.translate,
                at_start && start == 0,
                at_end && end == input.len(),
            )
        };
        let mut start = 0;
        for token in SHORTCODE.find_iter(input) {
            render(html, start, token.start())?;
            let syntax = token.as_str();
            let name = &syntax[1..syntax.len() - 1];
            if let Some(url) = self.custom.get(name) {
                image(html, url.as_deref()?, syntax)?;
            } else if name == "zulip" {
                image(
                    html,
                    "/static/generated/emoji/images/emoji/unicode/zulip.png",
                    syntax,
                )?;
            } else if let Some(code) = catalog.names.get(name) {
                span(html, code, syntax);
            } else {
                html.push_str(syntax);
            }
            start = token.end();
        }
        render(html, start, input.len())
    }
}

impl ScheduledEmoji {
    fn emoticons(
        &self,
        html: &mut String,
        input: &str,
        translate: bool,
        at_start: bool,
        at_end: bool,
    ) -> Option<()> {
        let mut start = 0;
        for (index, _) in input.match_indices([':', '(', '<', ';']) {
            if index < start
                || (index == start && (index != 0 || !at_start))
                || input[..index]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !emoticon_terminal(c))
            {
                continue;
            }
            let Some(&(raw, syntax)) = EMOTICON_CONVERSIONS
                .iter()
                .find(|&&(raw, _)| input[index..].starts_with(raw))
            else {
                continue;
            };
            let end = index + raw.len();
            if !input[end..]
                .chars()
                .next()
                .map_or(at_end, emoticon_terminal)
            {
                continue;
            }
            unicode(html, &input[start..index], &self.unicode)?;
            if translate {
                // Custom overrides apply to named syntax only.
                let name = &syntax[1..syntax.len() - 1];
                span(html, self.names.get(name)?, syntax);
            } else {
                html.push_str(if raw == "<3" { "&lt;3" } else { raw });
            }
            start = end;
        }
        unicode(html, &input[start..], &self.unicode)
    }
}

fn unicode(html: &mut String, input: &str, catalog: &UnicodeEmoji) -> Option<()> {
    if input.is_ascii() {
        return super::scheduled_body::plain(html, input);
    }
    let mut start = 0;
    for token in markdown_unicode_emoji::POSSIBLE_EMOJI.find_iter(input) {
        if token.as_str().is_ascii() {
            // Without the variation selector a keycap keeps its text
            // presentation, including its combining enclosing keycap.
            if input[token.end()..].starts_with('\u{20e3}') {
                super::scheduled_body::plain(html, &input[start..token.start()])?;
                start = token.end() + '\u{20e3}'.len_utf8();
                html.push_str(&input[token.start()..start]);
            }
            continue;
        }
        super::scheduled_body::plain(html, &input[start..token.start()])?;
        if let Some((code, syntax)) = markdown_unicode_emoji::lookup(token.as_str(), catalog) {
            span(html, &code, &syntax);
        } else {
            html.push_str(token.as_str());
        }
        start = token.end();
    }
    super::scheduled_body::plain(html, &input[start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduled_body::Body;

    fn codes() -> Codes {
        Codes {
            emoticon_conversions: HashMap::new(),
            codepoint_to_name: HashMap::from([
                ("1f44d".into(), "thumbs_up".into()),
                ("2764".into(), "heart".into()),
                ("002a-20e3".into(), "asterisk".into()),
            ]),
            name_to_codepoint: HashMap::from([
                ("+1".into(), "1f44d".into()),
                ("heart".into(), "2764".into()),
            ]),
        }
    }

    #[test]
    fn distinguishes_unicode_aliases_and_atomic_code() {
        let catalog = ScheduledEmoji::new(codes(), None).unwrap();
        let emoji = Emoji {
            catalog: Some(&catalog),
            ..Default::default()
        };
        let body = Body::render("**👍** :+1: `:heart:` :missing:".into(), None, &emoji).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r#"<p><strong><span aria-label="thumbs up" class="emoji emoji-1f44d" role="img" title="thumbs up">:thumbs_up:</span></strong> "#,
                r#"<span aria-label="+1" class="emoji emoji-1f44d" role="img" title="+1">:+1:</span> <code>:heart:</code> :missing:</p>"#
            )
        );
        assert!(body.uploads.is_empty());
        assert_eq!(
            Body::render("❤ 1⃣ *⃣".into(), None, &emoji).unwrap().html,
            "<p>❤ 1⃣ *⃣</p>"
        );
        assert!(Body::render("*️⃣*⃣".into(), None, &emoji).is_none());
        assert!(
            Body::render("*️⃣".into(), None, &emoji)
                .unwrap()
                .html
                .contains(":asterisk:")
        );
    }

    #[test]
    fn only_a_named_emoji_uses_its_custom_override() {
        let catalog = ScheduledEmoji::new(codes(), None).unwrap();
        let mut emoji = Emoji {
            catalog: Some(&catalog),
            ..Default::default()
        };
        emoji.custom.insert(
            "heart".into(),
            Some("/user_avatars/3/emoji/images/test.png".into()),
        );
        let body = Body::render(":heart: ❤️".into(), None, &emoji).unwrap();
        assert_eq!(
            body.html,
            concat!(
                r#"<p><img alt=":heart:" class="emoji" src="/user_avatars/3/emoji/images/test.png" title="heart"> "#,
                r#"<span aria-label="heart" class="emoji emoji-2764" role="img" title="heart">:heart:</span></p>"#
            )
        );
        for url in [
            None,
            Some("//other.example/file"),
            Some("/bad\"name.png"),
            Some("javascript:bad"),
        ] {
            emoji.custom.insert("heart".into(), url.map(str::to_owned));
            assert!(Body::render(":heart:".into(), None, &emoji).is_none());
        }
    }

    #[test]
    fn translates_only_between_terminals_and_outside_code() {
        let mut codes = codes();
        codes
            .name_to_codepoint
            .insert("slight_smile".into(), "1f642".into());
        codes
            .name_to_codepoint
            .insert("neutral".into(), "1f610".into());
        let catalog = ScheduledEmoji::new(codes, None).unwrap();
        let mut emoji = Emoji {
            catalog: Some(&catalog),
            ..Default::default()
        };
        let source = "(: <3 **:)** `(:` (:";
        assert_eq!(
            Body::render(source.into(), None, &emoji).unwrap().html,
            "<p>(: &lt;3 <strong>:)</strong> <code>(:</code> (:</p>"
        );
        emoji.translate = true;
        emoji.custom.insert("heart".into(), None);
        let smile = r#"<span aria-label="slight smile" class="emoji emoji-1f642" role="img" title="slight smile">:slight_smile:</span>"#;
        let heart = r#"<span aria-label="heart" class="emoji emoji-2764" role="img" title="heart">:heart:</span>"#;
        assert_eq!(
            Body::render(source.into(), None, &emoji).unwrap().html,
            format!("<p>{smile} {heart} <strong>{smile}</strong> <code>(:</code> {smile}</p>")
        );
        assert_eq!(
            Body::render("x(: (:`x`(: :)(:".into(), None, &emoji)
                .unwrap()
                .html,
            format!("<p>x(: (:<code>x</code>(: {smile}(:</p>")
        );
        assert!(Body::render("(:".into(), None, &Emoji::default()).is_none());
        assert!(
            Body::render(":|\n:|".into(), None, &emoji)
                .unwrap()
                .html
                .starts_with("<table>")
        );
    }

    #[test]
    fn rejects_html_in_catalog_attributes() {
        let mut invalid = codes();
        invalid
            .codepoint_to_name
            .insert("2764".into(), "bad\"name".into());
        assert!(ScheduledEmoji::new(invalid, None).is_err());
        let mut invalid = codes();
        invalid
            .name_to_codepoint
            .insert("heart".into(), "<123>".into());
        assert!(ScheduledEmoji::new(invalid, None).is_err());
    }
}
