//! Store the attachments for a single email delivery.

use std::{fmt::Write as _, io, path::Path, sync::Arc};

use tokio_postgres::{Error, Transaction};

use super::{DeliveryError, wire::Attachment};
use crate::http::{
    attachment_delete::Storage,
    attachment_upload::{Config, Input},
    realm_write::RealmWrite,
};

pub(in crate::http) struct Uploads {
    storage: Arc<Storage>,
    files: Vec<Uploaded>,
}

struct Uploaded {
    id: i64,
    path: String,
    input: Input,
}

pub(super) async fn prepare_delivery<'tx>(
    tx: Transaction<'tx>,
    storage: Option<&Path>,
    realm: i32,
    (actor, owner): (i32, i32),
    attachments: Vec<Attachment>,
) -> Result<Option<(Transaction<'tx>, Option<Uploads>)>, DeliveryError> {
    if attachments.is_empty() {
        return Ok(Some((tx, None)));
    }
    let Some(storage) = storage else {
        return Ok(None);
    };
    let write = RealmWrite::lock(tx, actor, realm).await?;
    if !write.has_actor() {
        return Ok(None);
    }
    let storage = Config::from_file(storage)?;
    let Some(uploads) =
        Uploads::prepare(&write.transaction, storage, realm, owner, attachments).await?
    else {
        return Ok(None);
    };
    Ok(Some((write.transaction, Some(uploads))))
}

pub(in crate::http) async fn commit(
    tx: Transaction<'_>,
    realm: i32,
    uploads: Option<Uploads>,
) -> Result<(), DeliveryError> {
    if let Some(uploads) = uploads {
        uploads.commit(tx, realm).await?;
    } else {
        tx.commit().await?;
    }
    Ok(())
}

impl Uploads {
    async fn prepare(
        tx: &Transaction<'_>,
        config: Config,
        realm: i32,
        owner: i32,
        attachments: Vec<Attachment>,
    ) -> Result<Option<Self>, Error> {
        let mut files = Vec::with_capacity(attachments.len());
        for Attachment {
            filename,
            mime,
            data,
        } in attachments
        {
            if data.len() > config.max_file_bytes {
                return Ok(None);
            }
            let Some(input) = Input::from_email(filename, &mime, data) else {
                return Ok(None);
            };
            let path = input.email_path(realm);
            let Some(stored) = input.insert(tx, owner, realm, &path).await? else {
                return Ok(None);
            };
            files.push(Uploaded {
                id: stored.id,
                path,
                input,
            });
        }
        Ok(Some(Self {
            storage: config.storage,
            files,
        }))
    }

    pub(super) fn links(&self) -> String {
        let mut links = String::from("\n\n");
        for Uploaded { path, input, .. } in &self.files {
            links.push('[');
            for ch in input.filename().chars() {
                if matches!(
                    ch,
                    '[' | ']' | '\\' | '<' | '>' | '*' | '_' | '`' | '~' | '@'
                ) {
                    links.push('\\');
                }
                links.push(ch);
            }
            writeln!(links, "](/user_uploads/{path})").expect("writing to String");
        }
        links.pop();
        links
    }

    pub(in crate::http) fn matches(&self, attachments: &[i64]) -> bool {
        self.files
            .iter()
            .map(|file| file.id)
            .eq(attachments.iter().copied())
    }

    async fn commit(self, tx: Transaction<'_>, realm: i32) -> Result<(), DeliveryError> {
        self.storage.invalidate(realm).await?;
        let mut files = tokio::task::spawn_blocking(move || self.stage()).await??;
        // Leaving files in place when the commit outcome is unknown avoids
        // publishing a message with missing attachments.
        files.keep = true;
        if let Err(error) = tx.commit().await {
            files.keep = error.as_db_error().is_none();
            return Err(error.into());
        }
        if let Err(error) = files.storage.invalidate(realm).await {
            eprintln!("Could not invalidate attachment usage after email delivery: {error}");
        }
        Ok(())
    }

    fn stage(self) -> io::Result<Staged> {
        let mut staged = Staged {
            storage: self.storage,
            paths: Vec::with_capacity(self.files.len()),
            keep: false,
        };
        for Uploaded { path, input, .. } in self.files {
            input.save_local(&staged.storage, &path)?;
            staged.paths.push(path);
        }
        Ok(staged)
    }
}

struct Staged {
    storage: Arc<Storage>,
    paths: Vec<String>,
    keep: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for path in &self.paths {
            let result = self
                .storage
                .root()
                .plan_delete(&format!("files/{path}"))
                .and_then(|deletion| deletion.remove());
            if let Err(error) = result {
                eprintln!("Could not remove a staged email attachment: {error}");
            }
        }
    }
}
