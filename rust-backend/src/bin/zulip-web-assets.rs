use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    error::Error,
    fs::{self, File, Permissions},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use minijinja::{AutoEscape, Environment, ErrorKind, UndefinedBehavior, Value, context};
use serde::{Deserialize, de::IgnoredAny};

const USAGE: &str =
    "Usage: tools/export-native-web-assets DESTINATION [--signup-domain-policy PATH]";
const MAX_SIGNUP_POLICY_BYTES: u64 = 2 * 1024 * 1024;
const APP_TEMPLATE: &str = "zerver/app/index.html";
const BASE_TEMPLATE: &str = "zerver/base.html";
const ENTRYPOINTS: [(&str, bool); 2] = [("app", false), ("app-classic", true)];
const STATIC_ASSETS: &[&str] = &[
    "images/favicon.svg",
    "images/favicon.png",
    "images/logo/apple-touch-icon-precomposed.png",
    "images/errors/image-not-exist.png",
    "images/muted-user/muted-sender.png",
    "images/navigation-tour-video-thumbnail.png",
    "generated/emoji/emoji_api.json",
    "generated/emoji/images/emoji/unicode/zulip.png",
];

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[derive(Deserialize)]
struct Manifest {
    status: String,
    chunks: BTreeMap<String, Vec<String>>,
    assets: BTreeMap<String, IgnoredAny>,
}

#[derive(Deserialize)]
struct Catalog {
    name_map: Vec<Language>,
}

#[derive(Deserialize)]
struct Language {
    locale: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SignupDomainPolicy {
    domains: Vec<String>,
}

fn write_asset(path: &Path, contents: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().expect("asset parent"))?;
    fs::write(path, contents)?;
    fs::set_permissions(path, Permissions::from_mode(0o644))?;
    Ok(())
}

fn copy_asset(source: &Path, destination: &Path) -> Result<()> {
    if !source.is_file() {
        return Err(format!("Missing asset {}", source.display()).into());
    }
    fs::create_dir_all(destination.parent().expect("asset parent"))?;
    fs::copy(source, destination)?;
    fs::set_permissions(destination, Permissions::from_mode(0o644))?;
    Ok(())
}

fn copy_translations(repository: &Path, stage: &Path) -> Result<()> {
    let source = repository.join("locale");
    let target = stage.join("locale");
    let catalog = source.join("language_name_map.json");
    if !catalog.is_file() {
        return Ok(());
    }
    let languages: Catalog = serde_json::from_reader(File::open(&catalog)?)?;
    copy_asset(&catalog, &target.join("language_name_map.json"))?;
    for language in languages.name_map {
        if language.locale.is_empty()
            || !language
                .locale
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(format!("Unexpected locale name {:?}", language.locale).into());
        }
        let translation = Path::new(&language.locale).join("translations.json");
        if source.join(&translation).is_file() {
            copy_asset(&source.join(&translation), &target.join(&translation))?;
        }
    }
    Ok(())
}

fn copy_signup_domain_policy(source: &Path, stage: &Path) -> Result<()> {
    if !source.is_file() {
        return Err("Expected a signup domain policy file".into());
    }
    let mut contents = Vec::new();
    File::open(source)?
        .take(MAX_SIGNUP_POLICY_BYTES + 1)
        .read_to_end(&mut contents)?;
    if contents.len() as u64 > MAX_SIGNUP_POLICY_BYTES {
        return Err("The signup domain policy is too large".into());
    }
    let policy: SignupDomainPolicy = serde_json::from_slice(&contents)?;
    if policy.domains.is_empty() {
        return Err("The signup domain policy must contain a list of domains".into());
    }
    write_asset(&stage.join("policies/signup-domains.json"), &contents)
}

fn copy_web_assets(repository: &Path, stage: &Path, manifest: &Manifest) -> Result<()> {
    let destination = stage.join("static");
    let static_files = repository.join("static");
    let names: BTreeSet<&str> = manifest
        .assets
        .keys()
        .map(|name| name.split('?').next().unwrap_or(name))
        .collect();
    for name in names {
        let mut bytes = name.strip_prefix("files/").unwrap_or(name).bytes();
        if !bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || !bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            return Err(format!("Unexpected webpack asset name {name:?}").into());
        }
        let relative = Path::new("webpack-bundles").join(name);
        let source = static_files.join(&relative);
        if source.is_symlink() {
            return Err(format!("Unexpected linked webpack asset {name}").into());
        }
        copy_asset(&source, &destination.join(relative))?;
    }
    for name in STATIC_ASSETS {
        copy_asset(&static_files.join(name), &destination.join(name))?;
    }
    let sound_path = Path::new("audio/notification_sounds");
    for sound in fs::read_dir(static_files.join(sound_path))? {
        let sound = sound?;
        let path = sound.path();
        if path
            .extension()
            .is_some_and(|suffix| suffix == "mp3" || suffix == "ogg")
        {
            copy_asset(&path, &destination.join(sound_path).join(sound.file_name()))?;
        }
    }
    copy_asset(
        &repository.join("docs/THIRDPARTY"),
        &stage.join("licenses/THIRDPARTY"),
    )
}

fn asset_url(url: String) -> Value {
    // Keep literal slashes for the installer's release URL substitution.
    Value::from_safe_string(
        url.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&#34;")
            .replace('\'', "&#39;"),
    )
}

