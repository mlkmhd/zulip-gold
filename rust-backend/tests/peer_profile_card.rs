#![cfg(all(feature = "http", target_os = "linux"))]

use _zulip_backend::http::peer_profile_card::{ProfileCard, success_body};
use serde::Deserialize;
use serde_json::Value;
use std::{env, fs, os::unix::fs::PermissionsExt, path::PathBuf};

#[derive(Deserialize)]
struct Case {
    label: String,
    facts: ProfileCard,
    expected: Value,
}

#[test]
#[ignore = "requires a disposable Django profile fixture"]
fn peer_cards_match_django() {
    let root = PathBuf::from(env::var_os("ZULGOLD_FIXTURE_ROOT").unwrap())
        .canonicalize()
        .unwrap();
    let tmp = env::temp_dir().canonicalize().unwrap();
    assert!(root.starts_with(&tmp) && root != tmp);
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let cases: Vec<Case> =
        serde_json::from_reader(fs::File::open(root.join("peer-profile-card.json")).unwrap())
            .unwrap();
    assert_eq!(cases.len(), 8);
    for Case {
        label,
        facts,
        expected,
    } in cases
    {
        let wire = success_body(&facts).unwrap();
        assert_eq!(wire.last(), Some(&b'\n'));
        let actual: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(actual, expected, "{label}");
        assert!(actual["user"].get("max_message_id").is_none());
    }
    eprintln!("8 authorized peer card projections match actual synthetic Django HTTP responses.");
}
