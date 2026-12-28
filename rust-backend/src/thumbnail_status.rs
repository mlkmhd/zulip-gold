//! Pure thumbnail-readiness decisions for already-authorized, typed metadata.

use std::collections::HashSet;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "http", derive(serde::Deserialize))]
#[cfg_attr(feature = "http", serde(deny_unknown_fields))]
pub struct FormatKey {
    pub extension: String,
    pub width: i64,
    pub height: i64,
    pub animated: bool,
}

#[cfg(any(feature = "http", feature = "python"))]
impl FormatKey {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        let (dimensions, extension) = name.rsplit_once('.')?;
        let animated = dimensions.ends_with("-anim");
        let dimensions = dimensions.strip_suffix("-anim").unwrap_or(dimensions);
        let (width, height) = dimensions.split_once('x')?;
        if [width, height].iter().any(|number| {
            number.is_empty() || number.len() > 19 || !number.bytes().all(|b| b.is_ascii_digit())
        }) || extension.is_empty()
            || !extension
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        Some(Self {
            extension: extension.into(),
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            animated,
        })
    }

    #[cfg(feature = "http")]
    pub(crate) fn filename(&self) -> String {
        let animation = if self.animated { "-anim" } else { "" };
        format!(
            "{}x{}{animation}.{}",
            self.width, self.height, self.extension
        )
    }
}

pub fn complete(
    seen: &HashSet<FormatKey>,
    normal: Vec<FormatKey>,
    transcode: Option<FormatKey>,
    frames: i64,
    landscape: bool,
) -> bool {
    let transcode = transcode.map(|mut format| {
        if !landscape {
            std::mem::swap(&mut format.width, &mut format.height);
        }
        format
    });
    normal
        .into_iter()
        .chain(transcode)
        .filter(|format| frames != 1 || !format.animated)
        .all(|format| seen.contains(&format))
}

#[cfg(any(feature = "http", feature = "python"))]
fn simple_token(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
}

#[cfg(any(feature = "http", feature = "python"))]
fn simple_mime(value: &str) -> bool {
    value
        .split_once('/')
        .is_some_and(|(main, sub)| simple_token(main) && simple_token(sub))
}

/// Keep the Python adapter and exported configuration restricted to bare types.
#[cfg(any(feature = "http", feature = "python"))]
pub fn transcode_required(content_type: Option<&str>, inline_mime: &[&str]) -> Option<bool> {
    let Some(content_type) = content_type.filter(|value| !value.is_empty()) else {
        return Some(false);
    };
    if !simple_mime(content_type) {
        return None;
    }
    let normalized = content_type.to_ascii_lowercase();
    Some(!inline_mime.contains(&normalized.as_str()))
}

/// Versioned, operator-supplied configuration exported from Django.
#[cfg(feature = "http")]
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThumbnailReadinessConfig {
    schema_version: u32,
    normal: Vec<FormatKey>,
    transcode: FormatKey,
    inline_mime: Vec<String>,
}

#[cfg(feature = "http")]
impl ThumbnailReadinessConfig {
    pub fn from_export(contents: &[u8]) -> Option<Self> {
        let config: Self = serde_json::from_slice(contents).ok()?;
        let valid_variant = |variant: &FormatKey| {
            variant.width > 0
                && variant.height > 0
                && !variant.extension.is_empty()
                && variant
                    .extension
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
        };
        (config.schema_version == 1
            && !config.normal.is_empty()
            && config.normal.iter().all(valid_variant)
            && valid_variant(&config.transcode)
            && !config.inline_mime.is_empty()
            && config.inline_mime.iter().all(|kind| {
                simple_mime(kind) && kind.bytes().all(|byte| !byte.is_ascii_uppercase())
            }))
        .then_some(config)
    }

    fn metadata_needs_transcode(&self, content_type: Option<&str>) -> Option<bool> {
        let Some(value) = content_type.filter(|value| !value.is_empty()) else {
            return Some(false);
        };
        // Validate the original type before normalization. The email parser's
        // text/plain default must never make an invalid type appear inline.
        let mut parts = value.split(';').map(|part| part.trim_matches([' ', '\t']));
        if !simple_mime(parts.next()?) {
            return None;
        }
        // Keep accepting the existing unquoted forms with surrounding
        // whitespace. Validate other forms with a MIME parameter parser.
        let simple_parameters = parts.all(|parameter| {
            parameter
                .split_once('=')
                .is_some_and(|(name, value)| simple_token(name) && simple_token(value))
        });
        if !simple_parameters
            && value
                .trim_matches([' ', '\t'])
                .parse::<mime::Mime>()
                .is_err()
        {
            return None;
        }
        let normalized = crate::mime_types::bare_content_type(value).ok()?;
        Some(!self.inline_mime.contains(&normalized))
    }

    pub fn ready(
        &self,
        metadata: &serde_json::Value,
        content_type: Option<&str>,
        frames: i64,
        original_width: i64,
        original_height: i64,
    ) -> Option<bool> {
        let transcode = self
            .metadata_needs_transcode(content_type)?
            .then(|| self.transcode.clone());
        complete_from_metadata(
            metadata,
            self.normal.clone(),
            transcode,
            frames,
            original_width,
            original_height,
        )
    }
}

