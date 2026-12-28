use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fs::{self, File, Permissions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

use feruca::{Collator, Tailoring};
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use unicode_normalization::UnicodeNormalization;

const USAGE: &str = "Usage: tools/compile-native-locales [--metadata-only]";
const LANGUAGE_NAMES: &str = include_str!("zulip-locales/language-names.json");
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn locale_directory(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn locales(repository: &Path) -> Result<BTreeSet<String>> {
    if let Ok(files) = Command::new("git")
        .current_dir(repository)
        .args(["ls-files", "-z", "--", "locale"])
        .output()
        && files.status.success()
    {
        return Ok(files
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|path| std::str::from_utf8(path).ok())
            .filter_map(|path| {
                path.strip_prefix("locale/")?
                    .strip_suffix("/LC_MESSAGES/django.po")
            })
            .filter(|locale| locale_directory(locale))
            .map(str::to_owned)
            .collect());
    }
    let mut locales = BTreeSet::new();
    for entry in fs::read_dir(repository.join("locale"))? {
        let entry = entry?;
        if let Ok(locale) = entry.file_name().into_string()
            && locale_directory(&locale)
            && entry.path().join("LC_MESSAGES/django.po").is_file()
        {
            locales.insert(locale);
        }
    }
    Ok(locales)
}

struct Staged {
    file: NamedTempFile,
    destination: PathBuf,
}

impl Staged {
    fn new(destination: PathBuf) -> Result<Self> {
        let file = NamedTempFile::new_in(destination.parent().expect("catalog directory"))?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o644))?;
        Ok(Self { file, destination })
    }

    fn json(destination: PathBuf, data: Value) -> Result<Self> {
        let mut staged = Self::new(destination)?;
        serde_json::to_writer_pretty(staged.file.as_file_mut(), &data)?;
        staged.file.as_file_mut().write_all(b"\n")?;
        Ok(staged)
    }

    fn catalog(source: &Path) -> Result<Self> {
        let staged = Self::new(source.with_extension("mo"))?;
        let compiled = Command::new("msgfmt")
            .arg("--check-format")
            .arg("-o")
            .arg(staged.file.path())
            .arg(source)
            .output()?;
        if !compiled.status.success() {
            return Err(format!(
                "msgfmt failed for {}: {}",
                source.display(),
                String::from_utf8_lossy(&compiled.stderr)
            )
            .into());
        }
        Ok(staged)
    }

    fn publish(self) -> Result<()> {
        self.file.as_file().sync_all()?;
        self.file.persist(self.destination)?;
        Ok(())
    }
}

struct Language {
    code: String,
    locale: String,
    english: String,
    local: String,
    percent_translated: Option<usize>,
}

impl Language {
    fn record(&self, local_name: bool) -> Value {
        let mut value = json!({
            "code": self.code, "locale": self.locale,
            "name": if local_name { &self.local } else { &self.english },
        });
        if !local_name {
            value["name_local"] = json!(self.local);
        }
        if let Some(percent) = self.percent_translated {
            value["percent_translated"] = json!(percent);
        }
        value
    }
}

fn language(
    path: &Path,
    locale: String,
    names: &BTreeMap<String, [String; 2]>,
) -> Result<Language> {
    let code = locale.to_lowercase().replacen('_', "-", 1);
    let catalog = polib::po_file::parse(&path.join("LC_MESSAGES/django.po"))?;
    let frontend: BTreeMap<String, Value> =
        serde_json::from_reader(File::open(path.join("translations.json"))?)?;
    let (backend_total, backend_translated) = catalog
        .messages()
        .filter(|message| !message.msgid().is_empty() && !message.is_fuzzy())
        .fold((0, 0), |(total, translated), message| {
            (total + 1, translated + usize::from(message.is_translated()))
        });
    let translated = backend_translated
        + frontend
            .values()
            .filter(|value| value.as_str() != Some(""))
            .count();
    let total = backend_total + frontend.len();
    let percentage = translated
        .checked_mul(100)
        .and_then(|value| value.checked_div(total))
        .ok_or("Empty translation catalog")?;
    let (english, local) = if let Some([english, local]) = names.get(&code) {
        (english.as_str(), local.as_str())
    } else {
        let (english, _) = catalog
            .metadata
            .language_team
            .rsplit_once(" <")
            .ok_or_else(|| format!("Unknown language {locale}"))?;
        let local = catalog
            .find_message(None, english, None)
            .filter(|message| message.is_translated() && !message.is_fuzzy())
            .and_then(|message| message.msgstr().ok())
            .unwrap_or(english);
        (english, local)
    };
    Ok(Language {
        code,
        locale,
        english: english.nfc().collect(),
        local: local.nfc().collect(),
        percent_translated: Some(percentage),
    })
}

fn compile(repository: &Path, metadata_only: bool) -> Result<()> {
    let locale_path = repository.join("locale");
    let names = serde_json::from_str(LANGUAGE_NAMES)?;
    let mut languages = vec![Language {
        code: "en".to_owned(),
        locale: "en".to_owned(),
        english: "English".to_owned(),
        local: "English".to_owned(),
        percent_translated: None,
    }];
    let mut outputs = Vec::new();
    for locale in locales(repository)? {
        let path = locale_path.join(&locale);
        let catalogs = path.join("LC_MESSAGES");
        if locale == "en" || !catalogs.is_dir() {
            continue;
        }
        languages.push(language(&path, locale, &names)?);
        if !metadata_only {
            for entry in fs::read_dir(catalogs)? {
                let source = entry?.path();
                if source.extension().is_some_and(|suffix| suffix == "po") {
                    outputs.push(Staged::catalog(&source)?);
                }
            }
        }
    }
    languages.sort_by(|first, second| first.locale.cmp(&second.locale));
    let options: Vec<_> = languages
        .iter()
        .map(|language| language.record(false))
        .collect();
    let mut collator = Collator::new(Tailoring::Ducet, false, false);
    languages.sort_by(|first, second| collator.collate(&first.local, &second.local));
    let name_map: Vec<_> = languages
        .iter()
        .map(|language| language.record(true))
        .collect();
    outputs.push(Staged::json(
        locale_path.join("language_options.json"),
        json!({"languages": options}),
    )?);
    outputs.push(Staged::json(
        locale_path.join("language_name_map.json"),
        json!({"name_map": name_map}),
    )?);
    for output in outputs {
        output.publish()?;
    }
    println!("Prepared {} native languages.", languages.len());
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let repository = PathBuf::from(args.next().ok_or(USAGE)?);
    let metadata_only = match args.next() {
        None => false,
        Some(option) if option == "--metadata-only" => true,
        Some(option) if option == "-h" || option == "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(_) => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    compile(&repository, metadata_only)
}
