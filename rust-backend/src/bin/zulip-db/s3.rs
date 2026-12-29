use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::{env, fs};

use tempfile::NamedTempFile;
use time::OffsetDateTime;
use url::Url;

use super::{Result, check_status, local_files};

pub(super) struct Bucket {
    pub(super) name: String,
    endpoint: Url,
    region: String,
    credentials: String,
    session_token: Option<String>,
}

pub(super) struct Download {
    body: NamedTempFile,
    pub(super) headers: BTreeMap<String, String>,
}

pub(super) enum Created {
    Version(String),
    Etag(String),
}

impl Download {
    pub(super) fn file(&self) -> &fs::File {
        self.body.as_file()
    }

    pub(super) fn len(&self) -> Result<u64> {
        Ok(self.body.as_file().metadata()?.len())
    }

    pub(super) fn last_modified(&self, key: &str) -> Result<String> {
        let modified = self
            .headers
            .get("last-modified")
            .ok_or_else(|| format!("S3 object {key:?} is missing Last-Modified"))?;
        let modified = OffsetDateTime::from(httpdate::parse_http_date(modified)?);
        Ok(format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
            modified.year(),
            u8::from(modified.month()),
            modified.day(),
            modified.hour(),
            modified.minute(),
            modified.second(),
        ))
    }

    pub(super) fn metadata_value(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&format!("x-amz-meta-{name}"))
            .map(String::as_str)
    }

    pub(super) fn persist(self, destination: &Path) -> Result<()> {
        fs::create_dir_all(destination.parent().expect("file has a staging parent"))?;
        self.body.as_file().sync_all()?;
        self.body.persist_noclobber(destination)?;
        Ok(())
    }

    pub(super) fn metadata(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers.iter().filter_map(|(name, value)| {
            name.strip_prefix("x-amz-meta-")
                .map(|name| (name, value.as_str()))
        })
    }
}

pub(super) struct Object {
    pub(super) bytes: Vec<u8>,
    metadata: Vec<String>,
}

impl Object {
    pub(super) fn local(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            metadata: Vec::new(),
        }
    }
}

