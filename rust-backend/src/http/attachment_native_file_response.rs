use std::{io, sync::Arc};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_lite::stream;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, SeekFrom},
};

use super::local_storage::LocalStorage;

struct Transfer {
    start: u64,
    length: u64,
    partial: bool,
}

impl Transfer {
    fn parse(headers: &HeaderMap, size: u64) -> Option<Self> {
        let entire_file = Self {
            start: 0,
            length: size,
            partial: false,
        };
        // A conditional range requires a validator. This response does not use validators.
        if headers.contains_key(header::IF_RANGE) {
            return Some(entire_file);
        }
        let Some(range) = headers
            .get(header::RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("bytes="))
        else {
            return Some(entire_file);
        };
        // Sending a full response is permitted for requests with multiple ranges.
        if range.contains(',') {
            return Some(entire_file);
        }
        let (first, last) = range.split_once('-')?;
        let limit = size.checked_sub(1)?;
        let (start, end) = if first.is_empty() {
            let suffix: u64 = last.parse().ok()?;
            (size.saturating_sub(suffix), limit)
        } else {
            let start: u64 = first.parse().ok()?;
            let end = if last.is_empty() {
                limit
            } else {
                last.parse::<u64>().ok()?.min(limit)
            };
            (start, end)
        };
        Some(Self {
            start,
            length: end.checked_sub(start)? + 1,
            partial: true,
        })
    }
}

pub(super) struct Metadata {
    pub name: String,
    pub content_type: Option<String>,
}

pub(super) async fn serve(
    storage: Arc<LocalStorage>,
    path: &str,
    metadata: Metadata,
    request_headers: &HeaderMap,
    head: bool,
    download: bool,
) -> io::Result<Response> {
    let path_on_disk = format!("files/{path}");
    let (file, size) = tokio::task::spawn_blocking(move || {
        let file = storage.open_file(&path_on_disk)?;
        let size = file.metadata()?.len();
        Ok::<_, io::Error>((File::from_std(file), size))
    })
    .await??;

    let Some(transfer) = Transfer::parse(request_headers, size) else {
        return Ok((
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{size}"))],
        )
            .into_response());
    };
    let (mime, disposition) = match metadata.content_type.as_deref() {
        Some(
            mime @ ("image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/avif"
            | "audio/mpeg" | "audio/ogg" | "audio/wav" | "video/mp4" | "video/webm"),
        ) if !download => (mime, "inline"),
        _ => ("application/octet-stream", "attachment"),
    };
    let filename = path.rsplit_once('/').expect("validated attachment path").1;
    let mut disposition = format!("{disposition}; filename=\"{filename}\"");
    if metadata.name != filename {
        let encoded = form_urlencoded::byte_serialize(metadata.name.as_bytes())
            .collect::<String>()
            .replace('+', "%20");
        use std::fmt::Write as _;
        write!(disposition, "; filename*=UTF-8''{encoded}").expect("writing to String succeeds");
    }
    let mut response = Response::builder()
        .status(if transfer.partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_DISPOSITION, disposition)
        .header(header::CONTENT_LENGTH, transfer.length)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if transfer.partial {
        response = response.header(
            header::CONTENT_RANGE,
            format!(
                "bytes {}-{}/{size}",
                transfer.start,
                transfer.start + transfer.length - 1
            ),
        );
    }
    let body = if head {
        Body::empty()
    } else {
        let mut file = file;
        file.seek(SeekFrom::Start(transfer.start)).await?;
        let stream = stream::try_unfold(
            (file, transfer.length),
            |(mut file, remaining)| async move {
                if remaining == 0 {
                    return Ok(None);
                }
                let mut chunk = vec![0_u8; remaining.min(64 * 1024) as usize];
                let length = file.read(&mut chunk).await?;
                if length == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                chunk.truncate(length);
                Ok(Some((
                    Bytes::from(chunk),
                    (file, remaining - length as u64),
                )))
            },
        );
        Body::from_stream(stream)
    };
    response.body(body).map_err(io::Error::other)
}
