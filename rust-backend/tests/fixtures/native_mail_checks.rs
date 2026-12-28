use std::{env, error::Error, fs, process::ExitCode};

use mailparse::{MailAddr, MailHeaderMap, ParsedMail, addrparse_header, parse_mail};
use regex::Regex;

fn matching_messages<'a>(
    raw: &'a [u8],
    recipient: &str,
    subject_matches: impl Fn(&str) -> bool,
) -> Result<Vec<ParsedMail<'a>>, Box<dyn Error>> {
    // The test relay writes each native message verbatim. Its base64 body
    // cannot contain an unencoded From header at the start of a line.
    let boundaries = regex::bytes::Regex::new(r"(?m)^From: ")?;
    let starts: Vec<_> = boundaries
        .find_iter(raw)
        .map(|header| header.start())
        .chain(std::iter::once(raw.len()))
        .collect();
    let mut matched = Vec::new();
    for pair in starts.windows(2) {
        let message = parse_mail(&raw[pair[0]..pair[1]])?;
        if !message
            .headers
            .get_first_value("Subject")
            .is_some_and(|subject| subject_matches(&subject))
        {
            continue;
        }
        let Some(to) = message.headers.get_first_header("To") else {
            continue;
        };
        if matches!(addrparse_header(to)?.first(), Some(MailAddr::Single(to)) if to.addr == recipient)
        {
            if message.ctype.mimetype != "text/plain" || !message.subparts.is_empty() {
                return Err("Expected a plain-text message from the native mail worker".into());
            }
            matched.push(message);
        }
    }
    Ok(matched)
}

fn email_link(
    log: &str,
    origin: &str,
    recipient: &str,
    subject: &str,
    route: &str,
) -> Result<bool, Box<dyn Error>> {
    let raw = fs::read(log)?;
    let prefix = regex::escape(&format!("{origin}{route}"));
    let link = Regex::new(&format!("{prefix}[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)?/?"))?;
    for message in matching_messages(&raw, recipient, |value| value == subject)?
        .into_iter()
        .rev()
    {
        let body = message.get_body()?;
        let mut links = link.find_iter(&body);
        if let (Some(url), None) = (links.next(), links.next()) {
            println!("url = \"{}\"", url.as_str());
            return Ok(true);
        }
    }
    Ok(false)
}

fn hidden_notification(
    log: &str,
    recipient: &str,
    link: &str,
    marker: &str,
) -> Result<bool, Box<dyn Error>> {
    let raw = fs::read(log)?;
    let mut found = false;
    for message in matching_messages(&raw, recipient, |value| {
        value.starts_with("Unread messages in ")
    })? {
        let body = message.get_body()?;
        if body.contains(link) {
            if body.contains(marker) {
                return Err("An offline notification exposed private message content".into());
            }
            found = true;
        }
    }
    Ok(found)
}

fn png_square(path: &str, size: u32) -> Result<(), Box<dyn Error>> {
    let png = fs::read(path)?;
    let size = size.to_be_bytes();
    if !png.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
        || png.get(16..20) != Some(&size)
        || png.get(20..24) != Some(&size)
    {
        return Err("A generated avatar has an unexpected PNG header or dimensions".into());
    }
    Ok(())
}

fn check(args: &[String]) -> Result<bool, Box<dyn Error>> {
    match args {
        [command, log, origin, recipient, subject, route] if command == "link" => {
            email_link(log, origin, recipient, subject, route)
        }
        [command, log, recipient, id, marker] if command == "private-message" => {
            hidden_notification(log, recipient, &format!("/near/{id}>"), marker)
        }
        [command, log, recipient, link, marker] if command == "channel-message" => {
            hidden_notification(log, recipient, link, marker)
        }
        [command, avatar, medium] if command == "avatar-sizes" => {
            png_square(avatar, 100)?;
            png_square(medium, 500)?;
            Ok(true)
        }
        _ => Err("Expected link, private-message, channel-message or avatar-sizes with its fixture arguments".into()),
    }
}

fn main() -> ExitCode {
    match check(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Native mail fixture: {error}");
            ExitCode::from(2)
        }
    }
}
