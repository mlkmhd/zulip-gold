#![cfg(all(feature = "http", target_os = "linux"))]

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

use _zulip_backend::http::{
    ClientIpSource, RateLimitConfig, SessionConfig, UserReadConfig,
    own_profile::{
        AvatarEmailLowercase, ProfileAvatars, ProfileReadRehearsal, ReadError, read_authenticated,
        read_with_avatar_provider, success_body,
    },
    own_profile_presentation::{
        AvatarKind, AvatarUploadUrls, BotAsset, BotAssetCheck, BotAvatarPolicy,
        DefaultAvatarPolicy, Presentation, ProfileStaticAssets, ResolvedAvatar, TimezoneAliases,
        avatar_kind, system_bot,
    },
    router_with_user_reads,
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
        .host_path(&socket)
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
        verify_private_http(&root, &socket, port, &avatars.system_bot_emails).await;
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

#[derive(Deserialize)]
struct HttpFixture {
    external_host: String,
    session_cookie: String,
    csrf_cookie: String,
    auth_backends: Value,
    static_url: String,
    welcome: String,
    notification: String,
    gateway: String,
    gravatar: bool,
    gravatar_overrides: BTreeMap<i32, bool>,
    default_avatar_uri: Option<String>,
    cases: Vec<HttpCase>,
}

#[derive(Deserialize)]
struct HttpCase {
    host: String,
    route: String,
    transport: BTreeMap<String, String>,
    body: String,
    head_status: u16,
    get_headers: BTreeMap<String, Option<String>>,
    head_headers: BTreeMap<String, Option<String>>,
    foreign_host: String,
    foreign_status: u16,
}

async fn verify_private_http(
    root: &std::path::Path,
    socket: &std::path::Path,
    port: u16,
    bot_emails: &BTreeSet<String>,
) {
    for name in [
        "profile-private-transport.json",
        "profile-synthetic-session-signing",
        "profile-synthetic-avatar-salt",
    ] {
        let metadata = fs::symlink_metadata(root.join(name)).unwrap();
        assert!(metadata.file_type().is_file() && metadata.permissions().mode() & 0o777 == 0o600);
    }
    let transport: HttpFixture = serde_json::from_reader(
        fs::File::open(root.join("profile-private-transport.json")).unwrap(),
    )
    .unwrap();
    let role = env::var("ISOLATED_PG_ROLE").unwrap();
    assert!(
        socket
            .to_string_lossy()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/-._".contains(c))
    );
    assert!(role.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    let dsn = format!(
        "host={} port={port} user={role} dbname=zulip_test",
        socket.display()
    );
    let sign_path = root.join("profile-synthetic-session-signing");
    let salt = fs::read_to_string(root.join("profile-synthetic-avatar-salt")).unwrap();
    let backends = transport.auth_backends.to_string();
    let pilot = root.join("profile-pilot");
    fs::create_dir(&pilot).unwrap();
    fs::set_permissions(&pilot, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        pilot.join("policy.json"),
        serde_json::to_vec(&serde_json::json!({
            "system_bot_emails": bot_emails,
            "welcome_email": transport.welcome,
            "notification_email": transport.notification,
            "gateway_email": transport.gateway,
            "gravatar_enabled": transport.gravatar,
            "gravatar_overrides": transport.gravatar_overrides,
            "default_avatar_uri": transport.default_avatar_uri,
            "static_url": transport.static_url,
            "upload": {"kind": "local"}
        }))
        .unwrap(),
    )
    .unwrap();
    fs::set_permissions(pilot.join("policy.json"), fs::Permissions::from_mode(0o600)).unwrap();
    for (from, to) in [
        ("profile-synthetic-avatar-salt", "avatar-salt"),
        ("profile-tzdata.zi", "tzdata.zi"),
        ("profile-lowercase.json", "lowercase.json"),
        ("staticfiles.json", "staticfiles.json"),
    ] {
        fs::copy(root.join(from), pilot.join(to)).unwrap();
        fs::set_permissions(pilot.join(to), fs::Permissions::from_mode(0o600)).unwrap();
    }
    std::os::unix::fs::symlink(root.join("avatar-static"), pilot.join("static")).unwrap();
    let profile = ProfileReadRehearsal {
        system_bot_emails: bot_emails.clone(),
        welcome_email: transport.welcome,
        notification_email: transport.notification,
        gateway_email: transport.gateway,
        gravatar_enabled: transport.gravatar,
        gravatar_overrides: transport.gravatar_overrides,
        default_avatar_uri: transport.default_avatar_uri,
        storage_salt: salt,
        public_upload_root: None,
        lowercase: AvatarEmailLowercase::load(&root.join("profile-lowercase.json")).unwrap(),
        aliases: TimezoneAliases::parse(
            &fs::read_to_string(root.join("profile-tzdata.zi")).unwrap(),
        )
        .unwrap(),
        assets: ProfileStaticAssets::load(
            &root.join("staticfiles.json"),
            &root.join("avatar-static"),
            &transport.static_url,
        )
        .unwrap(),
    };
    let rate_limit_url = (env::var_os("ZULIP_OWN_PROFILE_TEST_REDIS").is_some()).then(|| {
        let path = root.join("profile-redis.sock");
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.file_type().is_socket());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        assert_eq!(metadata.uid(), fs::metadata(root).unwrap().uid());
        assert!(
            path.to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/-._".contains(c))
        );
        format!("redis+unix://{}", path.display())
    });
    let config = |profile| UserReadConfig {
        database: &dsn,
        native_events_secret: None,
        ldap_policy: None,
        native_missed_email: false,
        native_web_package: None,
        native_signup: false,
        external_host: &transport.external_host,
        emoji_url_base: None,
        own_profile_rehearsal: profile,
        peer_profile_rehearsal: None,
        peer_email_rehearsal: None,
        directory_rehearsal: None,
        channel_icon_rehearsal: None,
        presence_rehearsal: None,
        realm_presence_rehearsal: None,
        own_subscription_threshold: None,
        own_subscription_write_limit: None,
        user_group_read_pilot: false,
        user_group_detail_read_pilot: false,
        user_group_membership_read_pilot: false,
        channel_id_read_pilot: false,
        channel_email: None,
        user_status_read_pilot: false,
        user_status_writes: false,
        user_status_emoji: None,
        presence_writes: None,
        subscription_status_read_pilot: false,
        subscription_writes: false,
        subscribed_channels_read_pilot: false,
        channel_members_read_pilot: false,
        channel_details_read_pilot: false,
        channel_list_read_pilot: false,
        read_receipts_read_pilot: false,
        message_flag_writes: false,
        message_read_mobile_shards: None,
        message_history_read_pilot: false,
        message_read_one: false,
        message_content_writes: false,
        message_delete_mobile_shards: None,
        message_narrow_matches: false,
        message_fetch_read: false,
        message_summary: None,
        self_hosted_billing_without_bouncer: false,
        self_hosted_billing_redirect_without_2fa: false,
        bot_read_pilot: false,
        export_consents_read_pilot: false,
        local_export_origins: Default::default(),
        realm_export_queue: None,
        local_export_delete_root: None,
        attachment_delete_config: None,
        attachment_upload: None,
        realm_domain_writes: false,
        realm_user_default_writes: false,
        device_writes: false,
        local_push_token_writes: false,
        push_test_policy: None,
        push_e2ee_test_policy: None,
        api_jwt_policy: None,
        password_api_key_policy: None,
        dev_api_key_policy: None,
        user_create_policy: None,
        bot_create_policy: None,
        push_registration_mobile_shards: None,
        group_metadata_writes: false,
        group_subgroups_writes: false,
        group_deactivate_writes: false,
        group_create_writes: false,
        channel_create_writes: false,
        channel_mutation_writes: false,
        attachment_urls: false,
        thumbnail_readiness: None,
        group_membership_writes: false,
        realm_playground_writes: false,
        channel_folder_writes: false,
        profile_field_writes: false,
        profile_data_writes: false,
        typing_channel_limit: None,
        linkifier_cache_manifest: None,
        realm_emoji_upload: None,
        realm_emoji_cache_manifest: None,
        user_settings_cache_manifest: None,
        api_key_cache_manifest: None,
        muted_user_cache_manifest: None,
        message_interaction_cache_manifest: None,
        default_channels_writes: false,
        realm_asset_policy: None,
        bigbluebutton_links: false,
        video_call_policy: None,
        oauth_video_call_policy: None,
        event_register_policy: None,
        realm_deactivate_policy: None,
        onboarding_write_policy: None,
        user_deactivation_cache_manifest: None,
        user_deactivation_session_cache_prefix: None,
        user_reactivation_cache_manifest: None,
        bot_settings_cache_manifest: None,
        realm_settings_cache_manifest: None,
        realm_asset_upload: None,
        realm_asset_cache_manifest: None,
        user_name_cache_manifest: None,
        avatar_upload: None,
        channel_icon_upload: None,
        avatar_upload_cache_manifest: None,
        avatar_reset_cache_manifest: None,
        avatar_changes_disabled: false,
        invite_resend_policy: None,
        invitation_policy: None,
        invitation_writes: false,
        multiuse_invite_default_minutes: None,
        channel_topics_lowercase_file: None,
        rate_limit: rate_limit_url.as_deref().map(|url| RateLimitConfig {
            url,
            key_prefix: "fixture-own-profile:",
            rules: "[[60,30]]",
            client_ip_source: ClientIpSource::Unspecified,
            debug_rate_limiting: false,
        }),
        activity: None,
        alert_word_cache_manifest: None,
        alert_word_lowercase_file: None,
        alert_word_posts: false,
        draft_deletes: false,
        draft_writes: None,
        dm_pin_writes: false,
        user_topic_writes: false,
        reminder_deletes: false,
        scheduled_message_deletes: false,
        scheduled_message_reschedules: false,
        scheduled_writes: None,
        bot_storage_deletes: false,
        bot_storage_size_limit: None,
        navigation_view_posts: false,
        navigation_view_details: false,
        web_post_scheme: None,
        saved_snippet_max_content_length: None,
        session: Some(SessionConfig {
            secret_file: &sign_path,
            backends: &backends,
            cookie_name: &transport.session_cookie,
            csrf_cookie_name: &transport.csrf_cookie,
        }),
    };
    let enabled = router_with_user_reads(std::path::Path::new("../locale"), config(Some(profile)))
        .await
        .unwrap();
    let disabled = router_with_user_reads(std::path::Path::new("../locale"), config(None))
        .await
        .unwrap();
    let a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let active = a.local_addr().unwrap();
    let inactive = b.local_addr().unwrap();
    let servers = [
        tokio::spawn(async move { axum::serve(a, enabled).await.unwrap() }),
        tokio::spawn(async move { axum::serve(b, disabled).await.unwrap() }),
    ];
    let binary_env = [
        ("ZULIP_RUST_DATABASE_URL", dsn),
        ("ZULIP_RUST_EXTERNAL_HOST", transport.external_host.clone()),
        ("ZULIP_RUST_DJANGO_AUTH_BACKENDS", backends),
        (
            "ZULIP_RUST_DJANGO_SECRET_KEY_FILE",
            sign_path.to_str().unwrap().into(),
        ),
        (
            "ZULIP_RUST_SESSION_COOKIE_NAME",
            transport.session_cookie.clone(),
        ),
        ("ZULIP_RUST_CSRF_COOKIE_NAME", transport.csrf_cookie.clone()),
        ("ZULIP_LOCALE_DIR", "../locale".into()),
    ];
    let verify_rate_limit = rate_limit_url.is_some();
    tokio::task::spawn_blocking(move || {
        assert_eq!(transport.cases.len(), 11);
        for case in &transport.cases {
            let (status, body, get_headers) = tcp_read(active, case, "GET", &case.host, true);
            assert_eq!(status, 200, "{}", case.route);
            assert_eq!(body.as_bytes(), case.body.as_bytes(), "{}", case.route);
            let (head, empty, head_headers) = tcp_read(active, case, "HEAD", &case.host, true);
            assert_eq!(head, case.head_status, "{}", case.route);
            assert!(empty.is_empty());
            for (method, actual, expected) in [
                ("GET", get_headers, &case.get_headers),
                ("HEAD", head_headers, &case.head_headers),
            ] {
                for (key, value) in expected {
                    let actual_value = actual.get(key).map(String::as_str);
                    if key == "vary" || key == "cache-control" {
                        assert_eq!(
                            header_values(actual_value),
                            header_values(value.as_deref()),
                            "{method} {} {key}",
                            case.route
                        );
                    } else {
                        assert_eq!(
                            actual_value,
                            value.as_deref(),
                            "{method} {} {key}",
                            case.route
                        );
                    }
                }
            }
            let (foreign, foreign_body, _) =
                tcp_read(active, case, "GET", &case.foreign_host, true);
            assert_eq!(
                foreign, case.foreign_status,
                "foreign {} status",
                case.route
            );
            assert_ne!(foreign, 200);
            assert!(!foreign_body.contains("delivery_email"));
            assert_eq!(tcp_read(inactive, case, "GET", &case.host, true).0, 404);
            assert!(matches!(
                tcp_read(active, case, "GET", &case.host, false).0,
                302 | 401
            ));
            assert_ne!(
                tcp_read(active, case, "GET", "unrelated.invalid", true).0,
                200
            );
            assert_eq!(tcp_read(active, case, "DELETE", &case.host, false).0, 405);
        }
        if verify_rate_limit {
            let redis = rate_limit_url.as_ref().unwrap();
            let command = || {
                let mut cmd = Command::new(env!("CARGO_BIN_EXE_zulip-http"));
                cmd.env_clear().envs(binary_env.iter().map(|(key, value)| (*key, value)))
                    .env("ZULIP_RUST_REDIS_URL", redis)
                    .env("ZULIP_RUST_RATE_LIMIT_RULES", "[[60,30]]")
                    .env("ZULIP_RUST_REDIS_KEY_PREFIX", "fixture-own-profile-binary:")
                    .arg("127.0.0.1:0");
                cmd
            };
            let (mut off, off_addr) = start_profile_binary(command());
            for case in &transport.cases {
                assert_eq!(tcp_read(off_addr, case, "GET", &case.host, true).0, 404);
            }
            off.0.kill().unwrap();
            assert!(off.0.wait().is_ok());
            let mut bad = command();
            bad.env("ZULIP_RUST_OWN_PROFILE_PILOT_DIR", pilot.join("missing"));
            let rejected = bad.output().unwrap();
            assert!(!rejected.status.success());
            assert!(String::from_utf8_lossy(&rejected.stderr)
                .contains("Own-profile pilot bundle could not be loaded"));
            fs::set_permissions(pilot.join("avatar-salt"), fs::Permissions::from_mode(0o640)).unwrap();
            let mut permissive = command();
            permissive.env("ZULIP_RUST_OWN_PROFILE_PILOT_DIR", &pilot);
            let rejected = permissive.output().unwrap();
            assert!(!rejected.status.success());
            assert!(String::from_utf8_lossy(&rejected.stderr)
                .contains("Own-profile pilot bundle could not be loaded"));
            fs::set_permissions(pilot.join("avatar-salt"), fs::Permissions::from_mode(0o600)).unwrap();
            let mut on = command();
            on.env("ZULIP_RUST_OWN_PROFILE_PILOT_DIR", &pilot);
            let (_child, on_addr) = start_profile_binary(on);
            for case in &transport.cases {
                let (status, body, _) = tcp_read(on_addr, case, "GET", &case.host, true);
                assert_eq!(status, 200);
                assert_eq!(body.as_bytes(), case.body.as_bytes());
                let (head, empty, _) = tcp_read(on_addr, case, "HEAD", &case.host, true);
                assert_eq!(head, case.head_status);
                assert!(empty.is_empty());
            }
            eprintln!("Normal binary: 11 exact GETs, HEAD, default-off 404s and startup refusal for a missing bundle or group-readable salt.");
            let case = &transport.cases[0];
            let mut observed = false;
            for _ in 0..31 {
                let (status, body, headers) = tcp_read(active, case, "GET", &case.host, true);
                assert_eq!(headers.get("x-ratelimit-limit").map(String::as_str), Some("30"));
                if status == 429 {
                    let delay: f64 = headers["retry-after"].parse().unwrap();
                    assert!(delay > 0.0 && delay <= 60.0);
                    assert!(!body.contains("delivery_email"));
                    observed = true;
                    break;
                }
                assert_eq!(status, 200);
                assert_eq!(body.as_bytes(), case.body.as_bytes());
            }
            assert!(observed, "fixture rule did not return 429");
            eprintln!("Actual loopback TCP: shared fixture Redis limiter sends quota headers and a 429 with Retry-After, without profile data.");
        }
    })
    .await
    .unwrap();
    for server in servers {
        server.abort();
    }
    eprintln!(
        "Actual loopback TCP: 11 exact GETs, HEAD, disabled routes, core GET/HEAD headers, anonymous/wrong-host and foreign-organization rejection, no DELETE dispatch."
    );
}

struct FixtureProcess(Child);

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_profile_binary(mut command: Command) -> (FixtureProcess, SocketAddr) {
    let mut child = FixtureProcess(command.stderr(Stdio::piped()).spawn().unwrap());
    let mut stderr = BufReader::new(child.0.stderr.take().unwrap());
    let mut line = String::new();
    assert!(
        stderr.read_line(&mut line).unwrap() > 0,
        "private binary exited before binding"
    );
    let address = line
        .strip_prefix("Zulip HTTP listening on ")
        .expect("private binary startup failed")
        .trim()
        .parse()
        .unwrap();
    // Keep stderr attached without reading potentially sensitive request details.
    child.0.stderr = Some(stderr.into_inner());
    (child, address)
}

fn tcp_read(
    addr: SocketAddr,
    case: &HttpCase,
    method: &str,
    host: &str,
    auth: bool,
) -> (u16, String, BTreeMap<String, String>) {
    let mut stream = TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(5)).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    write!(stream, "{method} {}?ignored_example=1 HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: ZulipMobile/1.0\r\n", case.route).unwrap();
    if auth {
        for (name, value) in &case.transport {
            write!(stream, "{name}: {value}\r\n").unwrap();
        }
    }
    write!(stream, "\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (meta, data) = response.split_once("\r\n\r\n").unwrap();
    let status = meta.split_whitespace().nth(1).unwrap().parse().unwrap();
    let headers = meta
        .lines()
        .skip(1)
        .map(|line| {
            let (key, value) = line.split_once(':').unwrap();
            (key.to_ascii_lowercase(), value.trim().to_owned())
        })
        .collect();
    (status, data.to_owned(), headers)
}

fn header_values(value: Option<&str>) -> BTreeSet<String> {
    value
        .into_iter()
        .flat_map(|value| value.split(','))
        .map(|part| part.trim().to_ascii_lowercase())
        .collect()
}
