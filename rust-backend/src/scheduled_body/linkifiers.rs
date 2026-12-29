//! A deliberately small subset of RE2 and URI templates. Parse the
//! supported grammar directly so a realm's regex cannot change meaning
//! when passed to a different engine.

use super::{Emoji, autolinks};
#[cfg(feature = "http")]
use crate::markdown_topic_links::{MAX_CANDIDATES, WireCandidate};

#[derive(Default)]
pub(in super::super) struct Linkifiers<'a> {
    rules: Vec<Rule<'a>>,
    other: Vec<&'a str>,
}

struct Rule<'a> {
    prefix: &'a str,
    repo: bool,
    min: usize,
    max: usize,
    template: &'a str,
}

#[cfg(feature = "http")]
pub(in super::super) fn supports_linkifier(pattern: &str, template: &str) -> bool {
    Rule::parse(pattern, template).is_some()
}

impl<'a> Rule<'a> {
    #[cfg(any(feature = "http", test))]
    fn parse(pattern: &'a str, template: &'a str) -> Option<Self> {
        let (prefix, rest) = pattern.split_once("(?P<")?;
        let repo = rest.strip_prefix("repo>[a-zA-Z-_0-9]+)#(?P<");
        let marker_prefix = prefix.contains(['#', '-'])
            && prefix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"#-_".contains(&c));
        let phrase_prefix = repo.is_none()
            && prefix.strip_suffix(' ').is_some_and(|word| {
                word.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && word.bytes().all(|c| c.is_ascii_alphanumeric())
            });
        if prefix.len() > 64 || !(marker_prefix || phrase_prefix) {
            return None;
        }
        let (min, max) = match repo.unwrap_or(rest) {
            "id>[0-9]{2,8})" => (2, 8),
            "id>[0-9]+)" => (1, usize::MAX),
            _ => return None,
        };
        // Require simple expansion of unreserved ASCII captures on a
        // fixed HTTPS host. A match still passes the ordinary URL checks.
        let (host, path) = template.strip_prefix("https://")?.split_once('/')?;
        if host.is_empty()
            || template.len() > 512
            || !host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
            || path.matches("{id}").count() != 1
            || path.matches("{repo}").count() != usize::from(repo.is_some())
            || !path
                .replace("{id}", "")
                .replace("{repo}", "")
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_/.".contains(&c))
        {
            return None;
        }
        Some(Self {
            prefix,
            repo: repo.is_some(),
            min,
            max,
            template,
        })
    }

    fn expand<'b>(&self, text: &'b str) -> Option<(&'b str, String)> {
        let mut tail = text.strip_prefix(self.prefix)?;
        let mut repo = "";
        if self.repo {
            let len = tail
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || b"-_".contains(c))
                .count();
            if len == 0 {
                return None;
            }
            repo = &tail[..len];
            tail = tail[len..].strip_prefix('#')?;
        }
        let len = tail.bytes().take_while(u8::is_ascii_digit).count();
        if !(self.min..=self.max).contains(&len) || tail[len..].starts_with(char::is_alphanumeric) {
            return None;
        }
        let label = &text[..text.len() - tail.len() + len];
        let href = self
            .template
            .replace("{repo}", repo)
            .replace("{id}", &tail[..len]);
        Some((label, href))
    }
}

impl<'a> Linkifiers<'a> {
    #[cfg(any(feature = "http", test))]
    pub(in super::super) fn add(&mut self, pattern: &'a str, template: &'a str) {
        if self.rules.len() < 32
            && let Some(rule) = Rule::parse(pattern, template)
        {
            self.rules.push(rule);
        } else {
            self.other.push(pattern);
        }
    }

    pub(super) fn covered(&self, body: &super::Body) -> bool {
        self.other.iter().all(|pattern| body.unaffected_by(pattern))
    }

