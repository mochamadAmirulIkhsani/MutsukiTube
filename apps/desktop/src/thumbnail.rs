use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use sha2::{Digest, Sha256};

const MAX_MEM_ENTRIES: usize = 256;
const MAX_MEM_BYTES: usize = 24 * 1024 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

struct ThumbMemCache {
    order: VecDeque<String>,
    entries: HashMap<String, Vec<u8>>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl ThumbMemCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            order: VecDeque::new(),
            entries: HashMap::new(),
            total_bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, data: Vec<u8>) {
        if data.len() > self.max_bytes || self.max_entries == 0 {
            return;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
            self.order.retain(|existing| existing != &key);
        }
        while self.entries.len() >= self.max_entries
            || self.total_bytes.saturating_add(data.len()) > self.max_bytes
        {
            let Some(oldest_key) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.len());
            }
        }
        self.total_bytes += data.len();
        self.order.push_back(key.clone());
        self.entries.insert(key, data);
    }
}

fn mem_cache() -> &'static Mutex<ThumbMemCache> {
    static CACHE: OnceLock<Mutex<ThumbMemCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ThumbMemCache::new(MAX_MEM_ENTRIES, MAX_MEM_BYTES)))
}

fn cache_dir() -> Option<PathBuf> {
    let mut path = dirs::cache_dir()?;

    path.push("MutsukiTube");
    path.push("thumbnails");

    Some(path)
}

fn cache_file_name(url: &str) -> String {
    let mut hasher = Sha256::new();

    hasher.update(url.as_bytes());

    let hash = hasher.finalize();

    format!("{}.img", hex::encode(hash))
}

fn cache_path(url: &str) -> Option<PathBuf> {
    let mut dir = cache_dir()?;

    dir.push(cache_file_name(url));

    Some(dir)
}

async fn read_cache(path: &Path) -> Option<Vec<u8>> {
    tokio::fs::read(path).await.ok()
}

async fn save_cache_atomic(path: &Path, data: &[u8]) {
    let Some(parent) = path.parent() else {
        return;
    };

    if tokio::fs::create_dir_all(parent).await.is_err() {
        return;
    }

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(
        "{}.tmp.{pid}.{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("thumb")
    );
    let tmp_path = parent.join(tmp_name);

    if tokio::fs::write(&tmp_path, data).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return;
    }

    if tokio::fs::rename(&tmp_path, path).await.is_err() {
        // On Windows rename fails if a concurrent task already wrote the target.
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }
}

pub async fn download_thumbnail(url: &str) -> Option<Vec<u8>> {
    if url.is_empty() {
        return None;
    }

    if let Ok(cache) = mem_cache().lock()
        && let Some(data) = cache.get(url)
    {
        return Some(data);
    }

    let cache_path = cache_path(url);

    if let Some(path) = cache_path.as_ref()
        && let Some(data) = read_cache(path).await
    {
        if let Ok(mut cache) = mem_cache().lock() {
            cache.insert(url.to_string(), data.clone());
        }
        return Some(data);
    }

    let response = http_client().get(url).send().await.ok()?;

    if !response.status().is_success() {
        return None;
    }

    let bytes = response.bytes().await.ok()?;

    let data = bytes.to_vec();

    if let Ok(mut cache) = mem_cache().lock() {
        cache.insert(url.to_string(), data.clone());
    }

    if let Some(path) = cache_path {
        save_cache_atomic(&path, &data).await;
    }

    Some(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_cache_evicts_oldest_when_entry_or_byte_limit_exceeded() {
        let mut by_count = ThumbMemCache::new(2, 1024);
        by_count.insert("a".into(), vec![1; 10]);
        by_count.insert("b".into(), vec![2; 10]);
        by_count.insert("c".into(), vec![3; 10]);
        assert!(by_count.get("a").is_none());
        assert_eq!(by_count.get("b"), Some(vec![2; 10]));
        assert_eq!(by_count.get("c"), Some(vec![3; 10]));

        let mut by_bytes = ThumbMemCache::new(10, 25);
        by_bytes.insert("x".into(), vec![1; 10]);
        by_bytes.insert("y".into(), vec![2; 10]);
        by_bytes.insert("z".into(), vec![3; 10]);
        assert!(by_bytes.get("x").is_none());
        assert_eq!(by_bytes.total_bytes, 20);
        assert_eq!(by_bytes.get("z"), Some(vec![3; 10]));
    }

    #[test]
    fn atomic_disk_cache_roundtrip() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!(
            "mutsukitube_thumb_test_{}_{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("sample.img");
        let payload = b"fake-image-bytes".to_vec();

        rt.block_on(async {
            save_cache_atomic(&path, &payload).await;
            let loaded = read_cache(&path).await;
            assert_eq!(loaded, Some(payload.clone()));
            let _ = tokio::fs::remove_dir_all(&dir).await;
        });
    }
}
