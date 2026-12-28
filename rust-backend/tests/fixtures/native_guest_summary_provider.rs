use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

fn serve(mut connection: &TcpStream) -> io::Result<()> {
    connection.set_read_timeout(Some(Duration::from_secs(5)))?;
    connection.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut request = BufReader::new(connection);
    let mut first_line = String::new();
    request.read_line(&mut first_line)?;
    let mut line = String::new();
    let mut length = 0;
    let mut authorized = false;
    loop {
        line.clear();
        if request.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().unwrap_or_default();
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim() == "Bearer native-summary-fixture";
            }
        }
    }
    let mut bytes = vec![0; length.min(1024 * 1024)];
    request.read_exact(&mut bytes)?;
    let body = String::from_utf8_lossy(&bytes);
    let valid = first_line.starts_with("POST /v1/chat/completions ")
        && authorized
        && body.contains(r#"\"sender\":\"Unknown user\""#)
        && body.contains("Native summary from an inaccessible sender")
        && !body.contains("Native hidden summary author")
        && body.contains("Native summary from an accessible sender")
        && body.contains("Fixture Owner");
    let (status, contents) = if valid {
        (
            "200 OK",
            r#"{"choices":[{"message":{"content":"Guest summary **verified**."}}],"usage":{"prompt_tokens":7,"completion_tokens":3}}"#,
        )
    } else {
        (
            "422 Unprocessable Content",
            r#"{"error":"Unexpected fixture request"}"#,
        )
    };
    write!(
        connection,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{contents}",
        contents.len()
    )
}

fn main() -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:19094")?;
    for connection in listener.incoming().flatten() {
        let _ = serve(&connection);
    }
    Ok(())
}
