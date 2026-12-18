use crate::app_server::UsageSnapshot;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const CACHE_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheFile {
    version: u32,
    snapshots: HashMap<String, UsageSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed_emails: Option<Vec<u8>>,
}

#[derive(Clone)]
pub struct UsageCache(std::sync::Arc<tokio::sync::Mutex<CacheState>>);

struct CacheState {
    snapshots: HashMap<String, UsageSnapshot>,
    scheduled: bool,
    dirty: bool,
}

impl CacheState {
    fn persist(&mut self, dir: &Path) -> Result<(), String> {
        if self.dirty {
            write_cache(dir, &self.snapshots)?;
            self.dirty = false;
        }
        Ok(())
    }
}

impl UsageCache {
    pub fn load(data_dir: &Path) -> Self {
        Self(std::sync::Arc::new(tokio::sync::Mutex::new(CacheState {
            snapshots: load_snapshots(data_dir),
            scheduled: false,
            dirty: false,
        })))
    }

    pub async fn all(&self) -> HashMap<String, UsageSnapshot> {
        self.0.lock().await.snapshots.clone()
    }

    pub async fn store(
        &self,
        data_dir: &Path,
        account_id: String,
        mut snapshot: UsageSnapshot,
    ) -> Result<UsageSnapshot, String> {
        if snapshot.account_id != account_id {
            return Err("额度快照与账号不一致，已拒绝缓存".into());
        }
        let mut state = self.0.lock().await;
        if let Some(current) = state.snapshots.get(&account_id) {
            if current.captured_at > snapshot.captured_at {
                return Ok(snapshot);
            }
            if let (Some(previous), Some(account)) = (&current.account, &mut snapshot.account)
                && account.email.is_none()
                && account.display_email.is_none()
            {
                account.email.clone_from(&previous.email);
                account.display_email.clone_from(&previous.display_email);
            }
            if snapshot.reset_credits_skipped && current.reset_credits_available.is_some() {
                snapshot.reset_credits_available = current.reset_credits_available;
                snapshot.reset_credits_checked_at = current
                    .reset_credits_checked_at
                    .or(Some(current.captured_at));
            }
        }
        state.snapshots.insert(account_id, snapshot.clone());
        state.dirty = true;
        if !state.scheduled {
            state.scheduled = true;
            let cache = self.clone();
            let dir = data_dir.to_owned();
            // Never delay the account result or hold a query slot while waiting for a batch.
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                let mut state = cache.0.lock().await;
                state.scheduled = false;
                let _ = state.persist(&dir);
            });
        }
        Ok(snapshot)
    }

    pub async fn flush(&self, dir: &Path) -> Result<(), String> {
        self.0.lock().await.persist(dir)
    }

    pub async fn remove(&self, data_dir: &Path, account_id: &str) -> Result<(), String> {
        let mut state = self.0.lock().await;
        state.snapshots.remove(account_id);
        state.dirty = true;
        state.persist(data_dir)
    }
}

fn load_snapshots(data_dir: &Path) -> HashMap<String, UsageSnapshot> {
    read_cache(data_dir).unwrap_or_default()
}

