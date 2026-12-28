use std::{
    collections::HashMap,
    env,
    error::Error,
    fs::{self, Permissions},
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use rustpython_parser::{Parse, ast};
use serde_json::{Map, Value, json};

const USAGE: &str = "Usage: tools/generate-native-realm-bootstrap [--check]";
const SETTINGS: &[(&str, &str)] = &[
    ("max_avatar_file_size_mib", "MAX_AVATAR_FILE_SIZE_MIB"),
    (
        "max_bulk_subscription_messages",
        "MAX_BULK_SUBSCRIPTION_MESSAGES",
    ),
    ("max_icon_file_size_mib", "MAX_ICON_FILE_SIZE_MIB"),
    ("max_logo_file_size_mib", "MAX_LOGO_FILE_SIZE_MIB"),
    ("max_reminder_note_length", "MAX_REMINDER_NOTE_LENGTH"),
    ("password_min_length", "PASSWORD_MIN_LENGTH"),
    ("password_max_length", "PASSWORD_MAX_LENGTH"),
    ("password_min_guesses", "PASSWORD_MIN_GUESSES"),
    ("server_inline_image_preview", "INLINE_IMAGE_PREVIEW"),
    (
        "server_inline_url_embed_preview",
        "INLINE_URL_EMBED_PREVIEW",
    ),
    (
        "server_min_deactivated_realm_deletion_days",
        "MIN_DEACTIVATED_REALM_DELETION_DAYS",
    ),
    (
        "server_max_deactivated_realm_deletion_days",
        "MAX_DEACTIVATED_REALM_DELETION_DAYS",
    ),
    (
        "server_presence_ping_interval_seconds",
        "PRESENCE_PING_INTERVAL_SECS",
    ),
    (
        "server_presence_offline_threshold_seconds",
        "OFFLINE_THRESHOLD_SECS",
    ),
    (
        "server_typing_started_expiry_period_milliseconds",
        "TYPING_STARTED_EXPIRY_PERIOD_MILLISECONDS",
    ),
    (
        "server_typing_started_wait_period_milliseconds",
        "TYPING_STARTED_WAIT_PERIOD_MILLISECONDS",
    ),
    (
        "server_typing_stopped_wait_period_milliseconds",
        "TYPING_STOPPED_WAIT_PERIOD_MILLISECONDS",
    ),
];

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Definitions<'a> = HashMap<&'a str, &'a ast::Expr>;

fn parse(root: &Path, path: &str) -> Result<ast::Suite> {
    Ok(ast::Suite::parse(
        &fs::read_to_string(root.join(path))?,
        path,
    )?)
}

fn binding(statement: &ast::Stmt) -> Option<(&str, &ast::Expr)> {
    let (target, value) = match statement {
        ast::Stmt::Assign(assign) => (assign.targets.first()?, assign.value.as_ref()),
        ast::Stmt::AnnAssign(assign) => (assign.target.as_ref(), assign.value.as_deref()?),
        _ => return None,
    };
    let ast::Expr::Name(target) = target else {
        return None;
    };
    Some((target.id.as_str(), value))
}

fn definitions<'a>(body: &'a [ast::Stmt], name: &str) -> Result<Definitions<'a>> {
    let body = if name.is_empty() {
        body
    } else {
        body.iter()
            .find_map(|statement| match statement {
                ast::Stmt::ClassDef(class) if class.name.as_str() == name => {
                    Some(class.body.as_slice())
                }
                _ => None,
            })
            .ok_or_else(|| format!("Missing Python class {name}"))?
    };
    Ok(body.iter().filter_map(binding).collect())
}

fn setting<'a>(definitions: &Definitions<'a>, name: &str) -> Result<&'a ast::Expr> {
    definitions
        .get(name)
        .copied()
        .ok_or_else(|| format!("Missing setting {name}").into())
}

