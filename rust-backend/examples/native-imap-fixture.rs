use std::{collections::BTreeMap, env, error::Error, fs, path::Path};

use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

type FixtureError = Box<dyn Error + Send + Sync>;

struct Message {
    content: Vec<u8>,
    deleted: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), FixtureError> {
    let mut args = env::args().skip(1);
    let bind = args.next().ok_or("Expected the fixture listen address")?;
    let directory = args.next().ok_or("Expected the fixture directory")?;
    if args.next().is_some() {
        return Err("Unexpected fixture argument".into());
    }
    let directory = Path::new(&directory);
    let certificate = fs::read(directory.join("cert.pem"))?;
    let key = fs::read(directory.join("key.pem"))?;
    let identity = native_tls::Identity::from_pkcs8(&certificate, &key)?;
    let tls = tokio_native_tls::TlsAcceptor::from(native_tls::TlsAcceptor::new(identity)?);
    let mut messages = BTreeMap::from([
        (
            41,
            Message {
                content: fs::read(directory.join("delivered.eml"))?,
                deleted: false,
            },
        ),
        (
            42,
            Message {
                content: fs::read(directory.join("invalid.eml"))?,
                deleted: false,
            },
        ),
    ]);
    let listener = TcpListener::bind(bind).await?;
    loop {
        let (client, _) = listener.accept().await?;
        if let Err(error) = run(client, &tls, &mut messages).await {
            eprintln!("IMAP fixture connection ended: {error}");
        }
    }
}

async fn run(
    socket: TcpStream,
    tls: &tokio_native_tls::TlsAcceptor,
    messages: &mut BTreeMap<u32, Message>,
) -> Result<(), FixtureError> {
    let mut stream = BufReader::new(tls.accept(socket).await?);
    stream
        .get_mut()
        .write_all(b"* OK IMAP4rev1 fixture ready\r\n")
        .await?;
    let mut line = String::new();
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        let Some((tag, command)) = line.trim_end().split_once(' ') else {
            return Err("Invalid IMAP fixture command".into());
        };
        let reply = match command {
            "CAPABILITY" => "* CAPABILITY IMAP4rev1 UIDPLUS\r\n".to_owned(),
            command if command.starts_with("LOGIN ") => {
                if command != "LOGIN \"fixture\" \"fixture-secret\"" {
                    stream
                        .get_mut()
                        .write_all(format!("{tag} NO Unknown mailbox user\r\n").as_bytes())
                        .await?;
                    continue;
                }
                String::new()
            }
            command if command.starts_with("SELECT ") => {
                format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY 3741] UID validity\r\n* OK [UIDNEXT 43] Next UID\r\n",
                    messages.len()
                )
            }
            command if command.starts_with("UID SEARCH ") => {
                let ids = messages
                    .iter()
                    .filter(|(_, message)| !message.deleted)
                    .map(|(id, _)| id.to_string())
                    .collect::<Vec<_>>();
                format!("* SEARCH {}\r\n", ids.join(" "))
            }
            command if command.starts_with("UID FETCH ") => {
                let id = uid(command)?;
                let message = messages.get(&id).ok_or("Unknown message UID")?;
                let size = message.content.len();
                stream
                    .get_mut()
                    .write_all(
                        format!("* 1 FETCH (UID {id} RFC822.SIZE {size} BODY[]<0> {{{size}}}\r\n")
                            .as_bytes(),
                    )
                    .await?;
                stream.get_mut().write_all(&message.content).await?;
                ")\r\n".to_owned()
            }
            command if command.starts_with("UID STORE ") => {
                let id = uid(command)?;
                messages
                    .get_mut(&id)
                    .ok_or("Unknown message to store")?
                    .deleted = true;
                String::new()
            }
            command if command.starts_with("UID EXPUNGE ") => {
                let id = uid(command)?;
                if !messages.get(&id).is_some_and(|message| message.deleted) {
                    return Err("Message was not marked deleted".into());
                }
                messages.remove(&id);
                println!("Expunged fixture UID {id}");
                "* 1 EXPUNGE\r\n".to_owned()
            }
            "LOGOUT" => {
                stream
                    .get_mut()
                    .write_all(format!("* BYE Done\r\n{tag} OK Logout\r\n").as_bytes())
                    .await?;
                return Ok(());
            }
            _ => return Err("Unexpected IMAP fixture command".into()),
        };
        stream
            .get_mut()
            .write_all(format!("{reply}{tag} OK Success\r\n").as_bytes())
            .await?;
    }
}

fn uid(command: &str) -> Result<u32, FixtureError> {
    Ok(command
        .split_ascii_whitespace()
        .nth(2)
        .ok_or("Missing message UID")?
        .parse()?)
}
