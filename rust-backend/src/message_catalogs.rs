use std::{collections::HashMap, error::Error, fs, io, path::Path};

use gettext::Catalog;

#[derive(Default)]
pub(crate) struct MessageCatalogs(HashMap<String, Catalog>);

impl MessageCatalogs {
    pub(crate) fn load(directory: &Path) -> Result<Self, Box<dyn Error>> {
        let mut messages = HashMap::new();
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let path = entry.path().join("LC_MESSAGES/django.mo");
            let file = match fs::File::open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let locale = entry
                .file_name()
                .to_string_lossy()
                .replace('_', "-")
                .to_ascii_lowercase();
            let locale = match locale.as_str() {
                // Zulip's catalog names for these predate Django's current language codes.
                "pt" => "pt-br".to_owned(),
                "pt-pt" => "pt".to_owned(),
                _ => locale,
            };
            let catalog =
                Catalog::parse(file).map_err(|error| format!("{}: {error}", path.display()))?;
            messages.insert(locale, catalog);
        }
        Ok(Self(messages))
    }

    pub(crate) fn catalog(&self, language: &str) -> Option<&Catalog> {
        std::iter::successors(Some(language), |tag| {
            tag.rsplit_once('-').map(|(base, _)| base)
        })
        .find_map(|tag| self.0.get(tag))
    }

    pub(crate) fn gettext<'a>(&'a self, language: &str, message: &'a str) -> &'a str {
        self.catalog(language)
            .map_or(message, |catalog| catalog.gettext(message))
    }

    #[cfg(feature = "native-email-worker")]
    pub(crate) fn languages(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }
}