/// Evaluate the ordinary metadata shape stored in ImageAttachment JSONField.
/// Unknown or old shapes must be handled by the existing Django path.
#[cfg(feature = "http")]
pub fn complete_from_metadata(
    metadata: &serde_json::Value,
    normal: Vec<FormatKey>,
    transcode: Option<FormatKey>,
    frames: i64,
    original_width: i64,
    original_height: i64,
) -> Option<bool> {
    let variants = stored_formats(metadata)?;
    Some(complete(
        &variants,
        normal,
        transcode,
        frames,
        original_width >= original_height,
    ))
}

#[cfg(feature = "http")]
pub(crate) struct StoredFormat<'a> {
    pub key: FormatKey,
    pub content_type: &'a str,
    pub byte_size: i64,
}

#[cfg(feature = "http")]
pub(crate) fn stored_variants(metadata: &serde_json::Value) -> Option<Vec<StoredFormat<'_>>> {
    metadata
        .as_array()?
        .iter()
        .map(|row| {
            let row = row.as_object()?;
            if row.len() != 8 {
                return None;
            }
            // Physical dimensions are validated but are not variant keys.
            row.get("width")?.as_i64()?;
            row.get("height")?.as_i64()?;
            Some(StoredFormat {
                key: FormatKey {
                    extension: row.get("extension")?.as_str()?.to_owned(),
                    width: row.get("max_width")?.as_i64()?,
                    height: row.get("max_height")?.as_i64()?,
                    animated: row.get("animated")?.as_bool()?,
                },
                content_type: row.get("content_type")?.as_str()?,
                byte_size: row.get("byte_size")?.as_i64()?,
            })
        })
        .collect()
}

