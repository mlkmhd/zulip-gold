use std::{error::Error, fmt::Write as _, io, sync::Arc};

use tokio::sync::{MappedMutexGuard, Mutex, MutexGuard};
use tokio_postgres::{Client, Config};

use crate::postgres_connection::{CONNECT_TIMEOUT, local_config, open};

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
        let config = local_config(dsn, "zulip-http")?;
        let client = open(&config, read_only).await?;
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
            *client = Arc::new(open(&self.config, self.read_only).await?);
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
            *connection = Some(open(&self.config, read_only).await?);
        }
        Ok(MutexGuard::map(connection, |client| {
            client.as_mut().expect("connection was initialized")
        }))
    }

    // A transaction on this connection does not hold the shared writer.
    pub(super) async fn independent_client(&self) -> io::Result<Client> {
        open(&self.config, self.read_only).await
    }
}
