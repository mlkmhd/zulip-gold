use std::{error::Error, fmt::Write as _, io, net::IpAddr, sync::Arc, time::Duration};

use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use tokio_postgres::{Client, Config, NoTls, config::Host};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

// Shared SQL uses the Python driver's positional placeholders.
pub(super) fn postgres_sql(query: &str) -> String {
    let mut parts = query.split("%s");
    let mut sql = parts.next().unwrap_or_default().to_owned();
    for (index, part) in parts.enumerate() {
        write!(sql, "${}{part}", index + 1).expect("writing to a String is infallible");
    }
    sql
}

pub(super) struct Database {
    config: Config,
    read_only: bool,
    client: Mutex<Arc<Client>>,
    writer: Mutex<Option<Client>>,
}

impl Database {
    pub(super) async fn connect(dsn: &str, read_only: bool) -> Result<Self, Box<dyn Error>> {
        let config: Config = dsn.parse()?;
        if config.get_hosts().is_empty()
            || config.get_hosts().iter().any(|host| match host {
                Host::Tcp(host) => {
                    host != "localhost" && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
                }
                #[cfg(unix)]
                Host::Unix(_) => false,
            })
            || config.get_hostaddrs().iter().any(|ip| !ip.is_loopback())
        {
            return Err("zulip-http requires an explicit local PostgreSQL host or socket".into());
        }
        let client = Self::open(&config, read_only).await?;
        Ok(Self {
            config,
            read_only,
            client: Mutex::new(Arc::new(client)),
            writer: Mutex::new(None),
        })
    }

    pub(super) async fn client(&self) -> io::Result<Arc<Client>> {
        let mut client = tokio::time::timeout(CONNECT_TIMEOUT, self.client.lock()).await?;
        if client.is_closed() {
            *client = Arc::new(Self::open(&self.config, self.read_only).await?);
        }
        Ok(Arc::clone(&client))
    }

    pub(super) async fn writer(&self) -> io::Result<MappedMutexGuard<'_, Client>> {
        debug_assert!(!self.read_only);
        // An open transaction must own its connection until commit or rollback.
        let mut writer = tokio::time::timeout(CONNECT_TIMEOUT, self.writer.lock()).await?;
        if writer.as_ref().is_none_or(Client::is_closed) {
            *writer = Some(Self::open(&self.config, false).await?);
        }
        Ok(MutexGuard::map(writer, |client| {
            client.as_mut().expect("writer connection was initialized")
        }))
    }

    // A bot owner notification on creation commits independently while
    // the scheduling transaction still owns the shared writer.
    pub(super) async fn independent_writer(&self) -> io::Result<Client> {
        Self::open(&self.config, self.read_only).await
    }

    async fn open(config: &Config, read_only: bool) -> io::Result<Client> {
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let (client, connection) = config.connect(NoTls).await?;
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    eprintln!("PostgreSQL connection failed: {error}");
                }
            });
            client.batch_execute("SET statement_timeout = '5s'").await?;
            if read_only {
                client
                    .batch_execute("SET default_transaction_read_only = on")
                    .await?;
            }
            Ok::<_, tokio_postgres::Error>(client)
        })
        .await?
        .map_err(io::Error::other)
    }
}
