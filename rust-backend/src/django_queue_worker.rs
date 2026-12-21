use std::{error::Error, future::Future, process::Stdio, time::Duration};

use serde_json::{Map, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::timeout,
};

use crate::queue_worker;

const MAX_FRAME_SIZE: u32 = 64 * 1024 * 1024;

pub(crate) struct ProcessorConfig {
    pub protocol: &'static [u8; 4],
    pub startup_timeout: Duration,
    pub job_timeout: Option<Duration>,
    pub shutdown_timeout: Duration,
    pub verify_queue: bool,
}

impl ProcessorConfig {
    pub(crate) fn new(protocol: &'static [u8; 4]) -> Self {
        Self {
            protocol,
            startup_timeout: Duration::from_secs(20),
            job_timeout: Some(Duration::from_secs(40)),
            shutdown_timeout: Duration::from_secs(5),
            verify_queue: false,
        }
    }
}

struct JobProcessor {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
}

pub async fn run_queue(
    broker: &str,
    queue: &str,
    command: Command,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Box<dyn Error>> {
    let job_timeout = match queue {
        "deferred_work" | "deferred_work_high_latency" => None,
        "email_mirror" => Some(Duration::from_secs(15)),
        "digest_emails" | "embed_links" | "embedded_bots" | "thumbnail" => {
            Some(Duration::from_secs(40))
        }
        _ => return Err(format!("Unsupported queue: {queue}").into()),
    };
    run(
        broker,
        queue,
        command,
        shutdown,
        ProcessorConfig {
            job_timeout,
            verify_queue: true,
            ..ProcessorConfig::new(b"ZDJ1")
        },
    )
    .await
}

impl JobProcessor {
    async fn start(
        mut command: Command,
        queue: &str,
        config: &ProcessorConfig,
    ) -> Result<Self, Box<dyn Error>> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .env_remove("ZULIP_RUST_AMQP_URL")
            .kill_on_drop(true)
            .spawn()?;
        let input = child.stdin.take().expect("piped job input");
        let mut output = child.stdout.take().expect("piped job output");
        let handshake = async {
            let mut protocol = [0; 4];
            output.read_exact(&mut protocol).await.map_err(|error| {
                format!("Could not read the Django job processor handshake: {error}")
            })?;
            if &protocol != config.protocol {
                return Err("Invalid Django job processor handshake".into());
            }
            if config.verify_queue {
                let length = usize::from(output.read_u8().await?);
                let mut queue_name = vec![0; length];
                output.read_exact(&mut queue_name).await?;
                if queue_name != queue.as_bytes() {
                    return Err("Django job processor is configured for a different queue".into());
                }
            }
            Ok::<_, Box<dyn Error>>(())
        };
        timeout(config.startup_timeout, handshake)
            .await
            .map_err(|_| "Django job processor did not start in time")??;
        Ok(Self {
            child,
            input,
            output,
        })
    }

    async fn process(&mut self, job: &[u8]) -> Result<Vec<String>, Box<dyn Error>> {
        let frame_size = u32::try_from(job.len())?;
        if frame_size == 0 || frame_size > MAX_FRAME_SIZE {
            return Err("Invalid job frame size".into());
        }
        self.input.write_u32(frame_size).await?;
        self.input.write_all(job).await?;
        self.input.flush().await?;
        let reply_size =
            self.output.read_u32().await.map_err(|error| {
                format!("Could not read the Django job processor reply: {error}")
            })?;
        if reply_size == 0 || reply_size > MAX_FRAME_SIZE {
            return Err("Invalid Django job processor retry frame size".into());
        }
        let mut reply = vec![0; reply_size as usize];
        self.output.read_exact(&mut reply).await?;
        let retries: Vec<String> = serde_json::from_slice(&reply)
            .map_err(|_| "Invalid Django job processor retry list")?;
        if retries
            .iter()
            .any(|retry| serde_json::from_str::<Map<String, Value>>(retry).is_err())
        {
            return Err("Invalid Django job processor retry payload".into());
        }
        Ok(retries)
    }

    async fn finish(mut self, shutdown_timeout: Duration) -> Result<(), Box<dyn Error>> {
        self.input.shutdown().await?;
        // A pipe remains open until its writer is dropped.
        drop(self.input);
        let status = timeout(shutdown_timeout, self.child.wait()).await??;
        if !status.success() {
            return Err("Django job processor exited unsuccessfully".into());
        }
        Ok(())
    }
}

pub(crate) async fn run(
    broker: &str,
    queue: &str,
    command: Command,
    shutdown: impl Future<Output = ()>,
    config: ProcessorConfig,
) -> Result<(), Box<dyn Error>> {
    let mut processor = JobProcessor::start(command, queue, &config).await?;
    queue_worker::consume_with_retries(broker, queue, shutdown, false, async |deliveries| {
        let delivery = processor.process(&deliveries[0].data);
        if let Some(deadline) = config.job_timeout {
            timeout(deadline, delivery)
                .await
                .map_err(|_| "Django job processor did not reply in time")?
        } else {
            delivery.await
        }
    })
    .await?;
    processor.finish(config.shutdown_timeout).await
}
