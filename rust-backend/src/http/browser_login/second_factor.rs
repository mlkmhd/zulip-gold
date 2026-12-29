//! Verify the existing Zulip authentication devices during native browser login.

use std::{error::Error, time::SystemTime};

use ctutils::CtEq;
use ring::hmac;
use tokio_postgres::{Row, Transaction};

type VerificationError = Box<dyn Error + Send + Sync>;

pub(super) enum Verification {
    NotEnrolled,
    Verified(String),
    Required,
    Invalid,
    Unavailable,
}

pub(super) const TOTP_THROTTLED: &str = "
    coalesce(clock_timestamp() < throttling_failure_timestamp
        + make_interval(secs=>power(2, least(throttling_failure_count - 1, 20))), false) AS throttled";

pub(super) async fn verify(
    tx: &Transaction<'_>,
    user: i32,
    token: Option<&str>,
) -> Result<Verification, VerificationError> {
    let totp = tx
        .query_opt(
            &format!(
                "SELECT id,key,step,t0,digits,tolerance,drift,last_t,{TOTP_THROTTLED}
         FROM zulip.otp_totp_totpdevice WHERE user_id=$1 AND confirmed AND name='default'
         ORDER BY id LIMIT 1 FOR UPDATE"
            ),
            &[&user],
        )
        .await?;
    let backup = tx
        .query_opt(
            &format!(
                "SELECT id,{TOTP_THROTTLED} FROM zulip.otp_static_staticdevice
         WHERE user_id=$1 AND confirmed ORDER BY id LIMIT 1 FOR UPDATE"
            ),
            &[&user],
        )
        .await?;
    if totp.is_none() && backup.is_none() {
        let phone: bool = tx.query_one(
            "SELECT EXISTS (SELECT FROM zulip.two_factor_phonedevice WHERE user_id=$1 AND confirmed)",
            &[&user],
        ).await?.try_get(0)?;
        return Ok(if phone {
            Verification::Unavailable
        } else {
            Verification::NotEnrolled
        });
    }
    let Some(token) = token.filter(|token| !token.is_empty() && token.len() <= 16) else {
        return Ok(Verification::Required);
    };

    let mut failed_totp = None;
    if let Some(device) = totp
        && !device.try_get::<_, bool>("throttled")?
    {
        let id: i32 = device.try_get("id")?;
        if let Some((counter, drift)) = verify_device(&device, token)? {
            tx.execute(
                "UPDATE zulip.otp_totp_totpdevice
                 SET last_t=$2,drift=$3,last_used_at=statement_timestamp(),
                     throttling_failure_count=0,throttling_failure_timestamp=NULL WHERE id=$1",
                &[&id, &counter, &drift],
            )
            .await?;
            return Ok(Verification::Verified(format!("otp_totp.totpdevice/{id}")));
        }
        failed_totp = Some(id);
    }
    if let Some(device) = backup
        && !device.try_get::<_, bool>("throttled")?
    {
        let id: i32 = device.try_get(0)?;
        let deleted = tx
            .query_opt(
                "DELETE FROM zulip.otp_static_statictoken
             WHERE id=(SELECT id FROM zulip.otp_static_statictoken
                       WHERE device_id=$1 AND token=$2 ORDER BY id LIMIT 1)
             RETURNING id",
                &[&id, &token],
            )
            .await?;
        if deleted.is_some() {
            tx.execute(
                "UPDATE zulip.otp_static_staticdevice
                 SET last_used_at=statement_timestamp(),throttling_failure_count=0,
                     throttling_failure_timestamp=NULL WHERE id=$1",
                &[&id],
            )
            .await?;
            return Ok(Verification::Verified(format!(
                "otp_static.staticdevice/{id}"
            )));
        }
        tx.execute(
            "UPDATE zulip.otp_static_staticdevice SET
             throttling_failure_count=least(throttling_failure_count, 20)+1,
             throttling_failure_timestamp=statement_timestamp() WHERE id=$1",
            &[&id],
        )
        .await?;
    }
    if let Some(id) = failed_totp {
        tx.execute(
            "UPDATE zulip.otp_totp_totpdevice SET
             throttling_failure_count=least(throttling_failure_count, 20)+1,
             throttling_failure_timestamp=statement_timestamp() WHERE id=$1",
            &[&id],
        )
        .await?;
    }
    Ok(Verification::Invalid)
}

pub(super) fn verify_device(
    device: &Row,
    token: &str,
) -> Result<Option<(i64, i16)>, VerificationError> {
    let secret: &str = device.try_get("key")?;
    let step: i16 = device.try_get("step")?;
    let t0: i64 = device.try_get("t0")?;
    let digits: i16 = device.try_get("digits")?;
    let tolerance: i16 = device.try_get("tolerance")?;
    let drift: i16 = device.try_get("drift")?;
    let last: i64 = device.try_get("last_t")?;
    let time = i64::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_secs(),
    )?;
    let Some(since) = time.checked_sub(t0).filter(|since| *since >= 0 && step > 0) else {
        return Ok(None);
    };
    let Some(secret) = decode_key(secret) else {
        return Ok(None);
    };
    if !matches!(digits, 6 | 8)
        || token.len() != digits as usize
        || !token.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Ok(None);
    }
    let counter = since / i64::from(step);
    let width = digits as usize;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &secret);
    for offset in -i64::from(tolerance)..=i64::from(tolerance) {
        let drift = i64::from(drift) + offset;
        let Some(candidate) = counter
            .checked_add(drift)
            .filter(|candidate| *candidate >= 0 && *candidate > last)
        else {
            continue;
        };
        let expected = format!("{:0width$}", hotp(&key, candidate as u64, digits as u32));
        if bool::from(expected.as_bytes().ct_eq(token.as_bytes())) {
            return Ok(Some((candidate, i16::try_from(drift)?)));
        }
    }
    Ok(None)
}

fn decode_key(key: &str) -> Option<Vec<u8>> {
    if key.is_empty() || !key.is_ascii() {
        return None;
    }
    let (pairs, remainder) = key.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect()
}

// RFC 4226 specifies dynamic truncation and the decimal output width.
fn hotp(key: &hmac::Key, counter: u64, digits: u32) -> u32 {
    let tag = hmac::sign(key, &counter.to_be_bytes());
    let tag = tag.as_ref();
    let offset = usize::from(tag[tag.len() - 1] & 0x0f);
    let bytes = tag[offset..offset + 4]
        .try_into()
        .expect("a SHA-1 HMAC has twenty bytes");
    (u32::from_be_bytes(bytes) & 0x7fff_ffff) % 10u32.pow(digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_standard_totp_reference_vectors() {
        let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, b"12345678901234567890");
        for (time, expected) in [
            (59, 94287082),
            (1111111109, 7081804),
            (1111111111, 14050471),
            (1234567890, 89005924),
            (2000000000, 69279037),
            (20000000000, 65353130),
        ] {
            assert_eq!(hotp(&key, time / 30, 8), expected);
        }
    }
}
