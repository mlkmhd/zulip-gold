use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn smtp(mut socket: TcpStream) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(socket.try_clone()?);
    socket.write_all(b"220 Mail fixture\r\n")?;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let verb = line
            .split(|byte| byte.is_ascii_whitespace())
            .next()
            .unwrap();
        let reply: &[u8] = match verb {
            b"EHLO" | b"HELO" | b"MAIL" | b"RCPT" => b"250 OK\r\n",
            b"DATA" => {
                socket.write_all(b"354 Send data\r\n")?;
                let mut mime = Vec::new();
                loop {
                    line.clear();
                    if reader.read_until(b'\n', &mut line)? == 0 {
                        return Ok(());
                    }
                    if line == b".\r\n" {
                        break;
                    }
                    if line.starts_with(b"..") {
                        line.remove(0);
                    }
                    mime.extend_from_slice(&line);
                }
                std::io::stdout().write_all(&mime)?;
                std::io::stdout().flush()?;
                b"250 Accepted\r\n"
            }
            b"QUIT" => {
                socket.write_all(b"221 Bye\r\n")?;
                return Ok(());
            }
            _ => b"502 Unsupported command\r\n",
        };
        socket.write_all(reply)?;
    }
}

fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind("0.0.0.0:19091")?;
    for socket in listener.incoming() {
        if let Err(error) = socket.and_then(smtp) {
            eprintln!("{error}");
        }
    }
    Ok(())
}
