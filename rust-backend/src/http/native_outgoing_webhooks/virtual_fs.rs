//! VirtualFs uses the existing JSON format and scoped bot storage keys.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Write},
};

use serde::{Deserialize, Serialize};

use crate::draft_text::is_python_whitespace;

#[derive(Deserialize, Serialize)]
pub(super) struct VirtualFs {
    user_paths: BTreeMap<String, String>,
    #[serde(flatten)]
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Entry {
    Dir { fns: BTreeSet<String> },
    Text { content: String },
}

struct StorageFormatter;

impl serde_json::ser::Formatter for StorageFormatter {
    fn begin_array_value<W: Write + ?Sized>(&mut self, out: &mut W, first: bool) -> io::Result<()> {
        if !first {
            out.write_all(b", ")?;
        }
        Ok(())
    }

    fn begin_object_key<W: Write + ?Sized>(&mut self, out: &mut W, first: bool) -> io::Result<()> {
        self.begin_array_value(out, first)
    }

    fn begin_object_value<W: Write + ?Sized>(&mut self, out: &mut W) -> io::Result<()> {
        out.write_all(b": ")
    }

    fn write_string_fragment<W: Write + ?Sized>(
        &mut self,
        out: &mut W,
        text: &str,
    ) -> io::Result<()> {
        // The bot storage quota counts the JSON representation used by the Python bot.
        for ch in text.chars() {
            if ch < '\x7f' {
                out.write_all(&[ch as u8])?;
            } else {
                for code in ch.encode_utf16(&mut [0; 2]).iter() {
                    write!(out, "\\u{code:04x}")?;
                }
            }
        }
        Ok(())
    }
}

fn directory() -> Entry {
    Entry::Dir {
        fns: BTreeSet::new(),
    }
}

impl Default for VirtualFs {
    fn default() -> Self {
        Self {
            user_paths: BTreeMap::new(),
            entries: BTreeMap::from([("/".into(), directory())]),
        }
    }
}

impl VirtualFs {
    pub(super) fn to_storage(&self) -> Result<String, serde_json::Error> {
        let mut encoded = Vec::new();
        self.serialize(&mut serde_json::Serializer::with_formatter(
            &mut encoded,
            StorageFormatter,
        ))?;
        Ok(String::from_utf8(encoded).expect("JSON storage escapes non-ASCII text"))
    }

    pub(super) fn command(&mut self, user: &str, command: &str) -> String {
        let current = self
            .user_paths
            .entry(user.to_owned())
            .or_insert_with(|| "/".into())
            .clone();
        let command = command.trim_matches(is_python_whitespace);
        let (verb, arguments) = command
            .split_once(is_python_whitespace)
            .unwrap_or((command, ""));
        let arguments = arguments.trim_start_matches(is_python_whitespace);
        let single = !arguments.is_empty() && !arguments.contains(is_python_whitespace);
        let result = match verb {
            "" => Ok(HELP.into()),
            "sample_conversation" if arguments.is_empty() => Ok(SAMPLE
                .iter()
                .map(|(command, response)| format!("{command}\n{response}"))
                .collect::<Vec<_>>()
                .join("\n\n")),
            "help" if single => syntax(arguments).map(str::to_owned).ok_or_else(unknown),
            "help" => Ok(HELP.into()),
            "pwd" if arguments.is_empty() => Ok(self.display(&current)),
            "ls" if matches!(arguments, "" | ".") => self.list(&current),
            "ls" if single => resolve(&current, arguments).and_then(|path| self.list(&path)),
            "cd" if single => self.change_directory(user, &current, arguments),
            "mkdir" if single => resolve(&current, arguments)
                .and_then(|path| self.insert(path, directory()))
                .map(|()| "directory created".into()),
            "write" => match arguments.split_once(' ') {
                Some((name, content))
                    if !name.is_empty()
                        && !name.contains(is_python_whitespace)
                        && !content.is_empty()
                        && !content.contains('\n') =>
                {
                    resolve(&current, name)
                        .and_then(|path| {
                            self.insert(
                                path,
                                Entry::Text {
                                    content: content.into(),
                                },
                            )
                        })
                        .map(|()| "file written".into())
                }
                _ => Err(invalid(verb)),
            },
            "read" if single => {
                resolve(&current, arguments).and_then(|path| match self.entries.get(&path) {
                    Some(Entry::Text { content }) => Ok(content.clone()),
                    Some(Entry::Dir { .. }) => Err(format!(
                        "ERROR: {} is a directory, file required",
                        self.display(&path)
                    )),
                    None => Err("ERROR: file does not exist".into()),
                })
            }
            "rm" | "rmdir" if single => {
                resolve(&current, arguments).and_then(|path| self.remove(&path, verb == "rmdir"))
            }
            _ => Err(invalid(verb)),
        };
        result.unwrap_or_else(|error| error)
    }

