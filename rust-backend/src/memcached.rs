use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(2);
const MAX_KEY_BYTES: usize = 250;
const MAX_REPLY_BYTES: u64 = b"NOT_FOUND\r\n".len() as u64;

fn validate_address(address: SocketAddr) -> io::Result<()> {
    if !address.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Memcached address must be on loopback",
        ));
    }
    Ok(())
}

pub(crate) fn validate_key(key: &str) -> io::Result<()> {
    if key.is_empty()
        || key.len() > MAX_KEY_BYTES
        || !key.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Memcached key",
        ));
    }
    Ok(())
}

fn connect(address: SocketAddr) -> io::Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    Ok(stream)
}

#[cfg(any(feature = "http", feature = "activity-worker"))]
pub(crate) fn ping(address: SocketAddr) -> io::Result<bool> {
    validate_address(address)?;
    let mut stream = connect(address)?;
    stream.write_all(b"version\r\n")?;
    let mut reply = Vec::new();
    BufReader::new(stream)
        .take(128)
        .read_until(b'\n', &mut reply)?;
    Ok(reply.starts_with(b"VERSION ") && reply.ends_with(b"\r\n"))
}

#[cfg(feature = "http")]
pub(crate) fn set_bytes(address: SocketAddr, key: &str, bytes: &[u8]) -> io::Result<()> {
    set_bytes_with_expiry(address, key, 0, bytes)
}

#[cfg(feature = "http")]
pub(crate) fn set_bytes_with_expiry(
    address: SocketAddr,
    key: &str,
    expiry: u32,
    bytes: &[u8],
) -> io::Result<()> {
    // python-binary-memcached's uncompressed binary flag.
    store(address, key, 16, expiry, bytes)
}

#[cfg(feature = "http")]
pub(crate) fn set_pickled_object(
    address: SocketAddr,
    key: &str,
    expiry: u32,
    bytes: &[u8],
) -> io::Result<()> {
    // python-binary-memcached's uncompressed object flag.
    store(address, key, 1, expiry, bytes)
}

#[cfg(feature = "http")]
fn store(address: SocketAddr, key: &str, flags: u8, expiry: u32, bytes: &[u8]) -> io::Result<()> {
    validate_address(address)?;
    validate_key(key)?;
    let mut stream = connect(address)?;
    let mut command = format!("set {key} {flags} {expiry} {}\r\n", bytes.len()).into_bytes();
    command.extend_from_slice(bytes);
    command.extend_from_slice(b"\r\n");
    stream.write_all(&command)?;
    let mut reply = [0; 8];
    stream.read_exact(&mut reply)?;
    if &reply != b"STORED\r\n" {
        return Err(io::Error::other("Memcached store failed"));
    }
    Ok(())
}

#[cfg(feature = "http")]
pub(crate) fn contains_key(address: SocketAddr, key: &str) -> io::Result<bool> {
    validate_address(address)?;
    validate_key(key)?;
    let mut stream = connect(address)?;
    write!(stream, "mg {key}\r\n")?;
    let mut reply = Vec::new();
    BufReader::new(stream)
        .take(4)
        .read_until(b'\n', &mut reply)?;
    match reply.as_slice() {
        b"HD\r\n" => Ok(true),
        b"EN\r\n" => Ok(false),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Memcached did not acknowledge the key lookup",
        )),
    }
}

#[cfg(feature = "http")]
pub(crate) fn health_round_trip(address: SocketAddr, key: &str, value: &str) -> io::Result<bool> {
    validate_address(address)?;
    validate_key(key)?;
    let mut stream = connect(address)?;
    // Send the delete with the other commands so it also runs if the reader disconnects.
    write!(
        stream,
        "set {key} 0 60 {}\r\n{value}\r\nget {key}\r\ndelete {key}\r\n",
        value.len()
    )?;
    let mut reply = BufReader::new(stream).take(512);
    let mut line = Vec::new();
    reply.read_until(b'\n', &mut line)?;
    if line != b"STORED\r\n" {
        return Err(io::Error::other(
            "Memcached rejected the health check write",
        ));
    }
    line.clear();
    reply.read_until(b'\n', &mut line)?;
    let expected_header = format!("VALUE {key} 0 {}\r\n", value.len());
    if line != expected_header.as_bytes() {
        return Err(io::Error::other(
            "Memcached health check value is unavailable",
        ));
    }
    line.clear();
    reply.read_until(b'\n', &mut line)?;
    let correct = line.strip_suffix(b"\r\n") == Some(value.as_bytes());
    line.clear();
    reply.read_until(b'\n', &mut line)?;
    if line != b"END\r\n" {
        return Err(io::Error::other("Memcached health check read failed"));
    }
    line.clear();
    reply.read_until(b'\n', &mut line)?;
    if line != b"DELETED\r\n" {
        return Err(io::Error::other("Memcached health check cleanup failed"));
    }
    Ok(correct)
}

pub(crate) fn delete_keys(address: SocketAddr, keys: &[String]) -> io::Result<()> {
    validate_address(address)?;
    if keys.is_empty() {
        return Ok(());
    }

    let mut commands = Vec::new();
    for key in keys {
        validate_key(key)?;
        write!(commands, "delete {key}\r\n")?;
    }

    let mut stream = connect(address)?;
    stream.write_all(&commands)?;
    let mut reader = BufReader::new(stream);
    let mut reply = Vec::new();
    for _ in keys {
        reply.clear();
        reader
            .by_ref()
            .take(MAX_REPLY_BYTES)
            .read_until(b'\n', &mut reply)?;
        if !matches!(reply.as_slice(), b"DELETED\r\n" | b"NOT_FOUND\r\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Memcached did not acknowledge the delete",
            ));
        }
    }
    Ok(())
}
