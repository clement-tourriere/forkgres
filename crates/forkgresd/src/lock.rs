use std::{collections::HashMap, sync::Arc};

use tokio::sync::{Mutex, OwnedMutexGuard};

#[derive(Clone, Default)]
pub struct ProjectLocks {
    inner: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

impl ProjectLocks {
    pub async fn acquire(&self, project_id: &str) -> ProjectLockGuard {
        let project_mutex = {
            let mut map = self.inner.lock().await;
            map.entry(project_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };

        let guard = project_mutex.lock_owned().await;
        ProjectLockGuard { _guard: guard }
    }
}

pub struct ProjectLockGuard {
    _guard: OwnedMutexGuard<()>,
}
