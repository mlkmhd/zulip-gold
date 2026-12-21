use std::{env, error::Error, net::Ipv4Addr, num::NonZeroU16};

use _zulip_backend::event_http;
use tokio::net::TcpListener;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let port = env::var("ZULIP_RUST_EVENT_PORT")?.parse::<NonZeroU16>()?;
    let ports = env::var("ZULIP_RUST_EVENT_TORNADO_PORTS")?
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<_>, _>>()?;
    if ports.contains(&port) {
        return Err("The Rust event port must differ from the Tornado shard ports".into());
    }
    let secret = env::var("ZULIP_RUST_EVENT_TRANSPORT_SECRET")?;
    let router = event_http::router(&ports, &secret)?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port.get())).await?;

    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;

    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            #[cfg(unix)]
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