    #[cfg(feature = "http")]
    pub(in super::super) fn topic_candidates(&self, topic: &str) -> Option<Vec<WireCandidate>> {
        if !self.other.is_empty() {
            return None;
        }
        let mut candidates = Vec::new();
        for (precedence, rule) in self.rules.iter().enumerate() {
            if !topic.contains(rule.prefix) {
                continue;
            }
            // The topic scanner tracks the reference RE2 match index, which
            // includes any leading delimiter. Only handle ASCII candidates.
            if !topic.is_ascii() {
                return None;
            }
            let mut start = 0;
            let mut boundary = true;
            for (i, c) in topic.char_indices() {
                if i >= start
                    && boundary
                    && let Some((label, url)) = rule.expand(&topic[i..])
                {
                    candidates.push((url, label.to_owned(), i.saturating_sub(1), Some(precedence)));
                    if candidates.len() > MAX_CANDIDATES {
                        return None;
                    }
                    start = i + label.len();
                }
                // RE2's ASCII whitespace class excludes vertical tab.
                boundary = c != '\u{b}' && is_linkifier_boundary(c);
            }
        }
        Some(candidates)
    }

    // Only scan text left over after code, mentions, named links and
    // automatic links have been stashed. A stashed element is not a
    // start-of-line boundary. Every supported match ends in an ASCII
    // digit, so two matches cannot overlap across word boundaries.
    pub(super) fn text(
        &self,
        emoji: &Emoji<'_>,
        html: &mut String,
        text: &str,
        at_start: bool,
        at_end: bool,
    ) -> Option<()> {
        let mut possible = self
            .rules
            .iter()
            .filter(|rule| text.contains(rule.prefix))
            .peekable();
        if possible.peek().is_none() {
            return emoji.text(html, text, at_start, at_end);
        }
        if !text.is_ascii() && possible.any(|rule| rule.prefix.contains(' ')) {
            return None;
        }
        let mut start = 0;
        let mut boundary = at_start;
        for (i, c) in text.char_indices() {
            if i >= start
                && boundary
                && let Some((label, href)) =
                    self.rules.iter().find_map(|rule| rule.expand(&text[i..]))
            {
                emoji.text(html, &text[start..i], start == 0 && at_start, false)?;
                autolinks::custom(html, &href, label)?;
                start = i + label.len();
            }
            boundary = is_linkifier_boundary(c);
        }
        emoji.text(html, &text[start..], start == 0 && at_start, at_end)
    }
}

fn is_linkifier_boundary(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\'' | '"' | '(' | ',' | ':' | '<')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scheduled_body::Body, scheduled_mentions::Mentions};

    #[test]
    fn linkifiers_obey_realm_order_and_skip_stashed_text() {
        let mut rules = Linkifiers::default();
        rules.add("dev-app#(?P<id>[0-9]+)", "https://example.com/first/{id}");
        rules.add(
            "dev-(?P<repo>[a-zA-Z-_0-9]+)#(?P<id>[0-9]{2,8})",
            "https://example.com/{repo}/pull/{id}",
        );
        let render = |text: &str| {
            Body::render_with_rules(
                text.to_owned(),
                None,
                &Emoji::default(),
                "",
                &Mentions::default(),
                &rules,
            )
            .map(|body| body.html)
        };
        assert_eq!(
            render("dev-app#123 dev-server#07").unwrap(),
            r#"<p><a href="https://example.com/first/123">dev-app#123</a> <a href="https://example.com/server/pull/07">dev-server#07</a></p>"#
        );
        assert_eq!(
            render("\x60dev-app#123\x60 [dev-app#123](https://example.com)").unwrap(),
            r#"<p><code>dev-app#123</code> <a href="https://example.com">dev-app#123</a></p>"#
        );
        for source in [
            "dev-app#123abc",
            "xdev-app#123",
            "dev-repo#7",
            "dev-repo#123456789",
        ] {
            assert_eq!(render(source).unwrap(), format!("<p>{source}</p>"));
        }
    }

    #[test]
    fn other_regexes_and_templates_still_require_the_reference() {
        let target = "https://example.com/{id}";
        let pattern = "#D(?P<id>[0-9]+)";
        for other in [
            "#D?(?P<id>[0-9]+)",
            "#D(?P<id>[0-9]+)|x",
            "(?i)#D(?P<id>[0-9]+)",
        ] {
            assert!(Rule::parse(other, target).is_none());
        }
        for other in [
            "javascript:{id}",
            "https://{id}.example.org/1",
            "https://example.com/{+id}",
            "https://example.com/{id}/{other}",
        ] {
            assert!(Rule::parse(pattern, other).is_none());
        }
        let mut rules = Linkifiers::default();
        rules.add(pattern, "https://example.com/user_uploads/1/{id}");
        assert!(
            rules
                .text(&Emoji::default(), &mut String::new(), "#D123", true, true)
                .is_none()
        );
    }
}