fn render_app(
    repository: &Path,
    stage: &Path,
    chunks: BTreeMap<String, Vec<String>>,
) -> Result<()> {
    let templates = repository.join("templates");
    let mut engine = Environment::new();
    engine.set_loader(minijinja::path_loader(&templates));
    engine.set_auto_escape_callback(|_| AutoEscape::Html);
    engine.set_undefined_behavior(UndefinedBehavior::Strict);
    engine.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
    engine.add_function("_", |text: String| text);
    engine.add_function("static", |name: String| {
        asset_url(format!("/static/{name}"))
    });
    engine.add_function("webpack_entry", move |name: String| {
        chunks
            .get(&name)
            .map(|paths| {
                paths
                    .iter()
                    .map(|path| asset_url(format!("/static/webpack-bundles/{path}")))
                    .collect::<Vec<_>>()
            })
            .ok_or_else(|| {
                minijinja::Error::new(ErrorKind::InvalidOperation, "Missing webpack entrypoint")
            })
    });

    // The exported app leaves Jinja translations in their source language.
    let app = fs::read_to_string(templates.join(APP_TEMPLATE))?
        .replace("{% trans %}", "")
        .replace("{% endtrans %}", "");
    engine.add_template_owned(APP_TEMPLATE, app)?;
    // Native pages substitute this fixed marker with the account's live state.
    let base = fs::read_to_string(templates.join(BASE_TEMPLATE))?
        .replace("{% set all_page_params = default_page_params.copy() %}", "")
        .replace(
            "{% set _ = all_page_params.update(page_params|default({})) %}",
            "",
        )
        .replace("{{ all_page_params|tojson }}", "{{ native_page_params }}");
    engine.add_template_owned(BASE_TEMPLATE, base)?;
    let app = engine.get_template(APP_TEMPLATE)?;
    for (name, classic) in ENTRYPOINTS {
        let html = app.render(context! {
            LANGUAGE_CODE => "ZULIP_NATIVE_LOCALE",
            color_scheme => 1,
            user_profile => context! { realm => context! { name => "ZULIP_NATIVE_REALM_NAME" } },
            realm_name => "ZULIP_NATIVE_REALM_NAME",
            native_page_params => Value::from_safe_string(r#"{"native": "ZULIP_NATIVE_PAGE_PARAMS"}"#.to_owned()),
            use_classic_ui => classic,
            csp_nonce => "ZULIP_NATIVE_CSP_NONCE",
            embedded => false,
            is_firefox_android => false,
            has_web_public_streams => false,
            enable_gravatar => false,
            s3_avatar_public_url_prefix => "",
            csrf_input => Value::from_safe_string(
                r#"<input type="hidden" name="csrfmiddlewaretoken" value="ZULIP_NATIVE_CSRF_TOKEN">"#.to_owned(),
            ),
        })?;
        write_asset(
            &stage.join("templates").join(format!("{name}.html")),
            html.as_bytes(),
        )?;
    }
    Ok(())
}

fn export(repository: &Path, destination: &Path, signup_policy: Option<&Path>) -> Result<()> {
    let manifest: Manifest = serde_json::from_reader(File::open(
        repository.join("webpack-stats-production.json"),
    )?)?;
    if manifest.status != "done" {
        return Err("Build the production webpack bundles before exporting them".into());
    }
    for (name, _) in ENTRYPOINTS {
        let Some(chunks) = manifest.chunks.get(name) else {
            return Err("Incomplete webpack entrypoint".into());
        };
        if chunks.is_empty()
            || chunks
                .iter()
                .any(|name| !manifest.assets.contains_key(name))
        {
            return Err("Incomplete webpack entrypoint".into());
        }
    }
    let parent = destination
        .parent()
        .ok_or("Expected a destination directory")?;
    let temporary = tempfile::Builder::new()
        .prefix(".zulip-web-assets-")
        .tempdir_in(parent)?;
    let stage = temporary.path().join("export");
    copy_web_assets(repository, &stage, &manifest)?;
    copy_translations(repository, &stage)?;
    if let Some(policy) = signup_policy {
        copy_signup_domain_policy(policy, &stage)?;
    }
    render_app(repository, &stage, manifest.chunks)?;
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        &stage,
        rustix::fs::CWD,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let repository = PathBuf::from(args.next().ok_or(USAGE)?);
    let mut destination = None;
    let mut signup_policy = None;
    let mut options = true;
    while let Some(arg) = args.next() {
        match arg.to_str().filter(|_| options) {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return Ok(());
            }
            Some("--") => options = false,
            Some("--signup-domain-policy") => {
                signup_policy = Some(PathBuf::from(args.next().ok_or(USAGE)?))
            }
            Some(arg) if arg.starts_with("--signup-domain-policy=") => {
                signup_policy = Some(PathBuf::from(
                    arg.trim_start_matches("--signup-domain-policy="),
                ));
            }
            Some(arg) if arg.starts_with('-') => return Err(USAGE.into()),
            _ if destination.is_none() => destination = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.into()),
        }
    }
    let destination = env::current_dir()?.join(destination.ok_or(USAGE)?);
    export(&repository, &destination, signup_policy.as_deref())
}
