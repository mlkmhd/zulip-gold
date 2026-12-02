#![cfg(all(feature = "http", target_os = "linux"))]

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
};

use _zulip_backend::http::{
    own_profile::{
        AvatarEmailLowercase, ProfileAvatars, ReadError, read_authenticated,
        read_with_avatar_provider, success_body,
    },
    own_profile_presentation::{
        AvatarKind, AvatarUploadUrls, BotAsset, BotAssetCheck, BotAvatarPolicy,
        DefaultAvatarPolicy, Presentation, ProfileStaticAssets, ResolvedAvatar, TimezoneAliases,
        avatar_kind, system_bot,
    },
};
use serde::Deserialize;
use serde_json::Value;
use tokio_postgres::{Config, NoTls};

#[derive(Deserialize)]
struct DefaultAvatarCase {
    enabled: bool,
    overrides: BTreeMap<i32, bool>,
    configured: Option<String>,
    email: String,
    realm: i32,
    version: i16,
    static_url: String,
    url: String,
}

#[derive(Deserialize)]
struct UploadAndBotCases {
    stored: Vec<StoredCase>,
    bots: Vec<BotCase>,
}
#[derive(Deserialize)]
struct StoredCase {
    backend: String,
    version: i16,
    url: String,
}
#[derive(Deserialize)]
struct BotCase {
    email: String,
    path: String,
    manifest_url: String,
    mode: String,
    present: bool,
    url: Option<String>,
}

#[derive(Deserialize)]
struct ReferenceCase {
    mode: String,
    user: i32,
    realm: i32,
    avatar: String,
    avatar_kind: AvatarKind,
    avatar_version: i16,
    payload: Value,
    native_body: Option<String>,
}

#[derive(Deserialize)]
struct AvatarCases {
    system_bot_emails: BTreeSet<String>,
    cases: Vec<AvatarCase>,
}

#[derive(Deserialize)]
struct AvatarCase {
    email: String,
    delivery_email: String,
    source: String,
    kind: AvatarKind,
    is_system_bot: bool,
}

#[derive(Deserialize)]
struct AvatarHandoffCases {
    system_bot_emails: BTreeSet<String>,
    cases: Vec<AvatarHandoffCase>,
}

#[derive(Deserialize)]
struct AvatarHandoffCase {
    label: String,
    generation: u8,
    user: i32,
    realm: i32,
    avatar_version: i16,
    avatar_source: String,
    avatar_kind: AvatarKind,
    expected_url: String,
    timezone: String,
    is_bot: bool,
}

