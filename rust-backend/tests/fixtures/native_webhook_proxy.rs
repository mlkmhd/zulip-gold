use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn bad_request() -> Error {
    Error::new(ErrorKind::InvalidData, "Invalid webhook proxy request")
}

fn request(mut socket: TcpStream) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(socket.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let (response, form): (&[u8], bool) = match line.trim_end() {
        "POST http://webhook-fixture.test/reply HTTP/1.1" => {
            (b"{\"content\":\"Webhook **reply**\"}", false)
        }
        "POST http://webhook-fixture.test/no-reply HTTP/1.1" => {
            (b"{\"response_not_required\":true}", false)
        }
        "POST http://webhook-fixture.test/mention HTTP/1.1" => {
            (b"{\"content\":\"Channel **reply**\"}", false)
        }
        "POST http://webhook-fixture.test/widget HTTP/1.1" => (
            br#"{
                "content":"Channel **choice**",
                "widget_content":{
                    "widget_type":"zform",
                    "extra_data":{
                        "type":"choices",
                        "heading":"Choose an action",
                        "choices":[{"short_name":"yes","long_name":"Proceed","reply":"Proceed"}]
                    }
                }
            }"#,
            false,
        ),
        "POST http://webhook-fixture.test/slack HTTP/1.1" => {
            (b"{\"text\":\"Slack channel **reply**\"}", true)
        }
        _ => return Err(bad_request()),
    };
    let mut content_length = None;
    let mut webhook_role = false;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(bad_request());
        }
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(bad_request)?;
        if name.eq_ignore_ascii_case("Content-Length") {
            content_length = value.trim().parse::<usize>().ok();
        }
        if name.eq_ignore_ascii_case("X-Smokescreen-Role") {
            webhook_role = value.trim() == "webhook";
        }
    }
    let size = content_length.filter(|length| *length <= 64 * 1024);
    let mut body = vec![0; size.filter(|_| webhook_role).ok_or_else(bad_request)?];
    reader.read_exact(&mut body)?;
    let mut log = std::io::stdout().lock();
    if form {
        let body = std::str::from_utf8(&body).map_err(|_| bad_request())?;
        if !body.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(bad_request());
        }
        writeln!(log, "{{\"form\":{body:?}}}")?;
    } else {
        log.write_all(&body)?;
        log.write_all(b"\n")?;
    }
    log.flush()?;
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response.len()
    )?;
    socket.write_all(response)
}

fn main() -> std::io::Result<()> {
    let bind = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "0.0.0.0:19092".to_owned());
    let listener = TcpListener::bind(bind)?;
    for socket in listener.incoming() {
        if let Err(error) = socket.and_then(request) {
            eprintln!("{error}");
        }
    }
    Ok(())
}
