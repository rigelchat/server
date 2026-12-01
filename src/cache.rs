use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SESSION_CACHE_SHARDS: usize = 8;
const SESSION_CACHE_MAX_PER_SHARD: usize = 1_250;
const SESSION_CACHE_TTL: Duration = Duration::from_secs(30);

const TYPING_CACHE_MAX_ENTRIES: usize = 10_000;
const TYPING_DEBOUNCE_WINDOW: Duration = Duration::from_secs(4);

const GUILD_SIZE_CACHE_MAX_ENTRIES: usize = 4_096;
const GUILD_SIZE_CACHE_TTL: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct CachedSession {
    user_id: String,
    is_bot: bool,
    last_active_ms: u64,
    cached_at: Instant,
}

#[derive(Clone)]
pub struct SessionCache {
    shards: Arc<[Mutex<HashMap<String, CachedSession>>; SESSION_CACHE_SHARDS]>,
}

impl Default for SessionCache {
    fn default() -> Self {
        Self {
            shards: Arc::new(std::array::from_fn(|_| Mutex::new(HashMap::new()))),
        }
    }
}

impl SessionCache {
    fn shard_index(key: &str) -> usize {
        let mut h = DefaultHasher::new();
        key.hash(&mut h);
        (h.finish() as usize) % SESSION_CACHE_SHARDS
    }

    pub fn get(&self, session_id: &str, user_id: &str) -> Option<(bool, u64)> {
        let idx = Self::shard_index(session_id);
        let mut map = self.shards[idx].lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        match map.get(session_id) {
            Some(entry)
                if entry.user_id == user_id
                    && now.saturating_duration_since(entry.cached_at) < SESSION_CACHE_TTL =>
            {
                Some((entry.is_bot, entry.last_active_ms))
            }
            Some(_) => {
                map.remove(session_id);
                None
            }
            None => None,
        }
    }

    pub fn insert(&self, session_id: String, user_id: String, is_bot: bool, last_active_ms: u64) {
        let idx = Self::shard_index(&session_id);
        let mut map = self.shards[idx].lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if map.len() >= SESSION_CACHE_MAX_PER_SHARD && !map.contains_key(&session_id) {
            map.retain(|_, v| now.saturating_duration_since(v.cached_at) < SESSION_CACHE_TTL);
            if map.len() >= SESSION_CACHE_MAX_PER_SHARD {
                let to_evict = (map.len() / 4).max(1);
                let mut entries: Vec<(String, Instant)> =
                    map.iter().map(|(k, v)| (k.clone(), v.cached_at)).collect();
                entries.sort_unstable_by_key(|(_, ts)| *ts);
                for (k, _) in entries.into_iter().take(to_evict) {
                    map.remove(&k);
                }
            }
        }
        map.insert(
            session_id,
            CachedSession {
                user_id,
                is_bot,
                last_active_ms,
                cached_at: now,
            },
        );
    }

    pub fn mark_touched(&self, session_id: &str, now_ms: u64) {
        let idx = Self::shard_index(session_id);
        let mut map = self.shards[idx].lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = map.get_mut(session_id) {
            entry.last_active_ms = now_ms;
            entry.cached_at = Instant::now();
        }
    }

    pub fn invalidate_session(&self, session_id: &str) {
        let idx = Self::shard_index(session_id);
        let mut map = self.shards[idx].lock().unwrap_or_else(|e| e.into_inner());
        map.remove(session_id);
    }

    pub fn invalidate_user(&self, user_id: &str) {
        for shard in self.shards.iter() {
            let mut map = shard.lock().unwrap_or_else(|e| e.into_inner());
            map.retain(|_, v| v.user_id != user_id);
        }
    }
}

#[derive(Clone, Default)]
pub struct TypingCache {
    inner: Arc<Mutex<HashMap<(String, String), Instant>>>,
}

