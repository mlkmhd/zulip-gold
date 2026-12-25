use std::{io, net::SocketAddr, time::SystemTime};

use serde::Deserialize;

use crate::memcached;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::http) struct SessionCache {
    address: SocketAddr,
    key_prefix: String,
}

impl SessionCache {
    pub(in crate::http) fn validate(&self) -> io::Result<()> {
        if self.key_prefix.is_empty() {
            return Err(io::Error::other("Missing session cache key prefix"));
        }
        let probe = format!("{}{}", self.key_prefix, "0".repeat(32));
        memcached::contains_key(self.address, &probe).map(|_| ())
    }

    pub(super) async fn contains(&self, key: &str) -> io::Result<bool> {
        let address = self.address;
        let key = format!("{}{key}", self.key_prefix);
        tokio::task::spawn_blocking(move || memcached::contains_key(address, &key)).await?
    }

    pub(super) fn prepare(
        &self,
        key: &str,
        fields: [(&str, &str); 3],
        age: u32,
        expires: SystemTime,
    ) -> PreparedSessionCache {
        // Django's Memcached adapter uses a Unix timestamp above 30 days.
        let expiry = if age <= 2_592_000 {
            u64::from(age)
        } else {
            expires
                .duration_since(SystemTime::UNIX_EPOCH)
                .expect("session expires after epoch")
                .as_secs()
        };
        // Protocol 2 pickle of a dictionary containing only three string pairs.
        let mut data = vec![0x80, 2, b'}', b'('];
        for (name, value) in fields {
            for text in [name, value] {
                data.push(b'X'); // BINUNICODE
                let len = u32::try_from(text.len()).expect("authentication fields fit in u32");
                data.extend_from_slice(&len.to_le_bytes());
                data.extend_from_slice(text.as_bytes());
            }
        }
        data.extend_from_slice(b"u."); // SETITEMS, STOP
        PreparedSessionCache {
            address: self.address,
            key: format!("{}{key}", self.key_prefix),
            expiry,
            data,
        }
    }
}

pub(super) struct PreparedSessionCache {
    address: SocketAddr,
    key: String,
    expiry: u64,
    data: Vec<u8>,
}

impl PreparedSessionCache {
    pub(super) async fn store(self) -> io::Result<()> {
        let expiry = u32::try_from(self.expiry).map_err(io::Error::other)?;
        tokio::task::spawn_blocking(move || {
            memcached::set_pickled_object(self.address, &self.key, expiry, &self.data)
        })
        .await?
    }
}
