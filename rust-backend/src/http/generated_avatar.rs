//! Local storage of the two server-generated default avatar sizes.

use std::{io, sync::Arc};

use sdenticon::{Hash, Icon, Input, Lightness, Style};

use super::{
    avatar_upload, local_images, local_storage::LocalStorage, own_profile::ProfileReadRehearsal,
    own_profile_presentation::AvatarUploadUrls,
};
use crate::local_image_resize::{Shape, render_first_frame};

pub(super) struct GeneratedAvatars {
    root: Arc<LocalStorage>,
    salt: String,
}

impl GeneratedAvatars {
    pub(super) fn for_local_storage(
        upload: &local_images::Config,
        profiles: &ProfileReadRehearsal,
    ) -> Option<Self> {
        (profiles.public_upload_root.is_none()
            && !profiles.storage_salt.is_empty()
            && local_images::available())
        .then(|| Self {
            root: Arc::clone(&upload.storage),
            salt: profiles.storage_salt.clone(),
        })
    }

    pub(super) fn url(&self, user: i32, realm: i32, version: i16) -> String {
        AvatarUploadUrls::Local
            .stored(user, realm, version, &self.salt)
            .expect("generated avatars use a nonempty local storage salt")
    }

    pub(super) async fn save(
        &self,
        user: i32,
        realm: i32,
        realm_uuid: &str,
        version: i16,
    ) -> io::Result<String> {
        let seed = format!("{realm_uuid}:{user}");
        let images = tokio::task::spawn_blocking(move || {
            let lightness = Lightness { lo: 0.3, hi: 0.7 };
            let style = Style {
                color_lightness: lightness,
                grayscale_lightness: lightness,
                padding: 0.0,
                ..Style::default()
            };
            let hash = Hash::new(Input::Value(&seed));
            let render = |size| {
                let svg = Icon::with_style(&hash, size, &style).to_svg();
                render_first_frame(svg.as_bytes(), Shape::Square(size as i32))
                    .ok_or_else(|| io::Error::other("could not render generated avatar"))
            };
            Ok::<_, io::Error>([
                ("small", render(100)?.into()),
                ("medium", render(500)?.into()),
            ])
        })
        .await??;
        let relative = crate::avatar_storage::base_path(user, version, realm, &self.salt);
        avatar_upload::save_images(Arc::clone(&self.root), relative, images, true).await?;
        Ok(self.url(user, realm, version))
    }
}