impl TypingCache {
    pub fn should_broadcast(&self, channel_id: &str, user_id: &str) -> bool {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let key = (channel_id.to_string(), user_id.to_string());
        if let Some(&last) = map.get(&key)
            && now.saturating_duration_since(last) < TYPING_DEBOUNCE_WINDOW
        {
            return false;
        }
        if map.len() >= TYPING_CACHE_MAX_ENTRIES && !map.contains_key(&key) {
            map.retain(|_, &mut ts| now.saturating_duration_since(ts) < TYPING_DEBOUNCE_WINDOW);
            if map.len() >= TYPING_CACHE_MAX_ENTRIES {
                let to_evict = (map.len() / 4).max(1);
                let mut oldest: Vec<((String, String), Instant)> =
                    map.iter().map(|(k, &ts)| (k.clone(), ts)).collect();
                oldest.sort_unstable_by_key(|(_, ts)| *ts);
                for (k, _) in oldest.into_iter().take(to_evict) {
                    map.remove(&k);
                }
            }
        }
        map.insert(key, now);
        true
    }
}

#[derive(Clone, Default)]
pub struct GuildSizeCache {
    inner: Arc<Mutex<HashMap<String, (usize, Instant)>>>,
}

impl GuildSizeCache {
    pub fn get(&self, guild_id: &str) -> Option<usize> {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        match map.get(guild_id).copied() {
            Some((count, ts)) if now.saturating_duration_since(ts) < GUILD_SIZE_CACHE_TTL => {
                Some(count)
            }
            Some(_) => {
                map.remove(guild_id);
                None
            }
            None => None,
        }
    }

    pub fn insert(&self, guild_id: String, count: usize) {
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if map.len() >= GUILD_SIZE_CACHE_MAX_ENTRIES && !map.contains_key(&guild_id) {
            map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) < GUILD_SIZE_CACHE_TTL);
            if map.len() >= GUILD_SIZE_CACHE_MAX_ENTRIES {
                map.clear();
            }
        }
        map.insert(guild_id, (count, now));
    }
}

#[derive(Clone, Default)]
pub struct PendingRefreshSet {
    inner: Arc<Mutex<HashSet<String>>>,
}

impl PendingRefreshSet {
    pub fn mark_pending(&self, key: &str) -> bool {
        let mut set = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if set.contains(key) {
            return false;
        }
        set.insert(key.to_string());
        true
    }

    pub fn take(&self, key: &str) -> bool {
        let mut set = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        set.remove(key)
    }
}

#[derive(Clone, Default)]
pub struct RuntimeCaches {
    pub sessions: SessionCache,
    pub typing: TypingCache,
    pub guild_sizes: GuildSizeCache,
    pub pending_member_list_refreshes: PendingRefreshSet,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cache_validates_user_and_invalidates_cleanly() {
        let cache = SessionCache::default();
        cache.insert("s1".into(), "u1".into(), false, 1_000);
        cache.insert("s2".into(), "u1".into(), false, 2_000);
        cache.insert("s3".into(), "u2".into(), true, 3_000);

        assert_eq!(cache.get("s1", "u1"), Some((false, 1_000)));
        assert_eq!(cache.get("s1", "u2"), None);
        cache.insert("s1".into(), "u1".into(), false, 1_000);
        cache.mark_touched("s1", 5_000);
        assert_eq!(cache.get("s1", "u1"), Some((false, 5_000)));

        cache.invalidate_session("s1");
        assert_eq!(cache.get("s1", "u1"), None);
        assert_eq!(cache.get("s2", "u1"), Some((false, 2_000)));

        cache.invalidate_user("u1");
        assert_eq!(cache.get("s2", "u1"), None);
        assert_eq!(cache.get("s3", "u2"), Some((true, 3_000)));
    }

    #[test]
    fn typing_cache_debounces_repeated_signals_per_channel_user() {
        let cache = TypingCache::default();
        assert!(cache.should_broadcast("ch1", "u1"));
        assert!(!cache.should_broadcast("ch1", "u1"));
        assert!(cache.should_broadcast("ch1", "u2"));
        assert!(cache.should_broadcast("ch2", "u1"));
    }

    #[test]
    fn guild_size_cache_stores_and_reads_counts() {
        let cache = GuildSizeCache::default();
        assert_eq!(cache.get("g1"), None);
        cache.insert("g1".into(), 420);
        assert_eq!(cache.get("g1"), Some(420));
    }
}