    fn change_directory(
        &mut self,
        user: &str,
        current: &str,
        name: &str,
    ) -> Result<String, String> {
        let name = name
            .strip_suffix('/')
            .filter(|name| !name.is_empty())
            .unwrap_or(name);
        let path = resolve(current, name).map_err(|_| "ERROR: invalid path".to_owned())?;
        match self.entries.get(&path) {
            Some(Entry::Dir { .. }) => {
                let display = self.display(&path);
                self.user_paths.insert(user.into(), path);
                Ok(format!("Current path: {display}"))
            }
            Some(Entry::Text { .. }) => Err(format!(
                "ERROR: {} is a file, directory required",
                self.display(&path)
            )),
            None => Err("ERROR: invalid path".into()),
        }
    }

    fn insert(&mut self, path: String, item: Entry) -> Result<(), String> {
        if self.entries.contains_key(&path) {
            return Err("ERROR: file already exists".into());
        }
        let parent = parent(&path);
        let Some(Entry::Dir { fns }) = self.entries.get_mut(parent) else {
            return Err(format!("ERROR: {parent} is not a directory"));
        };
        fns.insert(path.clone());
        self.entries.insert(path, item);
        Ok(())
    }

    fn list(&self, path: &str) -> Result<String, String> {
        match self.entries.get(path) {
            Some(Entry::Dir { fns }) if fns.is_empty() => Ok("WARNING: directory is empty".into()),
            Some(Entry::Dir { fns }) => Ok(fns
                .iter()
                .map(|child| format!("* {}", self.display(child)))
                .collect::<Vec<_>>()
                .join("\n")),
            Some(Entry::Text { .. }) => Err(format!("ERROR: {path} is not a directory")),
            None => Err("ERROR: file does not exist".into()),
        }
    }

    fn remove(&mut self, path: &str, remove_directory: bool) -> Result<String, String> {
        match self.entries.get(path) {
            None if remove_directory => return Err("ERROR: directory does not exist".into()),
            None => return Err("ERROR: file does not exist".into()),
            Some(Entry::Dir { .. }) if !remove_directory => {
                return Err(format!(
                    "ERROR: {} is a directory, file required",
                    self.display(path)
                ));
            }
            Some(Entry::Text { .. }) if remove_directory => {
                return Err(format!(
                    "ERROR: {} is a file, directory required",
                    self.display(path)
                ));
            }
            _ => {}
        }
        if path == "/" {
            return Err("ERROR: the root directory cannot be removed".into());
        }
        let Some(Entry::Dir { fns }) = self.entries.get_mut(parent(path)) else {
            return Err("ERROR: the current directory does not exist".into());
        };
        fns.remove(path);
        self.entries.remove(path);
        if remove_directory {
            let prefix = format!("{path}/");
            self.entries.retain(|entry, _| !entry.starts_with(&prefix));
        }
        Ok("removed".into())
    }

    fn display(&self, path: &str) -> String {
        match self.entries.get(path) {
            Some(Entry::Dir { .. }) if path == "/" => "/".into(),
            Some(Entry::Dir { .. }) => format!("{path}/"),
            Some(Entry::Text { .. }) => {
                let slash = path.rfind('/').map_or(0, |index| index + 1);
                format!("{}*{}*", &path[..slash], &path[slash..])
            }
            None => "ERROR: the current directory does not exist".into(),
        }
    }
}

fn resolve(current: &str, name: &str) -> Result<String, String> {
    if name.len() > 1 && name.ends_with('/') {
        return Err(format!("ERROR: {name} is not a valid name"));
    }
    if name.starts_with('/') {
        return Ok(name.into());
    }
    Ok(format!("{}/{}", current.trim_end_matches('/'), name))
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(
        "/",
        |(parent, _)| if parent.is_empty() { "/" } else { parent },
    )
}

fn syntax(command: &str) -> Option<&'static str> {
    Some(match command {
        "help" => "syntax: help <command>",
        "ls" => "syntax: ls <optional_path>",
        "mkdir" => "syntax: mkdir <path>",
        "read" => "syntax: read <path>",
        "rm" => "syntax: rm <path>",
        "rmdir" => "syntax: rmdir <path>",
        "write" => "syntax: write <path> <some_text>",
        "cd" => "syntax: cd <path>",
        "pwd" => "syntax: pwd",
        _ => return None,
    })
}

