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

/// Whether the readiness check needs an additional transcoded thumbnail.
///
/// The inline MIME list comes from the same configuration as Django. Only
/// simple MIME values are evaluated here. Parameters, whitespace and legacy
/// header forms must still use Django's header parser. This does not decide
/// how to decode or serve the uploaded file.
#[cfg(any(feature = "http", feature = "python"))]
pub fn transcode_required(content_type: Option<&str>, inline_mime: &[&str]) -> Option<bool> {
    let Some(content_type) = content_type.filter(|value| !value.is_empty()) else {
        return Some(false);
    };
    let (main, sub) = content_type.split_once('/')?;
    let simple_token = |token: &str| {
        !token.is_empty()
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
    };
    if !simple_token(main) || !simple_token(sub) {
        return None;
    }
    let normalized = content_type.to_ascii_lowercase();
    Some(
        !inline_mime
            .iter()
            .any(|inline| inline == &normalized.as_str()),
    )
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
                transcode_required(Some(kind), &[]).is_some()
                    && kind.bytes().all(|byte| !byte.is_ascii_uppercase())
                    && !kind.is_empty()
            }))
        .then_some(config)
    }

    pub fn ready(
        &self,
        metadata: &serde_json::Value,
        content_type: Option<&str>,
        frames: i64,
        original_width: i64,
        original_height: i64,
    ) -> Option<bool> {
        let inline: Vec<_> = self.inline_mime.iter().map(String::as_str).collect();
        let transcode = transcode_required(content_type, &inline)?.then(|| self.transcode.clone());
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
    let rows = metadata.as_array()?;
    let variants = rows
        .iter()
        .map(|row| {
            let row = row.as_object()?;
            if row.len() != 8 {
                return None;
            }
            // Physical dimensions, size and MIME are validated but are not variant keys.
            for field in ["width", "height", "byte_size"] {
                row.get(field)?.as_i64()?;
            }
            row.get("content_type")?.as_str()?;
            Some(FormatKey {
                extension: row.get("extension")?.as_str()?.to_owned(),
                width: row.get("max_width")?.as_i64()?,
                height: row.get("max_height")?.as_i64()?,
                animated: row.get("animated")?.as_bool()?,
            })
        })
        .collect::<Option<HashSet<_>>>()?;
    Some(complete(
        &variants,
        normal,
        transcode,
        frames,
        original_width >= original_height,
    ))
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
        assert_eq!(
            policy.ready(&json!([]), Some("image/jpeg; legacy=yes"), 1, 25, 50),
            None
        );

        for (field, invalid) in [
            ("schema_version", json!(2)),
            ("normal", json!([])),
            ("inline_mime", json!([""])),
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
