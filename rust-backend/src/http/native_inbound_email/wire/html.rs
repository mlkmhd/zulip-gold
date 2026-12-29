//! Convert an HTML email body to the Markdown accepted by the message renderer.

use std::{fmt::Write, sync::LazyLock};

use scraper::{ElementRef, Html};

use crate::markdown_links::{self, Policy};

static LINK_POLICY: LazyLock<Policy> = LazyLock::new(|| Policy {
    allowed_schemes: ["http", "https", "mailto"].map(str::to_owned).into(),
    netloc_schemes: ["http", "https"].map(str::to_owned).into(),
    enable_file_links: false,
    realm_url: None,
});

pub(super) fn markdown(html: &str, include_quotes: bool) -> Option<String> {
    let document = Html::parse_fragment(html);
    let mut result = String::new();
    children(document.root_element(), &mut result, include_quotes, 0)?;
    Some(result.trim().to_owned())
}

fn children(
    element: ElementRef<'_>,
    output: &mut String,
    include_quotes: bool,
    depth: usize,
) -> Option<()> {
    if depth >= 64 {
        return None;
    }
    for node in element.children() {
        if let Some(child) = ElementRef::wrap(node) {
            render(child, output, include_quotes, depth + 1)?;
        } else if let Some(text) = node.value().as_text() {
            for ch in text.chars() {
                if ch.is_whitespace() {
                    if !output.ends_with([' ', '\n']) {
                        output.push(' ');
                    }
                } else {
                    output.push(ch);
                }
            }
        }
    }
    Some(())
}

fn render(
    element: ElementRef<'_>,
    output: &mut String,
    include_quotes: bool,
    depth: usize,
) -> Option<()> {
    let tag = element.value().name();
    if matches!(tag, "script" | "style" | "title" | "head" | "template")
        || element.attr("hidden").is_some()
        || (!include_quotes
            && (element.attr("type") == Some("cite")
                || element
                    .value()
                    .classes()
                    .any(|class| matches!(class, "gmail_quote" | "yahoo_quoted"))))
    {
        return Some(());
    }

    match tag {
        "br" => output.push('\n'),
        "hr" => {
            paragraph(output);
            output.push_str("---");
            paragraph(output);
        }
        "img" => {
            let alt = element.attr("alt").unwrap_or_default();
            if let Some(url) = link(element.attr("src")) {
                let default_label = markdown_links::split(&url)
                    .ok()
                    .and_then(|parts| parts.path.rsplit('/').next())
                    .filter(|part| !part.is_empty())
                    .unwrap_or(&url);
                let label = if alt.is_empty() { default_label } else { alt };
                if element
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .any(|parent| parent.value().name() == "a")
                {
                    output.push_str(&label.replace(['[', ']'], ""));
                } else {
                    write_link(output, label, &url);
                }
            } else {
                output.push_str(alt);
            }
        }
        "a" => {
            let mut label = String::new();
            children(element, &mut label, include_quotes, depth)?;
            if let Some(url) = link(element.attr("href")) {
                write_link(output, label.trim(), &url);
            } else {
                output.push_str(&label);
            }
        }
        "strong" | "b" | "em" | "i" | "del" | "s" | "code" => {
            let marker = match tag {
                "strong" | "b" => "**",
                "em" | "i" => "*",
                "del" | "s" => "~~",
                _ => "`",
            };
            let mut body = String::new();
            children(element, &mut body, include_quotes, depth)?;
            if !body.trim().is_empty() {
                if body.starts_with(' ') && !output.ends_with([' ', '\n']) {
                    output.push(' ');
                }
                output.push_str(marker);
                output.push_str(body.trim());
                output.push_str(marker);
                if body.ends_with(' ') {
                    output.push(' ');
                }
            }
        }
        "pre" => {
            let text = element.text().collect::<String>();
            let longest = text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(3.max(longest + 1));
            paragraph(output);
            write!(output, "{fence}\n{}\n{fence}", text.trim_matches('\n'))
                .expect("writing to String");
            paragraph(output);
        }
        "blockquote" => {
            let mut body = String::new();
            children(element, &mut body, include_quotes, depth)?;
            paragraph(output);
            for line in body.trim().lines() {
                writeln!(output, "> {line}").expect("writing to String");
            }
            paragraph(output);
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = usize::from(tag.as_bytes()[1] - b'0');
            paragraph(output);
            for _ in 0..level {
                output.push('#');
            }
            output.push(' ');
            children(element, output, include_quotes, depth)?;
            paragraph(output);
        }
        "ul" | "ol" => {
            paragraph(output);
            let start = element
                .attr("start")
                .and_then(|value| value.parse::<u32>().ok())
                .unwrap_or(1);
            for (index, item) in element.child_elements().enumerate() {
                if item.value().name() != "li" {
                    continue;
                }
                let mut body = String::new();
                children(item, &mut body, include_quotes, depth)?;
                let marker = if tag == "ol" {
                    format!("{}. ", start.saturating_add(index as u32))
                } else {
                    "* ".to_owned()
                };
                output.push_str(&marker);
                for (index, line) in body.trim().lines().enumerate() {
                    if index > 0 && !line.is_empty() {
                        output.push_str("    ");
                    }
                    writeln!(output, "{line}").expect("writing to String");
                }
            }
            paragraph(output);
        }
        "address" | "article" | "div" | "p" | "section" | "table" | "tr" => {
            paragraph(output);
            children(element, output, include_quotes, depth)?;
            paragraph(output);
        }
        "td" | "th" => {
            if !output.ends_with([' ', '\n']) {
                output.push(' ');
            }
            children(element, output, include_quotes, depth)?;
        }
        _ => children(element, output, include_quotes, depth)?,
    }
    Some(())
}

fn paragraph(output: &mut String) {
    let end = output.trim_end_matches(char::is_whitespace).len();
    output.truncate(end);
    if !output.is_empty() {
        output.push_str("\n\n");
    }
}

fn link(value: Option<&str>) -> Option<String> {
    let url = markdown_links::sanitize(value?, &LINK_POLICY).ok()??;
    (!url.is_empty()).then_some(url)
}

fn write_link(output: &mut String, label: &str, url: &str) {
    let label = label.replace(['[', ']', '\r', '\n'], "");
    let label = if label.is_empty() { url } else { &label };
    let target = url.replace('(', "%28").replace(')', "%29");
    write!(output, "[{label}]({target})").expect("writing to String");
}