fn read_cache(data_dir: &Path) -> Result<HashMap<String, UsageSnapshot>, String> {
    let path = cache_path(data_dir);
    if !path.exists() {
        return Ok(HashMap::new());
    }
    let bytes = fs::read(&path).map_err(|error| format!("无法读取额度缓存：{error}"))?;
    let cache: CacheFile =
        serde_json::from_slice(&bytes).map_err(|error| format!("额度缓存损坏：{error}"))?;
    if cache.version != CACHE_VERSION {
        return Err(format!("不支持的额度缓存版本：{}", cache.version));
    }
    // Older caches and caches copied from a different Windows profile still provide quotas.
    let mut emails: HashMap<String, String> = cache
        .sealed_emails
        .and_then(|bytes| crate::vault::unprotect(&bytes).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    Ok(cache
        .snapshots
        .into_iter()
        .filter_map(|(id, mut snapshot)| {
            // v0.5 caches were already keyed by the hashed account ID.
            if snapshot.account_id.is_empty() {
                snapshot.account_id = id.clone();
            }
            if let Some(account) = &mut snapshot.account {
                account.display_email = emails.remove(&id);
            }
            (snapshot.account_id == id).then_some((id, snapshot))
        })
        .collect())
}

fn write_cache(data_dir: &Path, snapshots: &HashMap<String, UsageSnapshot>) -> Result<(), String> {
    let mut snapshots = snapshots.clone();
    let mut emails = HashMap::new();
    for (id, snapshot) in &mut snapshots {
        if let Some(account) = snapshot.account.as_mut() {
            account.workspace_name = None;
            if let Some(email) = account.display_email.take() {
                emails.insert(id, email);
            }
        }
    }
    let sealed_emails = if emails.is_empty() {
        None
    } else {
        crate::vault::protect(&serde_json::to_vec(&emails).map_err(|e| e.to_string())?).ok()
    };
    let bytes = serde_json::to_vec(&CacheFile {
        version: CACHE_VERSION,
        snapshots,
        sealed_emails,
    })
    .map_err(|error| error.to_string())?;
    atomic_write(&cache_path(data_dir), &bytes)
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("usage-cache.json")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::io::Write;

    let parent = path
        .parent()
        .ok_or_else(|| "额度缓存没有父目录".to_string())?;
    fs::create_dir_all(parent).map_err(|error| format!("无法创建缓存目录：{error}"))?;
    let temp = parent.join(".usage-cache.json.tmp");
    if temp.exists() {
        fs::remove_file(&temp).map_err(|error| format!("无法清理旧缓存临时文件：{error}"))?;
    }
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .map_err(|error| format!("无法创建缓存临时文件：{error}"))?;
    file.write_all(bytes)
        .map_err(|error| format!("无法写入缓存临时文件：{error}"))?;
    file.sync_all()
        .map_err(|error| format!("无法同步缓存临时文件：{error}"))?;
    drop(file);

    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::GetLastError;
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        let source: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            let _ = fs::remove_file(&temp);
            return Err(format!("原子提交额度缓存失败：{code}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if path.exists() {
            fs::remove_file(path).map_err(|error| format!("无法更新额度缓存：{error}"))?;
        }
        fs::rename(&temp, path).map_err(|error| format!("无法提交额度缓存：{error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{AccountInfo, LimitWindow};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "codex-account-hub-cache-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn snapshot(captured_at: u64) -> UsageSnapshot {
        UsageSnapshot {
            account_id: "aaaaaaaaaaaaaaaaaaaaaaaa".into(),
            account: Some(AccountInfo {
                workspace_name: Some("private workspace".to_string()),
                account_type: Some("chatgpt".to_string()),
                email: Some("a***@example.com".to_string()),
                display_email: Some("alice@example.com".to_string()),
                plan_type: Some("plus".to_string()),
                subscription: None,
            }),
            primary: Some(LimitWindow {
                used_percent: Some(25.0),
                remaining_percent: Some(75.0),
                window_duration_mins: Some(300),
                resets_at: Some(1234),
            }),
            secondary: None,
            rate_limit_reached_type: None,
            reset_credits_available: Some(2),
            reset_credits_skipped: false,
            reset_credits_checked_at: None,
            groups: vec![],
            ordinary_usage_allowed: None,
            user_verified: false,
            workspace_verified: false,
            captured_at,
        }
    }

    #[test]
    fn round_trips_non_sensitive_usage_snapshots() {
        let dir = test_dir("roundtrip");
        let mut snapshots = HashMap::new();
        let mut usage = snapshot(42);
        usage.account.as_mut().unwrap().subscription = Some(crate::quota::Subscription {
            until: 1735689600,
            checked_at: None,
        });
        snapshots.insert(usage.account_id.clone(), usage);
        write_cache(&dir, &snapshots).unwrap();
        let loaded = read_cache(&dir).unwrap();
        assert_eq!(loaded["aaaaaaaaaaaaaaaaaaaaaaaa"].captured_at, 42);
        assert_eq!(
            loaded["aaaaaaaaaaaaaaaaaaaaaaaa"]
                .account
                .as_ref()
                .and_then(|account| account.subscription.as_ref())
                .map(|s| s.until),
            Some(1735689600)
        );
        let raw = fs::read_to_string(cache_path(&dir)).unwrap();
        assert!(!raw.contains("private workspace"));
        assert!(!raw.contains("alice@example.com"));
        #[cfg(windows)]
        assert_eq!(
            loaded["aaaaaaaaaaaaaaaaaaaaaaaa"]
                .account
                .as_ref()
                .unwrap()
                .display_email
                .as_deref(),
            Some("alice@example.com")
        );
        let mut legacy: serde_json::Value = serde_json::from_str(&raw).unwrap();
        legacy.as_object_mut().unwrap().remove("sealedEmails");
        fs::write(cache_path(&dir), legacy.to_string()).unwrap();
        let loaded = read_cache(&dir).unwrap();
        assert!(
            loaded["aaaaaaaaaaaaaaaaaaaaaaaa"]
                .account
                .as_ref()
                .unwrap()
                .display_email
                .is_none()
        );
        assert_eq!(
            loaded["aaaaaaaaaaaaaaaaaaaaaaaa"]
                .account
                .as_ref()
                .and_then(|account| account.email.as_deref()),
            Some("a***@example.com")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_email_only_reuses_the_same_accounts_cached_address() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let cache = UsageCache::load(dir.path());
            let first = snapshot(10);
            let id = first.account_id.clone();
            cache.store(dir.path(), id.clone(), first).await.unwrap();
            let mut next = snapshot(20);
            let account = next.account.as_mut().unwrap();
            account.email = None;
            account.display_email = None;
            let same = cache.store(dir.path(), id, next.clone()).await.unwrap();
            assert_eq!(
                same.account.unwrap().display_email.as_deref(),
                Some("alice@example.com")
            );
            next.account_id = "other".into();
            let other = cache.store(dir.path(), "other".into(), next).await.unwrap();
            assert!(other.account.unwrap().display_email.is_none());
        });
    }

    #[test]
    fn lightweight_queries_keep_only_this_accounts_last_confirmed_credits() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let cache = UsageCache::load(dir.path());
            let id = snapshot(10).account_id;
            cache
                .store(dir.path(), id.clone(), snapshot(10))
                .await
                .unwrap();
            let mut light = snapshot(20);
            light.reset_credits_available = None;
            light.reset_credits_skipped = true;
            for t in [20, 30] {
                light.captured_at = t;
                let s = cache
                    .store(dir.path(), id.clone(), light.clone())
                    .await
                    .unwrap();
                assert_eq!(
                    (s.reset_credits_available, s.reset_credits_checked_at),
                    (Some(2), Some(10))
                );
            }
            cache.flush(dir.path()).await.unwrap();
            assert_eq!(
                read_cache(dir.path()).unwrap()[&id].reset_credits_checked_at,
                Some(10)
            );
            light.account_id = "other".into();
            assert_eq!(
                cache
                    .store(dir.path(), "other".into(), light)
                    .await
                    .unwrap()
                    .reset_credits_available,
                None
            );
            for value in [Some(0), None] {
                let mut full = snapshot(40);
                full.reset_credits_available = value;
                let s = cache.store(dir.path(), id.clone(), full).await.unwrap();
                assert_eq!(
                    (s.reset_credits_available, s.reset_credits_checked_at),
                    (value, None)
                );
            }
        });
    }

    #[test]
    fn batches_results_and_does_not_resurrect_deleted_entries() {
        tauri::async_runtime::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let cache = UsageCache::load(dir.path());
            let a = snapshot(10);
            let mut b = snapshot(11);
            b.account_id = "bbbbbbbbbbbbbbbbbbbbbbbb".into();
            for s in [a.clone(), b.clone()] {
                cache
                    .store(dir.path(), s.account_id.clone(), s)
                    .await
                    .unwrap();
            }
            assert!(cache.0.lock().await.scheduled);
            assert_eq!(cache.all().await.len(), 2);
            cache.remove(dir.path(), &a.account_id).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(260)).await;
            let loaded = read_cache(dir.path()).unwrap();
            assert!(!loaded.contains_key(&a.account_id));
            assert_eq!(loaded[&b.account_id].captured_at, 11);
        });
    }

    #[test]
    fn ignores_corrupt_cache_at_startup() {
        let dir = test_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        fs::write(cache_path(&dir), b"not-json").unwrap();
        assert!(load_snapshots(&dir).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrates_legacy_snapshot_ids_and_drops_mismatched_entries() {
        let dir = test_dir("identity-migration");
        fs::create_dir_all(&dir).unwrap();
        let mut legacy = serde_json::to_value(snapshot(42)).unwrap();
        for field in [
            "accountId",
            "groups",
            "resetCreditsCheckedAt",
            "resetCreditsSkipped",
        ] {
            legacy.as_object_mut().unwrap().remove(field);
        }
        fs::write(cache_path(&dir), serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "snapshots": { "aaaaaaaaaaaaaaaaaaaaaaaa": legacy, "bbbbbbbbbbbbbbbbbbbbbbbb": snapshot(43) }
        })).unwrap()).unwrap();
        let loaded = read_cache(&dir).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded["aaaaaaaaaaaaaaaaaaaaaaaa"].account_id,
            "aaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refuses_to_cache_usage_under_a_different_account() {
        tauri::async_runtime::block_on(async {
            let dir = test_dir("wrong-account");
            let cache = UsageCache::load(&dir);
            assert!(
                cache
                    .store(&dir, "bbbbbbbbbbbbbbbbbbbbbbbb".into(), snapshot(42))
                    .await
                    .is_err()
            );
            assert!(cache.all().await.is_empty());
            assert!(!cache_path(&dir).exists());
        });
    }

    #[test]
    fn does_not_replace_a_newer_snapshot_with_an_older_one() {
        tauri::async_runtime::block_on(async {
            let dir = test_dir("ordering");
            let cache = UsageCache::load(&dir);
            let account_id = "aaaaaaaaaaaaaaaaaaaaaaaa".to_string();
            cache
                .store(&dir, account_id.clone(), snapshot(100))
                .await
                .unwrap();
            cache
                .store(&dir, account_id.clone(), snapshot(50))
                .await
                .unwrap();
            assert_eq!(cache.all().await[&account_id].captured_at, 100);
            cache.flush(&dir).await.unwrap();
            fs::remove_dir_all(dir).unwrap();
        });
    }
}
