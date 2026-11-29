use std::path::PathBuf;

use tokio::fs::{File, create_dir_all, read, remove_file, rename, write};
use tracing::{debug, info};
use uuid::Uuid;

use crate::{actor::ActorId, persistence::PersistentStorage};

/// Stores snapshots in a caller-provided directory, isolated per instance.
pub struct ProjectDirStorage {
    root: PathBuf,
}

impl ProjectDirStorage {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        info!(dir = % root.display(), "initialized project dir storage");

        Self { root }
    }

    fn snapshot_path(&self, id: &ActorId) -> PathBuf {
        let mut path = self.root.clone();

        path.push(id.to_string());

        path
    }
}

impl PersistentStorage for ProjectDirStorage {
    async fn try_read(&self, id: ActorId) -> Result<Vec<u8>, anyhow::Error> {
        let path = self.snapshot_path(&id);

        Ok(read(&path).await?)
    }

    async fn try_write(&self, id: ActorId, bytes: Vec<u8>) -> Result<(), anyhow::Error> {
        let path = self.snapshot_path(&id);
        let parent = path.parent().unwrap_or(&self.root);

        create_dir_all(parent).await?;

        let tmp_path = parent.join(format!(".{id}.{}.tmp", Uuid::new_v4()));
        let result = async {
            write(&tmp_path, bytes).await?;

            let file = File::options().write(true).open(&tmp_path).await?;

            file.sync_all().await?;
            drop(file);
            debug!(path = % path.display(), %id, "writing actor snapshot");

            rename(&tmp_path, &path).await
        }
        .await;

        if let Err(err) = result {
            let _ = remove_file(&tmp_path).await;

            return Err(err.into());
        }

        Ok(())
    }
}