fn literal_string(expression: &ast::Expr) -> Result<&str> {
    match expression {
        ast::Expr::Constant(constant) => match &constant.value {
            ast::Constant::Str(value) => Ok(value),
            _ => Err("Expected a Python string literal".into()),
        },
        _ => Err("Expected a Python string literal".into()),
    }
}

fn dict_entries(expression: &ast::Expr) -> Result<Vec<(&str, &ast::Expr)>> {
    let ast::Expr::Dict(dictionary) = expression else {
        return Err("Expected a Python dictionary".into());
    };
    dictionary
        .keys
        .iter()
        .zip(&dictionary.values)
        .map(|(key, value)| {
            Ok((
                literal_string(key.as_ref().ok_or("Expected a dictionary key")?)?,
                value,
            ))
        })
        .collect()
}

fn call(expression: &ast::Expr) -> Result<&ast::ExprCall> {
    match expression {
        ast::Expr::Call(call) => Ok(call),
        _ => Err("Expected a settings constructor".into()),
    }
}

fn named_call<'a>(expression: &'a ast::Expr, name: &str) -> Result<&'a ast::ExprCall> {
    let call = call(expression)?;
    if matches!(call.func.as_ref(), ast::Expr::Name(function) if function.id.as_str() == name) {
        Ok(call)
    } else {
        Err(format!("Expected a {name} call").into())
    }
}

fn call_keywords(call: &ast::ExprCall) -> Result<Vec<(&str, &ast::Expr)>> {
    call.keywords
        .iter()
        .map(|argument| {
            Ok((
                argument
                    .arg
                    .as_ref()
                    .ok_or("Expected a named settings argument")?
                    .as_str(),
                &argument.value,
            ))
        })
        .collect()
}

struct Literals<'a> {
    groups: Definitions<'a>,
}

impl Literals<'_> {
    fn value(&self, expression: &ast::Expr) -> Result<Value> {
        match expression {
            ast::Expr::Constant(constant) => match &constant.value {
                ast::Constant::None => Ok(Value::Null),
                ast::Constant::Bool(value) => Ok(json!(value)),
                ast::Constant::Str(value) => Ok(json!(value)),
                ast::Constant::Int(value) => Ok(json!(value.to_string().parse::<i64>()?)),
                ast::Constant::Float(value) => Ok(json!(value)),
                _ => Err("Unsupported constant in a native setting".into()),
            },
            ast::Expr::List(list) => Ok(Value::Array(
                list.elts
                    .iter()
                    .map(|value| self.value(value))
                    .collect::<Result<_>>()?,
            )),
            ast::Expr::Tuple(tuple) => Ok(Value::Array(
                tuple
                    .elts
                    .iter()
                    .map(|value| self.value(value))
                    .collect::<Result<_>>()?,
            )),
            ast::Expr::Dict(_) => self.object(dict_entries(expression)?),
            ast::Expr::Call(_) => {
                let call = named_call(expression, "gettext_lazy")?;
                Ok(json!(literal_string(
                    call.args.first().ok_or("Missing translation text")?
                )?))
            }
            ast::Expr::Attribute(attribute) if matches!(attribute.value.as_ref(), ast::Expr::Name(group) if group.id.as_str() == "SystemGroups") => {
                self.value(setting(&self.groups, attribute.attr.as_str())?)
            }
            _ => Err("Unsupported Python expression in a native setting".into()),
        }
    }

    fn object(&self, fields: Vec<(&str, &ast::Expr)>) -> Result<Value> {
        fields
            .into_iter()
            .map(|(name, value)| Ok((name.to_owned(), self.value(value)?)))
            .collect()
    }

    fn permissions(&self, expression: &ast::Expr) -> Result<Value> {
        let fields = if matches!(expression, ast::Expr::Dict(_)) {
            dict_entries(expression)?
        } else {
            call_keywords(named_call(expression, "dict")?)?
        };
        let mut permissions = Map::new();
        for (name, expression) in fields {
            let mut record = json!({
                "require_system_group": false,
                "allow_internet_group": false,
                "default_for_system_groups": null,
                "allowed_system_groups": [],
            });
            for (key, value) in call_keywords(named_call(expression, "GroupPermissionSetting")?)? {
                record[key] = self.value(value)?;
            }
            permissions.insert(name.to_owned(), record);
        }
        Ok(Value::Object(permissions))
    }
}

