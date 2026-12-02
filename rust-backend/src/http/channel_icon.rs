//! Select a versioned icon after applying the existing channel access gate.

use super::channel_metadata::channel_metadata_visible;
use tokio_postgres::{Error, GenericClient};

const AUTHENTICATED_ICON: &str = concat!(
    "WITH RECURSIVE actor AS (
        SELECT id, realm_id, role FROM zulip.zerver_userprofile
         WHERE id = $1 AND realm_id = $2 AND is_active
    ), member_groups(id) AS (
        SELECT m.user_group_id FROM zulip.zerver_usergroupmembership AS m
          JOIN actor ON actor.id = m.user_profile_id AND actor.role <> 600
        UNION
        SELECT relation.supergroup_id FROM zulip.zerver_groupgroupmembership AS relation
          JOIN member_groups AS g ON g.id = relation.subgroup_id
    )
    SELECT s.icon_key::text
      FROM zulip.zerver_stream AS s CROSS JOIN actor
     WHERE s.realm_id = actor.realm_id AND s.id = $3 AND ",
    channel_metadata_visible!()
);

#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    InvalidChannel,
    AuthenticationRequired,
    NotFound,
    Selected { key: String, path: String },
}

/// Metadata access also covers an archived channel the actor can see.
/// Missing and inaccessible channels do not reveal an icon key.
pub async fn read_authenticated_icon(
    db: &impl GenericClient,
    actor: i32,
    realm: i32,
    channel: i64,
    version: Option<&str>,
) -> Result<Selection, Error> {
    let Some(row) = db
        .query_opt(AUTHENTICATED_ICON, &[&actor, &realm, &channel])
        .await?
    else {
        return Ok(Selection::InvalidChannel);
    };
    Ok(select_key(row.try_get(0)?, realm, channel, version))
}

fn select_key(key: Option<String>, realm: i32, channel: i64, version: Option<&str>) -> Selection {
    let Some(key) = key else {
        return Selection::NotFound;
    };
    if version.is_some_and(|version| version != key) {
        return Selection::NotFound;
    }
    let path = format!("channel-icons/{realm}/{channel}/{key}.png");
    Selection::Selected { key, path }
}

const SPECTATOR_ICON: &str = "
    SELECT s.id, s.icon_key::text
      FROM zulip.zerver_realm AS r
      LEFT JOIN zulip.zerver_stream AS s ON s.realm_id = r.id AND s.id = $2 AND s.is_web_public
     WHERE r.id = $1 AND NOT r.deactivated AND r.enable_spectator_access AND r.plan_type <> 2";

/// Only the anonymous browser alias uses this gate. A valid public channel
/// can have a missing or stale icon, distinct from an ineligible channel.
pub async fn read_spectator_icon(
    db: &impl GenericClient,
    realm: i32,
    channel: i64,
    version: Option<&str>,
    server_public_streams: bool,
) -> Result<Selection, Error> {
    if !server_public_streams {
        return Ok(Selection::AuthenticationRequired);
    }
    let Some(row) = db.query_opt(SPECTATOR_ICON, &[&realm, &channel]).await? else {
        return Ok(Selection::AuthenticationRequired);
    };
    if row.try_get::<_, Option<i64>>(0)?.is_none() {
        return Ok(Selection::InvalidChannel);
    }
    Ok(select_key(row.try_get(1)?, realm, channel, version))
}

#[cfg(target_os = "linux")]
mod local {
    use std::{
        ffi::CString,
        fs::File,
        io::{self, Read},
        os::fd::{AsRawFd, FromRawFd},
        path::Path,
    };

    pub struct LocalIcons {
        root: File,
        max_bytes: u64,
    }

    impl LocalIcons {
        pub fn open(root: &Path, max_bytes: u64) -> io::Result<Self> {
            if !root.is_absolute() || max_bytes == 0 || max_bytes > 16 * 1024 * 1024 {
                return Err(invalid());
            }
            let root = File::open(root)?;
            if !root.metadata()?.is_dir() {
                return Err(invalid());
            }
            Ok(Self { root, max_bytes })
        }

        /// Resolve only a UUID-derived filename below the configured root.
        /// Intermediate directories and the object itself are opened without
        /// following symbolic links and stay anchored to their descriptors.
        pub fn read(&self, realm: i32, channel: i64, key: &str) -> io::Result<Vec<u8>> {
            if realm <= 0 || channel <= 0 || !canonical_uuid(key) {
                return Err(invalid());
            }
            let files = open_child(&self.root, "files", true)?;
            let icons = open_child(&files, "channel-icons", true)?;
            let realm = open_child(&icons, &realm.to_string(), true)?;
            let channel = open_child(&realm, &channel.to_string(), true)?;
            let file = open_child(&channel, &format!("{key}.png"), false)?;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.len() > self.max_bytes {
                return Err(invalid());
            }
            let mut out = Vec::with_capacity(meta.len() as usize);
            file.take(self.max_bytes + 1).read_to_end(&mut out)?;
            if out.len() as u64 > self.max_bytes {
                return Err(invalid());
            }
            Ok(out)
        }
    }

    fn canonical_uuid(key: &str) -> bool {
        key.len() == 36
            && key.bytes().enumerate().all(|(i, value)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    value == b'-'
                } else {
                    value.is_ascii_digit() || (b'a'..=b'f').contains(&value)
                }
            })
    }

    fn invalid() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid local channel icon")
    }

    fn open_child(parent: &File, name: &str, directory: bool) -> io::Result<File> {
        let name = CString::new(name).map_err(|_| invalid())?;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | if directory {
                libc::O_DIRECTORY
            } else {
                libc::O_NONBLOCK
            };
        // SAFETY: parent is an owned open descriptor and name is a
        // NUL-terminated CString valid for the duration of this call.
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful openat returns a new descriptor owned here.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

#[cfg(target_os = "linux")]
pub use local::LocalIcons;

pub struct Rehearsal {
    #[cfg(target_os = "linux")]
    pub local: LocalIcons,
    pub server_public_streams: bool,
}