#[cfg(feature = "http")]
pub(crate) fn stored_formats(metadata: &serde_json::Value) -> Option<HashSet<FormatKey>> {
    Some(
        stored_variants(metadata)?
            .into_iter()
            .map(|row| row.key)
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::{FormatKey, complete};

    fn webp(width: i64, height: i64, animated: bool) -> FormatKey {
        FormatKey {
            extension: "webp".to_owned(),
            width,
            height,
            animated,
        }
    }

    #[test]
    fn still_and_animated_images_require_different_variants() {
        let still = webp(840, 560, false);
        let animated = webp(840, 560, true);
        let configured = vec![animated.clone(), still.clone()];
        assert!(complete(
            &[still.clone()].into_iter().collect(),
            configured.clone(),
            None,
            1,
            true
        ));
        assert!(!complete(
            &[still.clone()].into_iter().collect(),
            configured.clone(),
            None,
            2,
            true
        ));
        assert!(complete(
            &[still, animated].into_iter().collect(),
            configured,
            None,
            2,
            true
        ));
    }

    #[test]
    fn transcode_only_swaps_dimensions_for_portrait_images() {
        let still = webp(840, 560, false);
        let landscape_transcode = webp(4032, 3024, false);
        let portrait_transcode = webp(3024, 4032, false);
        let wrong_format = [still.clone(), landscape_transcode.clone()]
            .into_iter()
            .collect();
        let correct_format = [still.clone(), portrait_transcode].into_iter().collect();
        assert!(complete(
            &wrong_format,
            vec![still.clone()],
            Some(landscape_transcode.clone()),
            1,
            true
        ));
        assert!(!complete(
            &wrong_format,
            vec![still.clone()],
            Some(landscape_transcode.clone()),
            1,
            false
        ));
        assert!(complete(
            &correct_format,
            vec![still],
            Some(landscape_transcode),
            1,
            false
        ));
    }
}

#[cfg(all(test, feature = "http"))]
mod metadata_tests {
    use serde_json::{Value, json};

    use super::{FormatKey, ThumbnailReadinessConfig, complete_from_metadata, transcode_required};

    fn webp(width: i64, height: i64, animated: bool) -> FormatKey {
        FormatKey {
            extension: "webp".to_owned(),
            width,
            height,
            animated,
        }
    }

    fn row(format: &FormatKey) -> Value {
        json!({
            "extension": format.extension,
            "max_width": format.width,
            "max_height": format.height,
            "animated": format.animated,
            "width": 20,
            "height": 15,
            "byte_size": 1024,
            "content_type": "image/webp",
        })
    }

    #[test]
    fn checks_all_required_variants_in_stored_json() {
        let still = webp(840, 560, false);
        let animated = webp(840, 560, true);
        let transcode = webp(4032, 3024, false);
        let portrait = webp(3024, 4032, false);
        let variants = vec![animated.clone(), still.clone()];
        let still_only = json!([row(&still), row(&still)]);
        let full = json!([row(&still), row(&animated), row(&portrait)]);
        assert_eq!(
            complete_from_metadata(&still_only, variants.clone(), None, 1, 100, 50),
            Some(true),
        );
        assert_eq!(
            complete_from_metadata(&still_only, variants.clone(), None, 2, 100, 50),
            Some(false),
        );
        assert_eq!(
            complete_from_metadata(&full, variants.clone(), Some(transcode.clone()), 2, 50, 100),
            Some(true),
        );
        assert_eq!(
            complete_from_metadata(&full, variants, Some(transcode), 2, 100, 50),
            Some(false),
        );
    }

    #[test]
    fn checks_readiness_using_an_exported_configuration() {
        let config = json!({
            "schema_version": 1,
            "normal": [{"width": 840, "height": 560, "extension": "webp", "animated": false}],
            "transcode": {"width": 4032, "height": 3024, "extension": "webp", "animated": false},
            "inline_mime": ["image/jpeg"]
        });
        let config_bytes = serde_json::to_vec(&config).unwrap();
        let policy = ThumbnailReadinessConfig::from_export(&config_bytes).unwrap();
        let still = row(&webp(840, 560, false));
        let portrait = row(&webp(3024, 4032, false));
        assert_eq!(
            policy.ready(&json!([still.clone()]), Some("image/jpeg"), 1, 25, 50),
            Some(true)
        );
        assert_eq!(
            policy.ready(&json!([still.clone()]), Some("image/tiff"), 1, 25, 50),
            Some(false)
        );
        assert_eq!(
            policy.ready(&json!([still, portrait]), Some("image/tiff"), 1, 25, 50),
            Some(true)
        );
        let metadata = json!([row(&webp(840, 560, false))]);
        for value in [
            None,
            Some(""),
            Some("image/jpeg; legacy=yes"),
            Some(" IMAGE/JPEG \t; charset=utf-8; name=a.jpg"),
            Some(r#"IMAGE/JPEG; name="mountains; spring.jpg""#),
            Some(r#"image/jpeg; name="تصویر.jpg"; charset=utf-8"#),
        ] {
            assert_eq!(
                policy.ready(&metadata, value, 1, 25, 50),
                Some(true),
                "{value:?}"
            );
        }
        assert_eq!(
            policy.ready(&metadata, Some("image/tiff; name=sample"), 1, 25, 50),
            Some(false)
        );
        assert_eq!(
            policy.ready(
                &metadata,
                Some(r#"image/tiff; name="mountains; spring.tiff""#),
                1,
                25,
                50,
            ),
            Some(false)
        );
        for value in [
            "image/jpeg; name*=utf-16''a",
            "image/jpeg; name=\"unfinished",
            "image/jpeg; x=(unfinished",
            "image/jpeg)(",
            "image/\u{1c89}",
            "image/jpeg; name=one\ntwo",
            "image/jpeg\n",
            "image / jpeg",
            "invalid; name=test",
            "image/jpeg/extra",
            "image/jpeg; name",
        ] {
            assert_eq!(
                policy.ready(&metadata, Some(value), 1, 25, 50),
                None,
                "{value:?}"
            );
        }

        for (field, invalid) in [
            ("schema_version", json!(2)),
            ("normal", json!([])),
            ("inline_mime", json!([""])),
            ("inline_mime", json!(["image/jpeg; name=sample"])),
            ("inline_mime", json!([" IMAGE/JPEG "])),
            ("unknown", json!(0)),
        ] {
            let mut export = config.clone();
            export[field] = invalid;
            assert!(
                ThumbnailReadinessConfig::from_export(&serde_json::to_vec(&export).unwrap())
                    .is_none()
            );
        }
    }

    #[test]
    fn checks_simple_mime_values_against_the_current_inline_list() {
        let inline = ["image/jpeg", "image/avif", "image/webp"];
        for value in [None, Some(""), Some("IMAGE/jpeg"), Some("image/avif")] {
            assert_eq!(transcode_required(value, &inline), Some(false));
        }
        for value in ["image/heic", "image/tiff", "image/vnd.example+image"] {
            assert_eq!(transcode_required(Some(value), &inline), Some(true));
        }
        assert_eq!(
            transcode_required(Some("image/tiff"), &["image/tiff"]),
            Some(false)
        );
        assert_eq!(
            transcode_required(Some("IMAGE/TIFF"), &["IMAGE/TIFF"]),
            Some(true),
        );
        for value in [
            "image/jpeg; charset=utf-8",
            "image/jpeg ",
            "image / jpeg",
            "invalid",
            "image/jpeg/extra",
            "image/",
            "/jpeg",
            "image/K",
            "image/jpeg\n",
        ] {
            assert_eq!(transcode_required(Some(value), &inline), None);
        }
    }

    #[test]
    fn leaves_unknown_metadata_for_django() {
        let still = webp(840, 560, false);
        for (field, invalid) in [
            ("width", json!(1.5)),
            ("height", json!(false)),
            ("content_type", Value::Null),
            ("animated", json!(1)),
            ("max_width", json!(u64::MAX)),
            ("unexpected", json!(0)),
        ] {
            let mut invalid_row = row(&still);
            invalid_row[field] = invalid;
            assert_eq!(
                complete_from_metadata(&json!([invalid_row]), vec![still.clone()], None, 1, 1, 1),
                None,
            );
        }
        assert_eq!(
            complete_from_metadata(&Value::Null, vec![still], None, 1, 1, 1),
            None
        );
    }
}