#[tokio::test]
#[ignore = "requires the owner-private synthetic Django self-profile fixture"]
async fn own_profile_matches_django() {
    let root = PathBuf::from(env::var_os("ZULIP_OWN_PROFILE_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let temp = env::temp_dir().canonicalize().unwrap();
    assert!(root != temp && root.starts_with(temp));
    let owner = fs::metadata("/proc/self").unwrap().uid();
    let private_directory = |metadata: fs::Metadata| {
        metadata.is_dir()
            && metadata.uid() == owner
            && metadata.permissions().mode() & 0o777 == 0o700
    };
    assert!(private_directory(fs::metadata(&root).unwrap()));
    let socket = PathBuf::from(env::var_os("ISOLATED_PG_SOCKET").unwrap())
        .canonicalize()
        .unwrap();
    assert!(socket.starts_with(&root) && private_directory(fs::metadata(&socket).unwrap()));
    let port = env::var("ISOLATED_PG_PORT")
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let socket_file = fs::symlink_metadata(socket.join(format!(".s.PGSQL.{port}"))).unwrap();
    assert!(socket_file.file_type().is_socket() && socket_file.uid() == owner);
    let private_input = |name: &str| {
        let path = root.join(name);
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.file_type().is_file() && metadata.uid() == owner);
        path
    };
    let expected = private_input("own-profile.json");
    let tzdata = fs::read_to_string(private_input("profile-tzdata.zi")).unwrap();
    let timezone_aliases = TimezoneAliases::parse(&tzdata).unwrap();
    let django_aliases: BTreeMap<String, String> = serde_json::from_reader(
        fs::File::open(private_input("profile-timezone-aliases.json")).unwrap(),
    )
    .unwrap();
    assert!(!django_aliases.is_empty());
    assert_eq!(timezone_aliases.entries(), &django_aliases);
    eprintln!("{} tzdata aliases match Django.", django_aliases.len());

    let avatars: AvatarCases = serde_json::from_reader(
        fs::File::open(private_input("profile-avatar-cases.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(avatars.cases.len(), 12);
    for case in &avatars.cases {
        assert_eq!(
            avatar_kind(
                &case.delivery_email,
                &case.source,
                &avatars.system_bot_emails
            ),
            case.kind
        );
        assert_eq!(
            system_bot(&case.email, &avatars.system_bot_emails),
            case.is_system_bot
        );
    }
    let cases: Vec<ReferenceCase> =
        serde_json::from_reader(fs::File::open(expected).unwrap()).unwrap();
    assert_eq!(cases.len(), 11);
    assert_eq!(cases.iter().filter(|case| case.mode == "basic").count(), 6);
    assert_eq!(
        cases.iter().filter(|case| case.mode == "session").count(),
        5
    );

    let (mut client, connection) = Config::new()
        .host_path(socket)
        .port(port)
        .user(env::var("ISOLATED_PG_ROLE").unwrap())
        .dbname("zulip_test")
        .connect(NoTls)
        .await
        .unwrap();
    let connection = tokio::spawn(connection);
    let tx = client
        .build_transaction()
        .read_only(true)
        .start()
        .await
        .unwrap();
    let local = tx
        .query_one(
            "SELECT inet_server_addr() IS NULL, current_database(), current_setting('listen_addresses'), current_setting('transaction_read_only')",
            &[],
        )
        .await
        .unwrap();
    assert!(local.get::<_, bool>(0));
    assert_eq!(local.get::<_, String>(1), "zulip_test");
    assert_eq!(local.get::<_, String>(2), "");
    assert_eq!(local.get::<_, String>(3), "on");

    let mut byte_matches = 0;
    for case in cases {
        let presentation_for = |user_id, realm_id, version, kind| Presentation {
            avatar: ResolvedAvatar {
                user_id,
                realm_id,
                version,
                kind,
                url: case.avatar.as_str().into(),
            },
            system_bot_emails: &avatars.system_bot_emails,
            timezone_aliases: &timezone_aliases,
        };
        let different = if case.avatar_kind == AvatarKind::Stored {
            AvatarKind::Default
        } else {
            AvatarKind::Stored
        };
        let presentation =
            |kind| presentation_for(case.user, case.realm, case.avatar_version, kind);
        for mismatched in [
            presentation(different),
            presentation_for(0, case.realm, case.avatar_version, case.avatar_kind),
            presentation_for(case.user, 0, case.avatar_version, case.avatar_kind),
            presentation_for(
                case.user,
                case.realm,
                case.avatar_version.wrapping_add(1),
                case.avatar_kind,
            ),
        ] {
            assert!(matches!(
                read_authenticated(&tx, case.user, case.realm, mismatched).await,
                Err(ReadError::AvatarContextMismatch)
            ));
        }
        let result = read_authenticated(&tx, case.user, case.realm, presentation(case.avatar_kind))
            .await
            .unwrap()
            .unwrap();
        if let Some(expected) = &case.native_body {
            assert_eq!(
                success_body(&result).unwrap(),
                expected.as_bytes(),
                "{}",
                case.mode
            );
            byte_matches += 1;
        }
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            case.payload,
            "{}",
            case.mode
        );
        assert!(
            read_authenticated(&tx, case.user, 0, presentation(case.avatar_kind))
                .await
                .unwrap()
                .is_none()
        );
    }
    if env::var_os("ZULIP_OWN_PROFILE_REQUIRE_NATIVE_WIRE").is_some() {
        assert_eq!(byte_matches, 11);
    }
    eprintln!(
        "{byte_matches} exact successful GET bodies matched the default Django native bridge."
    );
    let defaults = private_input("profile-default-avatar.json");
    let defaults: Vec<DefaultAvatarCase> =
        serde_json::from_reader(fs::File::open(defaults).unwrap()).unwrap();
    let lowercase = AvatarEmailLowercase::load(&private_input("profile-lowercase.json")).unwrap();
    assert_eq!(defaults.len(), 18);
    for case in defaults {
        let policy = DefaultAvatarPolicy {
            gravatar_enabled: case.enabled,
            gravatar_realm_overrides: &case.overrides,
            default_avatar_uri: case.configured.as_deref(),
        };
        let url = policy.resolve(
            case.realm,
            case.version,
            &case.email,
            |email| lowercase.lower(email),
            |asset| {
                assert_eq!(asset, "images/default-avatar.png");
                Some(case.static_url)
            },
        );
        assert_eq!(url.as_deref(), Some(case.url.as_str()));
    }
    let policy = DefaultAvatarPolicy {
        gravatar_enabled: false,
        gravatar_realm_overrides: &BTreeMap::new(),
        default_avatar_uri: None,
    };
    assert!(
        policy
            .resolve(0, 1, "x", str::to_lowercase, |_| None)
            .is_none()
    );
    assert!(
        policy
            .resolve(0, 1, "x", str::to_lowercase, |_| Some(
                "javascript:invalid".into()
            ))
            .is_none()
    );
    eprintln!("18 real Django default-avatar URL cases matched the Rust resolver.");
    let storage_cases: UploadAndBotCases = serde_json::from_reader(
        fs::File::open(private_input("profile-upload-bot-avatar.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(storage_cases.stored.len(), 8);
    for case in storage_cases.stored {
        let sdk = match case.backend.as_str() {
            "local" => AvatarUploadUrls::Local,
            "s3" => AvatarUploadUrls::S3 {
                public_upload_root: "https://assets.example.invalid/bucket/prefix/",
            },
            _ => panic!("unexpected fixture storage"),
        };
        assert_eq!(
            sdk.stored(524, 713, case.version, "synthetic-own-profile-avatar-only")
                .as_deref(),
            Some(case.url.as_str())
        );
        assert!(sdk.stored(524, 713, case.version, "").is_none());
    }
    for public_upload_root in [
        "https://assets.example.invalid/bucket/../prefix/",
        "https://assets.example.invalid/bucket//prefix/",
        "https://assets.example.invalid/bucket/?q=/",
    ] {
        assert!(
            AvatarUploadUrls::S3 { public_upload_root }
                .stored(524, 713, 17, "synthetic-own-profile-avatar-only")
                .is_none()
        );
    }
    assert_eq!(storage_cases.bots.len(), 25);
    for case in storage_cases.bots {
        let check = match case.mode.as_str() {
            "dev" => BotAssetCheck::DevFinder,
            "production" => BotAssetCheck::ProductionStorage,
            "unchecked" => BotAssetCheck::Unchecked,
            _ => panic!("unexpected asset mode"),
        };
        let policy = BotAvatarPolicy {
            welcome_email: "welcome@example.invalid",
            notification_email: "notify@example.invalid",
            gateway_email: "gateway@example.invalid",
            check,
        };
        let url = policy.resolve(&case.email, |path, actual_check| {
            assert_eq!(path, case.path);
            assert_eq!(
                std::mem::discriminant(&actual_check),
                std::mem::discriminant(&check)
            );
            Some(if case.present {
                BotAsset::Url(case.manifest_url)
            } else {
                BotAsset::Missing
            })
        });
        assert_eq!(url, case.url);
        assert!(policy.resolve(&case.email, |_, _| None).is_none());
    }
    eprintln!("8 local/S3 and 25 system-bot Django avatar cases matched Rust.");
    let assets = ProfileStaticAssets::load(
        &private_input("staticfiles.json"),
        &root.join("avatar-static"),
        "https://assets.example.invalid/static/",
    )
    .unwrap();
    let expected_manifest: Value = serde_json::from_reader(
        fs::File::open(private_input("profile-manifest-reference.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        policy
            .resolve(
                1,
                17,
                "someone@example.invalid",
                str::to_lowercase,
                |file| match assets.lookup(file, BotAssetCheck::Unchecked)? {
                    BotAsset::Url(url) => Some(url),
                    BotAsset::Missing => None,
                }
            )
            .as_deref(),
        expected_manifest["default"].as_str()
    );
    let bot_assets = BotAvatarPolicy {
        welcome_email: "welcome@example.invalid",
        notification_email: "notification@example.invalid",
        gateway_email: "gateway@example.invalid",
        check: BotAssetCheck::ProductionStorage,
    };
    for (email, key) in [
        ("welcome@example.invalid", "known"),
        ("notification@example.invalid", "missing"),
    ] {
        assert_eq!(
            bot_assets
                .resolve(email, |file, check| assets.lookup(file, check))
                .as_deref(),
            expected_manifest[key].as_str()
        );
    }
    assert!(
        assets
            .lookup("../staticfiles.json", BotAssetCheck::ProductionStorage)
            .is_none()
    );
    assert!(
        assets
            .lookup("images/default-avatar.png", BotAssetCheck::DevFinder)
            .is_none()
    );
    eprintln!("Actual Django manifest hashed, missing and versioned defaults matched.");
    let handoff: AvatarHandoffCases = serde_json::from_reader(
        fs::File::open(private_input("profile-avatar-handoff.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(handoff.cases.len(), 8);
    let expected_labels = BTreeSet::from([
        "stored_user",
        "stored_jdenticon",
        "realm_default",
        "system_bot",
    ]);
    for generation in [1, 2] {
        let case_labels: Vec<_> = handoff
            .cases
            .iter()
            .filter(|case| case.generation == generation)
            .map(|case| case.label.as_str())
            .collect();
        assert_eq!(case_labels.len(), 4);
        assert_eq!(
            case_labels.into_iter().collect::<BTreeSet<_>>(),
            expected_labels
        );
    }
    let mut first_generation = BTreeMap::new();
    for case in &handoff.cases {
        let upload_base = format!("https://upload-{}.example.invalid/", case.generation);
        let static_base = format!("https://static-{}.example.invalid", case.generation);
        let mut overrides = BTreeMap::new();
        if case.label == "realm_default" && case.generation == 2 {
            overrides.insert(case.realm, true);
        }
        let resolver = ProfileAvatars {
            default: DefaultAvatarPolicy {
                gravatar_enabled: false,
                gravatar_realm_overrides: &overrides,
                default_avatar_uri: Some("https://default.example.invalid/avatar.png"),
            },
            bot: BotAvatarPolicy {
                welcome_email: "handoff-bot@example.invalid",
                notification_email: "notification@example.invalid",
                gateway_email: "gateway@example.invalid",
                check: BotAssetCheck::Unchecked,
            },
            upload: AvatarUploadUrls::S3 {
                public_upload_root: &upload_base,
            },
            storage_salt: "synthetic-avatar-resolver-2026",
            lowercase: &lowercase,
        };
        let profile = read_with_avatar_provider(
            &tx,
            case.user,
            case.realm,
            &handoff.system_bot_emails,
            &timezone_aliases,
            |snapshot| {
                assert_eq!(snapshot.user_id, case.user);
                assert_eq!(snapshot.realm_id, case.realm);
                assert_eq!(snapshot.version, case.avatar_version);
                assert_eq!(snapshot.kind, case.avatar_kind);
                assert_eq!(snapshot.source, case.avatar_source);
                assert!(snapshot.delivery_email.ends_with("@example.invalid"));
                resolver.resolve(snapshot, |asset, check| {
                    assert!(matches!(check, BotAssetCheck::Unchecked));
                    Some(BotAsset::Url(format!("{static_base}/{asset}")))
                })
            },
        )
        .await
        .unwrap()
        .unwrap();
        let mut payload = serde_json::to_value(profile).unwrap();
        assert_eq!(payload["user_id"], case.user);
        assert_eq!(payload["avatar_source"], case.avatar_source);
        assert_eq!(payload["avatar_version"], case.avatar_version);
        assert_eq!(payload["timezone"], case.timezone);
        assert_eq!(payload["is_bot"], case.is_bot);
        assert_eq!(
            payload.get("is_system_bot"),
            case.is_bot.then_some(&Value::Bool(true))
        );
        let url = payload
            .as_object_mut()
            .unwrap()
            .remove("avatar_url")
            .unwrap();
        assert_eq!(url, case.expected_url);
        let present_account = (case.user, case.realm, case.avatar_version);
        if case.generation == 1 {
            assert!(
                first_generation
                    .insert(&case.label, (present_account, url, payload))
                    .is_none()
            );
        } else {
            let (previous_account, previous_url, previous_payload) =
                first_generation.remove(&case.label).unwrap();
            assert_eq!(present_account, previous_account);
            assert_ne!(url, previous_url);
            assert_eq!(payload, previous_payload);
        }
    }
    assert!(first_generation.is_empty());
    let case = &handoff.cases[0];
    assert!(matches!(
        read_with_avatar_provider(
            &tx,
            case.user,
            case.realm,
            &handoff.system_bot_emails,
            &timezone_aliases,
            |_| None,
        )
        .await,
        Err(ReadError::AvatarUnavailable)
    ));
    assert!(matches!(
        read_with_avatar_provider(
            &tx,
            case.user,
            case.realm,
            &handoff.system_bot_emails,
            &timezone_aliases,
            |snapshot| Some(ResolvedAvatar {
                user_id: snapshot.user_id,
                realm_id: snapshot.realm_id,
                version: snapshot.version.wrapping_add(1),
                kind: snapshot.kind,
                url: case.expected_url.as_str().into(),
            }),
        )
        .await,
        Err(ReadError::AvatarContextMismatch)
    ));
    assert!(
        read_with_avatar_provider(
            &tx,
            case.user,
            0,
            &handoff.system_bot_emails,
            &timezone_aliases,
            |_| panic!("no provider call for a missing account in the authenticated realm"),
        )
        .await
        .unwrap()
        .is_none()
    );
    eprintln!(
        "8 independently generated request-time avatar URLs match Django across 2 settings generations."
    );

    tx.rollback().await.unwrap();
    drop(client);
    connection.await.unwrap().unwrap();
}