fn unknown() -> String {
    "ERROR: unrecognized command".into()
}

fn invalid(command: &str) -> String {
    syntax(command).map_or_else(unknown, |hint| format!("ERROR: {hint}"))
}

// The help and examples follow the VirtualFs bot from the pinned zulip-bots dependency.
const HELP: &str = r#"
This bot implements a virtual file system for a stream.
The locations of text are persisted for the lifetime of the bot
running, and if you rename a stream, you will lose the info.
Example commands:

```
@mention-bot sample_conversation: sample conversation with the bot
@mention-bot mkdir: create a directory
@mention-bot ls: list a directory
@mention-bot cd: change directory
@mention-bot pwd: show current path
@mention-bot write: write text
@mention-bot read: read text
@mention-bot rm: remove a file
@mention-bot rmdir: remove a directory
```
Use commands like `@mention-bot help write` for more details on specific
commands.
"#;
const SAMPLE: &[(&str, &str)] = &[
    ("cd /", "Current path: /"),
    ("cd /home", "ERROR: invalid path"),
    ("cd .", "ERROR: invalid path"),
    ("mkdir home", "directory created"),
    ("cd home", "Current path: /home/"),
    ("cd /home/", "Current path: /home/"),
    ("mkdir stuff/", "ERROR: stuff/ is not a valid name"),
    ("mkdir stuff", "directory created"),
    ("write stuff/file1 something", "file written"),
    ("read stuff/file1", "something"),
    ("read /home/stuff/file1", "something"),
    ("read home/stuff/file1", "ERROR: file does not exist"),
    ("pwd    ", "/home/"),
    ("pwd bla", "ERROR: syntax: pwd"),
    ("ls bla foo", "ERROR: syntax: ls <optional_path>"),
    ("cd /", "Current path: /"),
    ("rm home", "ERROR: /home/ is a directory, file required"),
    ("rmdir home", "removed"),
    ("ls  ", "WARNING: directory is empty"),
    ("cd home", "ERROR: invalid path"),
    ("read /home/stuff/file1", "ERROR: file does not exist"),
    ("cd /", "Current path: /"),
    ("write /foo contents of /foo", "file written"),
    ("read /foo", "contents of /foo"),
    ("write /bar Contents: bar bar", "file written"),
    ("read /bar", "Contents: bar bar"),
    ("write /bar invalid", "ERROR: file already exists"),
    ("rm /bar", "removed"),
    ("rm /bar", "ERROR: file does not exist"),
    ("write /bar new bar", "file written"),
    ("read /bar", "new bar"),
    (
        "write /yo/invalid whatever",
        "ERROR: /yo is not a directory",
    ),
    ("mkdir /yo", "directory created"),
    ("read /yo", "ERROR: /yo/ is a directory, file required"),
    ("ls /yo", "WARNING: directory is empty"),
    ("read /yo/nada", "ERROR: file does not exist"),
    ("write /yo whatever", "ERROR: file already exists"),
    ("write /yo/apple red", "file written"),
    ("read /yo/apple", "red"),
    ("mkdir /yo/apple", "ERROR: file already exists"),
    ("ls /invalid", "ERROR: file does not exist"),
    ("ls /foo", "ERROR: /foo is not a directory"),
    ("ls /", "* /*bar*\n* /*foo*\n* /yo/"),
    ("invalid command", "ERROR: unrecognized command"),
    ("write", "ERROR: syntax: write <path> <some_text>"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_virtual_fs_storage_encoding() {
        let mut filesystem = VirtualFs::default();
        assert_eq!(
            filesystem.command("directory@example.test", "write /file فارسی 🌻"),
            "file written"
        );
        let state = filesystem.to_storage().unwrap();
        assert!(state.contains(r#""content": "\u0641\u0627\u0631\u0633\u06cc \ud83c\udf3b""#));
        let mut restored: VirtualFs = serde_json::from_str(&state).unwrap();
        assert_eq!(
            restored.command("directory@example.test", "read /file"),
            "فارسی 🌻"
        );
    }

    #[test]
    fn replays_virtual_fs_examples() {
        let mut filesystem = VirtualFs::default();
        for &(command, expected) in SAMPLE {
            assert_eq!(
                filesystem.command("user@example.test", command),
                expected,
                "{command}"
            );
        }
    }
}
