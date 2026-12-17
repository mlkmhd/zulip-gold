use std::{collections::BTreeSet, iter::Peekable};

use super::{Emoji, MAX_NESTING, Markers, continues_block, inline};
use crate::markdown_list_blocks::{split_items, starts_list};

pub(super) fn list_kind(line: &str) -> Option<bool> {
    let first = line.strip_prefix(' ').unwrap_or(line).chars().next()?;
    let ordered = first.is_numeric();
    if !ordered && !matches!(first, '-' | '*' | '+') {
        return None;
    }
    starts_list(line, ordered)?.then_some(ordered)
}

struct ListItem {
    text: String,
    wrap: bool,
    nested: Option<List>,
}

pub(super) struct List {
    ordered: bool,
    start: Option<String>,
    items: Vec<ListItem>,
}

impl List {
    pub(super) fn read<'a>(
        line: &str,
        ordered: bool,
        depth: usize,
        lines: &mut Peekable<impl Iterator<Item = &'a str>>,
    ) -> Option<Self> {
        if depth >= MAX_NESTING {
            return None;
        }
        let mut list = Self {
            ordered,
            start: None,
            items: Vec::new(),
        };
        let mut block = line.to_owned();
        loop {
            while let Some(row) = lines.next_if(|row| continues_block(row)) {
                block.push('\n');
                block.push_str(row);
            }
            let (items, number) = split_items(&block, ordered)?;
            // When two list blocks merge, Django wraps only the items
            // touching the blank line in paragraphs.
            let mut wrap = false;
            if let Some(previous) = list.items.last_mut() {
                previous.wrap = true;
                wrap = true;
            } else {
                list.start = number.filter(|s| s != "1");
            }
            for item in items {
                if item.starts_with("  ") {
                    // Zulip removes two spaces at each nested list level.
                    // A change of list type can also change paragraph wrapping.
                    let mut children = item
                        .split('\n')
                        .map(|s| s.strip_prefix("  "))
                        .collect::<Option<Vec<_>>>()?
                        .into_iter()
                        .peekable();
                    let first = children.next()?;
                    if !continues_block(first) || list_kind(first)? != ordered {
                        return None;
                    }
                    let child = Self::read(first, ordered, depth + 1, &mut children)?;
                    if children.peek().is_some() {
                        return None;
                    }
                    list.items.last_mut()?.nested = Some(child);
                    continue;
                }
                if item.is_empty() {
                    return None;
                }
                list.items.push(ListItem {
                    text: item,
                    wrap,
                    nested: None,
                });
                wrap = false;
            }
            while lines.next_if(|s| s.is_empty()).is_some() {}
            if lines.peek().is_some_and(|s| s.starts_with("  ")) {
                // A following indented block can continue the final item.
                return None;
            }
            let Some(next) = lines.next_if(|s| continues_block(s) && list_kind(s) == Some(ordered))
            else {
                break;
            };
            block.clear();
            block.push_str(next);
        }
        Some(list)
    }

    pub(super) fn render(
        self,
        emoji: &Emoji<'_>,
        html: &mut String,
        uploads: &mut BTreeSet<String>,
        markers: &mut Markers,
        realm_url: Option<&str>,
    ) -> Option<()> {
        let tag = if self.ordered { "ol" } else { "ul" };
        if let Some(start) = self.start {
            html.push_str(&format!("<ol start=\"{start}\">\n"));
        } else {
            html.push_str(&format!("<{tag}>\n"));
        }
        for ListItem { text, wrap, nested } in self.items {
            html.push_str(if wrap { "<li>\n<p>" } else { "<li>" });
            for (index, row) in text.trim_start_matches('\n').split('\n').enumerate() {
                if index > 0 {
                    html.push_str("<br>\n");
                }
                markers.record(row);
                inline(emoji, html, uploads, row, realm_url)?;
            }
            if wrap {
                html.push_str("</p>\n");
            }
            if let Some(children) = nested {
                children.render(emoji, html, uploads, markers, realm_url)?;
                html.push('\n');
            }
            html.push_str("</li>\n");
        }
        html.push_str(&format!("</{tag}>"));
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::Body;

    #[test]
    fn list_markers_preserve_numbering_and_separate_types() {
        let body = Body::parse(
            "Intro\n۲. **اول**\n۳. دوم\n- next\n+ last\nmore\n---",
            10000,
        )
        .unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<p>Intro</p>\n<ol start=\"۲\">\n<li><strong>اول</strong></li>\n<li>دوم</li>\n</ol>\n",
                "<ul>\n<li>next</li>\n<li>last<br>\nmore</li>\n</ul>\n<hr>"
            )
        );
        assert!(body.unaffected_by("A-(?P<id>[0-9]+)"));
        let body = Body::parse("01. a\n02. b\n\n03. c\n04. d", 10000).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<ol start=\"01\">\n<li>a</li>\n<li>\n<p>b</p>\n</li>\n",
                "<li>\n<p>c</p>\n</li>\n<li>d</li>\n</ol>"
            )
        );
    }

    #[test]
    fn nested_items_collect_only_visible_links() {
        let body = Body::parse(
            "> * Top\n>   - [file](/user_uploads/1/a-b.pdf)\n>   + `[other](/user_uploads/1/c.txt)`\n> * End",
            10000,
        ).unwrap();
        assert_eq!(
            body.html,
            concat!(
                "<blockquote>\n<ul>\n<li>Top<ul>\n",
                "<li><a href=\"/user_uploads/1/a-b.pdf\">file</a></li>\n",
                "<li><code>[other](/user_uploads/1/c.txt)</code></li>\n",
                "</ul>\n</li>\n<li>End</li>\n</ul>\n</blockquote>"
            )
        );
        assert_eq!(body.uploads.into_iter().collect::<Vec<_>>(), ["1/a-b.pdf"]);
        let body = Body::parse("1. x\n  3. y\n2. z", 10000).unwrap();
        assert_eq!(
            body.html,
            "<ol>\n<li>x<ol start=\"3\">\n<li>y</li>\n</ol>\n</li>\n<li>z</li>\n</ol>"
        );
    }

    #[test]
    fn list_continuations_keep_empty_first_lines_out_of_the_html() {
        let body = Body::parse("* \nHello\n\nOutside", 10000).unwrap();
        assert_eq!(body.html, "<ul>\n<li>Hello</li>\n</ul>\n<p>Outside</p>");
        for text in ["* a\n\n    code", "* item\n  1. nested", "1. @**all**"] {
            assert!(Body::parse(text, 10000).is_none());
        }
        let nested = (0..17)
            .map(|depth| format!("{}* text", "  ".repeat(depth)))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(Body::parse(&nested, 10000).is_none());
    }
}
