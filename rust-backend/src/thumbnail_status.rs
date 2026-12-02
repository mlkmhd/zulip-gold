//! Pure thumbnail-readiness decisions for already-authorized, typed metadata.

use std::collections::HashSet;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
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
