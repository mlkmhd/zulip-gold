use std::{error::Error, fmt::Write as _, io, net::IpAddr, sync::Arc, time::Duration};

use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use tokio_postgres::{Client, Config, NoTls, config::Host};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MESSAGE_SNAPSHOT_CONNECTIONS: usize = 4;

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
    snapshots: [Mutex<Option<Client>>; MESSAGE_SNAPSHOT_CONNECTIONS],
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
            snapshots: std::array::from_fn(|_| Mutex::new(None)),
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
        self.lock_connection(&self.writer, false).await
    }

    pub(super) async fn snapshot_reader(
        &self,
        user: i32,
    ) -> io::Result<MappedMutexGuard<'_, Client>> {
        let index = user as usize % self.snapshots.len();
        self.lock_connection(&self.snapshots[index], true).await
    }

    async fn lock_connection<'a>(
        &'a self,
        slot: &'a Mutex<Option<Client>>,
        read_only: bool,
    ) -> io::Result<MappedMutexGuard<'a, Client>> {
        // A transaction owns its connection until commit or rollback.
        let mut connection = tokio::time::timeout(CONNECT_TIMEOUT, slot.lock()).await?;
        if connection.as_ref().is_none_or(Client::is_closed) {
            *connection = Some(Self::open(&self.config, read_only).await?);
        }
        Ok(MutexGuard::map(connection, |client| {
            client.as_mut().expect("connection was initialized")
        }))
    }

    // A transaction on this connection does not hold the shared writer.
    pub(super) async fn independent_client(&self) -> io::Result<Client> {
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
