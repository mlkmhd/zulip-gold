use hmac::{Hmac, KeyInit, Mac};
use pyo3::{exceptions::PyOSError, prelude::*, types::PyDict};
use rand::{
    RngExt, SeedableRng,
    rngs::{StdRng, SysRng},
};
use sha2::{Digest, Sha256};

const MAX_NUMBER: u32 = 500_000;

struct Challenge {
    challenge: String,
    salt: String,
    signature: String,
}

impl Challenge {
    fn new(secret: &[u8], expires: i64, nonce: [u8; 12], number: u32) -> Self {
        let salt = format!("{}?expires={expires}&", lower_hex(&nonce));
        let challenge = lower_hex(&Sha256::digest(format!("{salt}{number}")));
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("HMAC supports any key length");
        mac.update(challenge.as_bytes());
        let signature = lower_hex(&mac.finalize().into_bytes());
        Self {
            challenge,
            salt,
            signature,
        }
    }
}

fn lower_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut output, "{byte:02x}").expect("writing to a String is infallible");
    }
    output
}

#[pyfunction]
pub(crate) fn create_antispam_challenge<'py>(
    py: Python<'py>,
    secret: &[u8],
    expires: i64,
) -> PyResult<Bound<'py, PyDict>> {
    // Django workers may fork after importing the extension.
    let mut random =
        StdRng::try_from_rng(&mut SysRng).map_err(|error| PyOSError::new_err(error.to_string()))?;
    let nonce = random.random();
    let number = random.random_range(0..=MAX_NUMBER);
    let challenge = Challenge::new(secret, expires, nonce, number);
    let data = PyDict::new(py);
    data.set_item("algorithm", "SHA-256")?;
    data.set_item("challenge", challenge.challenge)?;
    data.set_item("maxNumber", MAX_NUMBER)?;
    data.set_item("salt", challenge.salt)?;
    data.set_item("signature", challenge.signature)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_altcha_v1_challenge_encoding() {
        // Generated with ALTCHA 2.3.0 using explicit salt, number and expiration.
        let challenge = Challenge::new(
            "آزمایش".as_bytes(),
            1_800_000_000,
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            MAX_NUMBER,
        );
        assert_eq!(
            challenge.salt,
            "000102030405060708090a0b?expires=1800000000&"
        );
        assert_eq!(
            challenge.challenge,
            "353ce1159c5c4929cb49070e0523b2365ec57ebe942d2eefeddf890f46f1fa21"
        );
        assert_eq!(
            challenge.signature,
            "786477ebffb39312d851357ced55334c654f040b173fff09e94934ac0c4d5023"
        );
    }
}