impl Bucket {
    pub(super) fn from_environment(bucket: &str) -> Result<Self> {
        local_files::check_component(bucket)?;
        let region = env_value(&["S3_REGION", "AWS_REGION", "AWS_DEFAULT_REGION"])
            .ok_or("Set S3_REGION or AWS_REGION for the avatar bucket")?;
        if !region
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err("Invalid S3 region".into());
        }
        let default = format!("https://s3.{region}.amazonaws.com/");
        let mut endpoint = Url::parse(&env_value(&["S3_ENDPOINT_URL"]).unwrap_or(default))?;
        if !matches!(endpoint.scheme(), "https" | "http")
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
        {
            return Err(
                "Expected an HTTP or HTTPS S3 endpoint without credentials, query, or fragment"
                    .into(),
            );
        }
        match env_value(&["S3_ADDRESSING_STYLE"])
            .as_deref()
            .unwrap_or("auto")
        {
            "auto" | "path" => {
                endpoint
                    .path_segments_mut()
                    .map_err(|()| "Invalid S3 endpoint")?
                    .pop_if_empty()
                    .push(bucket);
            }
            "virtual" => {
                if !bucket.bytes().all(|byte| {
                    byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || matches!(byte, b'-' | b'.')
                }) {
                    return Err("Expected a DNS-compatible S3 bucket name".into());
                }
                let host = format!(
                    "{bucket}.{}",
                    endpoint.host_str().expect("validated endpoint")
                );
                endpoint.set_host(Some(&host))?;
            }
            _ => return Err("Expected auto, path, or virtual S3 addressing".into()),
        }
        let access_key = env_value(&["S3_KEY", "AWS_ACCESS_KEY_ID"])
            .ok_or("Set S3_KEY or AWS_ACCESS_KEY_ID for the avatar bucket")?;
        let secret_key = env_value(&["S3_SECRET_KEY", "AWS_SECRET_ACCESS_KEY"])
            .ok_or("Set S3_SECRET_KEY or AWS_SECRET_ACCESS_KEY for the avatar bucket")?;
        Ok(Self {
            name: bucket.to_owned(),
            endpoint,
            region,
            credentials: format!("{access_key}:{secret_key}"),
            session_token: env_value(&["AWS_SESSION_TOKEN"]),
        })
    }

    pub(super) fn read(&self, key: &str, try_fallback: bool) -> Result<Option<Object>> {
        let Some(download) = self.download(key, try_fallback, None)? else {
            return Ok(None);
        };
        Ok(Some(Object {
            bytes: fs::read(download.body.path())?,
            metadata: download
                .metadata()
                .map(|(name, value)| format!("x-amz-meta-{name}: {value}"))
                .collect(),
        }))
    }

    pub(super) fn download(
        &self,
        key: &str,
        try_fallback: bool,
        staging: Option<&Path>,
    ) -> Result<Option<Download>> {
        let headers = NamedTempFile::new()?;
        let body = staging.map_or_else(NamedTempFile::new, NamedTempFile::new_in)?;
        let status = self.request("GET", &self.object_url(key)?, &headers, &body, &[], None)?;
        if status == 404 || (status == 403 && try_fallback) {
            return Ok(None);
        }
        if status != 200 {
            return Err(format!("S3 could not read {key:?} (HTTP {status})").into());
        }
        Ok(Some(Download {
            body,
            headers: response_fields(&headers)?,
        }))
    }

    pub(super) fn write_still(&self, key: &str, source: &Object, bytes: &[u8]) -> Result<()> {
        self.write_immutable_image(key, bytes, source.metadata.clone(), "image/png")
    }

    pub(super) fn write_migrated_emoji(
        &self,
        key: &str,
        bytes: &[u8],
        source: Option<&Download>,
        realm_id: i32,
        author_id: Option<i32>,
        content_type: &str,
    ) -> Result<()> {
        let mut metadata: Vec<_> = source
            .into_iter()
            .flat_map(Download::metadata)
            .filter(|(name, _)| {
                *name != "realm_id" && (*name != "user_profile_id" || author_id.is_none())
            })
            .map(|(name, value)| format!("x-amz-meta-{name}: {value}"))
            .collect();
        metadata.push(format!("x-amz-meta-realm_id: {realm_id}"));
        if let Some(author_id) = author_id {
            metadata.push(format!("x-amz-meta-user_profile_id: {author_id}"));
        }
        self.write_immutable_image(key, bytes, metadata, content_type)
    }

    pub(super) fn fill_legacy_emoji_metadata(
        &self,
        key: &str,
        realm_id: i32,
        author_id: i32,
    ) -> Result<()> {
        let url = self.object_url(key)?;
        let Some(fields) = self.head(key, &url)? else {
            return Ok(());
        };
        let realm = "x-amz-meta-realm_id";
        let author = "x-amz-meta-user_profile_id";
        if fields.contains_key(realm) && fields.contains_key(author) {
            return Ok(());
        }
        if fields.contains_key("content-disposition") {
            return Err(format!("Legacy S3 emoji {key:?} has Content-Disposition").into());
        }
        let etag = fields
            .get("etag")
            .ok_or_else(|| format!("Legacy S3 emoji {key:?} is missing an ETag"))?;
        if !fields.contains_key("content-type") {
            return Err(format!("Legacy S3 emoji {key:?} is missing Content-Type").into());
        }
        let mut metadata: Vec<_> = fields
            .iter()
            .filter(|(name, _)| {
                name.starts_with("x-amz-meta-")
                    || [
                        "cache-control",
                        "content-type",
                        "content-encoding",
                        "content-language",
                        "expires",
                    ]
                    .contains(&name.as_str())
            })
            .map(|(name, value)| format!("{name}: {value}"))
            .collect();
        if !fields.contains_key(realm) {
            metadata.push(format!("{realm}: {realm_id}"));
        }
        if !fields.contains_key(author) {
            metadata.push(format!("{author}: {author_id}"));
        }
        let mut source = Url::parse("https://s3.amazonaws.com/")?;
        source
            .path_segments_mut()
            .expect("S3 copy source has path segments")
            .pop_if_empty()
            .push(&self.name)
            .extend(key.split('/'));
        metadata.extend([
            format!("x-amz-copy-source: {}", source.path()),
            format!("x-amz-copy-source-if-match: {etag}"),
            "x-amz-metadata-directive: REPLACE".into(),
            "Content-Length: 0".into(),
        ]);
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        let status = self.request("PUT", &url, &headers, &body, &metadata, None)?;
        let response = fs::read_to_string(body.path())?;
        if status != 200 || !is_copy_result(&response) {
            return Err(format!("S3 could not repair legacy emoji {key:?} (HTTP {status})").into());
        }
        Ok(())
    }

    pub(super) fn avatar_exists(&self, key: &str) -> Result<bool> {
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        match self.request("HEAD", &self.object_url(key)?, &headers, &body, &[], None)? {
            200 => Ok(true),
            403 | 404 => Ok(false),
            status => Err(format!("S3 could not inspect {key:?} (HTTP {status})").into()),
        }
    }

    pub(super) fn write_migrated_avatar(
        &self,
        key: &str,
        bytes: &[u8],
        source: &Download,
        version: i16,
        original: bool,
    ) -> Result<()> {
        let mut metadata: Vec<_> = source
            .metadata()
            .filter(|(name, _)| *name != "avatar_version")
            .map(|(name, value)| format!("x-amz-meta-{name}: {value}"))
            .collect();
        metadata.push(format!("x-amz-meta-avatar_version: {version}"));
        let content_type = if original {
            source
                .headers
                .get("content-type")
                .map_or("application/octet-stream", String::as_str)
        } else {
            "image/png"
        };
        if !matches!(
            content_type,
            "image/apng" | "image/avif" | "image/gif" | "image/jpeg" | "image/png" | "image/webp"
        ) {
            metadata.push("Content-Disposition: attachment".into());
        }
        self.write_immutable_image(key, bytes, metadata, content_type)
    }

    fn write_immutable_image(
        &self,
        key: &str,
        bytes: &[u8],
        mut metadata: Vec<String>,
        content_type: &str,
    ) -> Result<()> {
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        let mut upload = NamedTempFile::new()?;
        upload.write_all(bytes)?;
        metadata.push(format!("Content-Type: {content_type}"));
        metadata.push("Cache-Control: public, max-age=31536000, immutable".into());
        let status = self.request(
            "PUT",
            &self.object_url(key)?,
            &headers,
            &body,
            &metadata,
            Some(upload.path()),
        )?;
        if !(200..300).contains(&status) {
            return Err(format!("S3 could not write {key:?} (HTTP {status})").into());
        }
        Ok(())
    }

    pub(super) fn create(&self, key: &str, source: &Path, metadata: &[String]) -> Result<Created> {
        let url = self.object_url(key)?;
        if self.head(key, &url)?.is_some() {
            return Err(format!("S3 object {key:?} already exists").into());
        }
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        let mut metadata = metadata.to_vec();
        metadata.push("If-None-Match: *".into());
        let status = self
            .request("PUT", &url, &headers, &body, &metadata, Some(source))
            .map_err(|error| format!("S3 could not confirm creation of {key:?}: {error}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("S3 could not create {key:?} (HTTP {status})").into());
        }
        let mut fields = response_fields(&headers)?;
        if let Some(version) = fields
            .remove("x-amz-version-id")
            .filter(|version| version != "null")
        {
            return Ok(Created::Version(version));
        }
        fields
            .remove("etag")
            .map(Created::Etag)
            .ok_or_else(|| format!("S3 object {key:?} was created without an ETag").into())
    }

    pub(super) fn remove(&self, key: &str, created: &Created) -> Result<()> {
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        let mut url = self.object_url(key)?;
        let mut conditions = Vec::new();
        match created {
            Created::Version(version) => {
                url.query_pairs_mut().append_pair("versionId", version);
            }
            Created::Etag(etag) => {
                let Some(fields) = self.head(key, &url)? else {
                    return Ok(());
                };
                if fields.get("etag") != Some(etag) {
                    return Err(format!("S3 object {key:?} has changed since import").into());
                }
                conditions.push(format!("If-Match: {etag}"));
            }
        }
        let status = self.request("DELETE", &url, &headers, &body, &conditions, None)?;
        if !(200..300).contains(&status) && status != 404 {
            return Err(format!("S3 could not remove {key:?} (HTTP {status})").into());
        }
        Ok(())
    }

    fn head(&self, key: &str, url: &Url) -> Result<Option<BTreeMap<String, String>>> {
        let headers = NamedTempFile::new()?;
        let body = NamedTempFile::new()?;
        match self.request("HEAD", url, &headers, &body, &[], None)? {
            200 => Ok(Some(response_fields(&headers)?)),
            404 => Ok(None),
            status => Err(format!("S3 could not inspect {key:?} (HTTP {status})").into()),
        }
    }

    fn object_url(&self, key: &str) -> Result<Url> {
        let mut url = self.endpoint.clone();
        {
            let mut path = url
                .path_segments_mut()
                .map_err(|()| "Invalid S3 endpoint")?;
            path.pop_if_empty();
            for component in key.split('/') {
                local_files::check_component(component)?;
                path.push(component);
            }
        }
        Ok(url)
    }

    fn request(
        &self,
        method: &str,
        url: &Url,
        response_headers: &NamedTempFile,
        body: &NamedTempFile,
        request_headers: &[String],
        upload: Option<&Path>,
    ) -> Result<u16> {
        // Keep credentials and session tokens off the command line.
        let mut config = tempfile::tempfile()?;
        write_option(
            &mut config,
            "aws-sigv4",
            &format!("aws:amz:{}:s3", self.region),
        )?;
        write_option(&mut config, "user", &self.credentials)?;
        if let Some(token) = &self.session_token {
            write_option(
                &mut config,
                "header",
                &format!("x-amz-security-token: {token}"),
            )?;
        }
        for header in request_headers {
            write_option(&mut config, "header", header)?;
        }
        config.rewind()?;

        let mut curl = Command::new("curl");
        curl.args([
            "--disable",
            "--silent",
            "--show-error",
            "--globoff",
            "--request",
            method,
            "--proto",
            "=https,http",
            "--connect-timeout",
            "10",
            "--max-time",
            "120",
            "--write-out",
            "%{response_code}",
            "--config",
            "-",
            "--dump-header",
        ])
        .arg(response_headers.path())
        .arg("--output")
        .arg(body.path())
        .arg("--url")
        .arg(url.as_str())
        .stdin(config)
        .stderr(Stdio::inherit());
        if let Some(upload) = upload {
            curl.arg("--upload-file").arg(upload);
        }
        if method == "HEAD" {
            curl.arg("--head");
        }
        let output = curl.output()?;
        check_status(curl.get_program(), output.status)?;
        Ok(str::from_utf8(&output.stdout)?.parse()?)
    }
}

fn is_copy_result(xml: &str) -> bool {
    // CopyObject may report a storage error in an HTTP 200 response.
    let xml = xml.trim_start();
    let contents = match xml.strip_prefix("<?xml") {
        Some(declaration) => declaration.split_once("?>").map(|(_, rest)| rest),
        None => Some(xml),
    };
    contents
        .and_then(|rest| rest.trim_start().strip_prefix("<CopyObjectResult"))
        .is_some_and(|rest| rest.starts_with(|ch: char| ch == '>' || ch.is_ascii_whitespace()))
}

fn response_fields(headers: &NamedTempFile) -> Result<BTreeMap<String, String>> {
    let mut fields = BTreeMap::new();
    for line in BufReader::new(headers.reopen()?).lines() {
        let line = line?;
        if line.starts_with("HTTP/") {
            fields.clear();
        } else if let Some((name, value)) = line.split_once(':') {
            fields.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok(fields)
}

fn env_value(names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| env::var(name).ok().filter(|value| !value.is_empty()))
}

fn write_option(config: &mut impl Write, name: &str, value: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        return Err("Invalid control character in S3 request configuration".into());
    }
    writeln!(
        config,
        "{name} = \"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    )?;
    Ok(())
}
