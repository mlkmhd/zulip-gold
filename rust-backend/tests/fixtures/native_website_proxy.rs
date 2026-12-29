use std::io::{BufRead, BufReader, Error, ErrorKind, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn request(mut socket: TcpStream) -> std::io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(8)))?;
    let mut input = BufReader::new(socket.try_clone()?);
    let mut first = String::new();
    input.read_line(&mut first)?;
    let mut role = false;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if line.eq_ignore_ascii_case("x-smokescreen-role: preview") {
            role = true;
        }
    }
    if !role {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "Missing preview proxy role",
        ));
    }
    let path = first.trim_end();
    println!("{path}");
    std::io::stdout().flush()?;
    match path {
        "GET http://website-fixture.test/redirect HTTP/1.1" => socket.write_all(
            b"HTTP/1.1 302 Found\r\nLocation: /card\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ),
        "GET http://website-fixture.test/card HTTP/1.1"
        | "GET http://website-fixture.test/edited HTTP/1.1"
        | "GET http://website-fixture.test/draft HTTP/1.1"
        | "GET http://www.youtube.com/watch?v=NativeFixture01&feature=fixture HTTP/1.1"
        | "GET http://vimeo.com/246801357 HTTP/1.1"
        | "GET http://www.dropbox.com/scl/fo/fixture/shared HTTP/1.1" // codespell:ignore fo
        | "GET http://www.dropbox.com/scl/fi/fixture/notes.pdf HTTP/1.1" => {
            let body: &[u8] = if path.contains("www.youtube.com/") {
                br#"<!doctype html><title>Native &amp; local lesson</title>"#
            } else if path.contains("vimeo.com/") {
                br#"<!doctype html><title>A local Vimeo lesson</title>
<meta property="og:image" content="/vimeo-preview.png">"#
            } else if path.contains("www.dropbox.com/") {
                br#"<!doctype html><title>Metadata fixture title</title>
<meta property="og:image" content="/metadata-fixture.png">"#
            } else if path.contains("/draft") {
                br#"<!doctype html><title>Unsaved draft title</title>
<h1>Draft page</h1><img src="/draft.png"><p>Draft description</p>"#
            } else if path.contains("/edited") {
                br#"<!doctype html><title>Replacement title</title>
<h1>Edited page</h1><img src="/replacement.png"><p>Edited description</p>"#
            } else {
                br#"<!doctype html><html><head><title>Fallback</title>
<meta property="og:title" content="A &amp; B">
<meta property="og:description" content="A &lt;picture&gt; from the fixture">
<meta property="og:image" content="/picture.png">
</head><body><h1>Page heading</h1></body></html>"#
            };
            write!(socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len(),
            )?;
            socket.write_all(body)
        }
        _ => socket.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ),
    }
}

fn main() -> std::io::Result<()> {
    let bind = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:19094".to_owned());
    let tcp = TcpListener::bind(bind)?;
    for socket in tcp.incoming() {
        if let Err(error) = socket.and_then(request) {
            eprintln!("{error}");
        }
    }
    Ok(())
}
