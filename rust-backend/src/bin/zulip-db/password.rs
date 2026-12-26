use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use _zulip_backend::{account_identity::standard_email, password_verification::encode_current};
use rand::distr::{Alphanumeric, SampleString};

use super::{Result, run_sql, write_copy_line};

const SET_PASSWORD_SQL: &[u8] = include_bytes!("../../../sql/set_user_password.sql");

pub(super) fn set(
    database: &str,
    subdomain: &str,
    email: &str,
    password_file: &Path,
) -> Result<()> {
    if email.len() > 254 || !standard_email(email) {
        return Err("Expected a valid delivery email address".into());
    }
    if subdomain.len() > 40 || subdomain.chars().any(char::is_control) {
        return Err("Expected a valid organization subdomain".into());
    }
    let password_hash = hash_from_file(password_file)?;
    let mut copy = Vec::new();
    copy.write_all(
        b"\\set VERBOSITY terse
CREATE TEMP TABLE zulip_password_input (name text PRIMARY KEY, value text NOT NULL) ON COMMIT DROP;
COPY pg_temp.zulip_password_input FROM STDIN;
",
    )?;
    write_copy_line(&mut copy, "subdomain", subdomain)?;
    write_copy_line(&mut copy, "email", email)?;
    write_copy_line(&mut copy, "password_hash", &password_hash)?;
    copy.write_all(b"\\.\n")?;
    run_sql(database, &[&copy, SET_PASSWORD_SQL])
}

pub(super) fn hash_from_file(path: &Path) -> Result<String> {
    let mut password = String::new();
    let read = if path == Path::new("-") {
        io::stdin()
            .lock()
            .take(4097)
            .read_to_string(&mut password)?
    } else {
        File::open(path)?.take(4097).read_to_string(&mut password)?
    };
    let password = password.trim();
    if read > 4096 || !(8..=100).contains(&password.chars().count()) {
        return Err("Expected a password of 8 to 100 characters".into());
    }
    let salt = Alphanumeric.sample_string(&mut rand::rng(), 22);
    encode_current(password, salt.as_bytes()).ok_or_else(|| "Could not encode password".into())
}