fn version(root: &Path, python: &[ast::Stmt]) -> Result<(String, String)> {
    match fs::read_to_string(root.join("zulip-git-version")) {
        Ok(version) => {
            let mut lines = version.lines();
            Ok((
                lines.next().unwrap_or_default().trim().to_owned(),
                lines.next().unwrap_or_default().trim().to_owned(),
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let version = python
                .iter()
                .filter_map(binding)
                .find_map(|(name, expression)| {
                    (name == "ZULIP_VERSION")
                        .then(|| literal_string(expression).ok())
                        .flatten()
                })
                .ok_or("Missing Zulip release version")?;
            Ok((version.to_owned(), String::new()))
        }
        Err(error) => Err(error.into()),
    }
}

fn generate(root: &Path) -> Result<String> {
    let groups = parse(root, "zerver/models/groups.py")?;
    let literals = Literals {
        groups: definitions(&groups, "SystemGroups")?,
    };
    let realm_python = parse(root, "zerver/models/realms.py")?;
    let stream_python = parse(root, "zerver/models/streams.py")?;
    let folder_python = parse(root, "zerver/models/channel_folders.py")?;
    let message_python = parse(root, "zerver/models/messages.py")?;
    let constant_python = parse(root, "zerver/models/constants.py")?;
    let settings_python = parse(root, "zproject/default_settings.py")?;
    let account_python = parse(root, "zerver/lib/external_accounts.py")?;
    let thumbnail_python = parse(root, "zerver/lib/thumbnail.py")?;
    let version_python = parse(root, "version.py")?;

    let realms = definitions(&realm_python, "Realm")?;
    let streams = definitions(&stream_python, "Stream")?;
    let group_model = definitions(&groups, "NamedUserGroup")?;
    let folders = definitions(&folder_python, "ChannelFolder")?;
    let messages = definitions(&message_python, "Message")?;
    let constants = definitions(&constant_python, "")?;
    let settings = definitions(&settings_python, "")?;
    let account_defs = definitions(&account_python, "")?;
    let thumbnails = definitions(&thumbnail_python, "")?;
    let version_defs = definitions(&version_python, "")?;

    let mut catalog = Map::new();
    for (target, name) in SETTINGS {
        catalog.insert(
            (*target).to_owned(),
            literals.value(setting(&settings, name)?)?,
        );
    }
    for (target, definitions, name) in [
        (
            "gif_rating_policy_options",
            &realms,
            "GIF_RATING_POLICY_OPTIONS",
        ),
        ("max_stream_name_length", &streams, "MAX_NAME_LENGTH"),
        (
            "max_stream_description_length",
            &streams,
            "MAX_DESCRIPTION_LENGTH",
        ),
        (
            "max_channel_folder_description_length",
            &folders,
            "MAX_DESCRIPTION_LENGTH",
        ),
        (
            "max_channel_folder_name_length",
            &folders,
            "MAX_NAME_LENGTH",
        ),
        ("max_topic_length", &constants, "MAX_TOPIC_NAME_LENGTH"),
        (
            "realm_empty_topic_display_name",
            &messages,
            "EMPTY_TOPIC_FALLBACK_NAME",
        ),
        (
            "upgrade_text_for_wide_organization_logo",
            &realms,
            "UPGRADE_TEXT_STANDARD",
        ),
        ("zulip_feature_level", &version_defs, "API_FEATURE_LEVEL"),
    ] {
        catalog.insert(
            target.to_owned(),
            literals.value(setting(definitions, name)?)?,
        );
    }
    let (version, merge_base) = version(root, &version_python)?;
    catalog.insert("zulip_version".to_owned(), json!(version));
    catalog.insert("zulip_merge_base".to_owned(), json!(merge_base));
    let accounts = dict_entries(setting(&account_defs, "DEFAULT_EXTERNAL_ACCOUNTS")?)?;
    let accounts = accounts
        .into_iter()
        .map(|(name, account)| {
            Ok((
                name.to_owned(),
                literals.object(call_keywords(call(account)?)?)?,
            ))
        })
        .collect::<Result<Map<String, Value>>>()?;
    catalog.insert(
        "realm_default_external_accounts".to_owned(),
        Value::Object(accounts),
    );
    let providers = literals.value(setting(&realms, "VIDEO_CHAT_PROVIDERS")?)?;
    let providers = ["disabled", "jitsi_meet"]
        .into_iter()
        .map(|name| {
            Ok((
                name.to_owned(),
                providers
                    .get(name)
                    .ok_or_else(|| format!("Missing video provider {name}"))?
                    .clone(),
            ))
        })
        .collect::<Result<Map<String, Value>>>()?;
    catalog.insert(
        "realm_available_video_chat_providers".to_owned(),
        Value::Object(providers),
    );
    let reports = dict_entries(setting(&realms, "REPORT_MESSAGE_REASONS")?)?
        .into_iter()
        .map(|(key, name)| Ok(json!({"key": key, "name": literals.value(name)?})))
        .collect::<Result<Vec<_>>>()?;
    catalog.insert(
        "server_report_message_types".to_owned(),
        Value::Array(reports),
    );
    catalog.insert(
        "server_supported_permission_settings".to_owned(),
        json!({
            "realm": literals.permissions(setting(&realms, "REALM_PERMISSION_GROUP_SETTINGS")?)?,
            "stream": literals.permissions(setting(&streams, "stream_permission_group_settings")?)?,
            "group": literals.permissions(setting(&group_model, "GROUP_PERMISSION_SETTINGS")?)?,
        }),
    );
    let formats = match setting(&thumbnails, "THUMBNAIL_OUTPUT_FORMATS")? {
        ast::Expr::List(formats) => &formats.elts,
        ast::Expr::Tuple(formats) => &formats.elts,
        _ => return Err("Expected thumbnail output formats".into()),
    };
    let formats = formats
        .iter()
        .map(|format| {
            let format = call(format)?;
            let [extension, width, height] = format.args.as_slice() else {
                return Err("Invalid thumbnail format".into());
            };
            let (extension, width, height) = (
                literal_string(extension)?,
                literals.value(width)?,
                literals.value(height)?,
            );
            let animate = call_keywords(format)?
                .into_iter()
                .find(|(name, _)| *name == "animated")
                .ok_or("Missing thumbnail animation setting")?;
            let animated = literals
                .value(animate.1)?
                .as_bool()
                .ok_or("Expected a thumbnail animation flag")?;
            let suffix = if animated { "-anim" } else { "" };
            Ok(
                json!({"name": format!("{width}x{height}{suffix}.{extension}"), "format": extension,
                  "max_width": width, "max_height": height, "animated": animated}),
            )
        })
        .collect::<Result<Vec<_>>>()?;
    catalog.insert("server_thumbnail_formats".to_owned(), Value::Array(formats));
    Ok(serde_json::to_string_pretty(&catalog)? + "\n")
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or(USAGE)?);
    let check = match args.next() {
        None => false,
        Some(option) if option == "--check" => true,
        Some(option) if option == "-h" || option == "--help" => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(_) => return Err(USAGE.into()),
    };
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let output = generate(&root)?;
    let data = root.join("rust-backend/data");
    let path = data.join("realm_bootstrap.json");
    if check {
        if fs::read_to_string(&path)? != output {
            return Err("Regenerate rust-backend/data/realm_bootstrap.json with this tool".into());
        }
    } else {
        let mut file = tempfile::NamedTempFile::new_in(&data)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o644))?;
        file.write_all(output.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)?;
    }
    Ok(())
}
