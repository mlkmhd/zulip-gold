use std::{error::Error, net::IpAddr, time::Duration};

use tokio_postgres::{Config, config::Host};
#[cfg(any(feature = "http", feature = "activity-worker"))]
use {
    std::io,
    tokio_postgres::{Client, NoTls},
};

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn local_config(dsn: &str, process: &str) -> Result<Config, Box<dyn Error>> {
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
        return Err(
            format!("{process} requires an explicit local PostgreSQL host or socket").into(),
        );
    }
    Ok(config)
}

#[cfg(any(feature = "http", feature = "activity-worker"))]
pub(crate) async fn open(config: &Config, read_only: bool) -> io::Result<Client> {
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
