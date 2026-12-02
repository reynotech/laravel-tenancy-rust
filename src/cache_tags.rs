//! Cache tags (`CacheTagsBootstrapper` in PHP).
//!
//! Laravel Rust's cache has no tags, so this is a small layer over any `Repository`, built the way
//! Laravel builds them: each tag has an id kept in the cache, an entry's key is made from the ids of
//! its tags, and flushing a tag throws its id away, which orphans every entry that was written under
//! it. Nothing is scanned or deleted; orphaned entries expire with their TTL.
//!
//! Over the `tenant` store everything is per tenant, tag ids included: flushing a tag inside a tenant
//! leaves the same tag of another tenant alone.
//!
//! ```ignore
//! let reports = tenancy::cache_tags(["reports", "daily"])?;
//! reports.put("totals", &totals, 1.hours()).await?;
//! let totals: Option<Totals> = reports.get("totals").await?;
//! tenancy::cache_tags(["reports"])?.flush().await?;   // gone, whatever other tags it had
//! ```

use laravel::cache::Repository;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::time::Duration;

/// A tag id has to outlast every entry written under it.
const TAG_TTL: Duration = Duration::from_secs(10 * 365 * 24 * 3600);

/// A set of tags over a cache store. Build one with [`cache_tags`] or [`cache_tags_on`].
#[derive(Clone)]
pub struct TaggedCache {
    store: Repository,
    /// Sorted and without duplicates, so `["a", "b"]` and `["b", "a"]` are the same set.
    tags: Vec<String>,
}

/// Tags over the default cache store.
pub fn cache_tags<I, S>(tags: I) -> laravel::Result<TaggedCache>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    TaggedCache::new(laravel::cache::manager().default_store()?, tags)
}

/// Tags over the named cache store.
pub fn cache_tags_on<I, S>(store: &str, tags: I) -> laravel::Result<TaggedCache>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    TaggedCache::new(laravel::cache::store(store)?, tags)
}

impl TaggedCache {
    fn new<I, S>(store: Repository, tags: I) -> laravel::Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut tags: Vec<String> = tags.into_iter().map(Into::into).collect();
        tags.sort();
        tags.dedup();
        if tags.is_empty() {
            return Err(crate::Error::InvalidCacheTag(String::new()).into());
        }
        if let Some(bad) = tags.iter().find(|tag| !valid_tag(tag)) {
            return Err(crate::Error::InvalidCacheTag(bad.chars().take(64).collect()).into());
        }
        Ok(Self { store, tags })
    }

    /// The tags, in the order they are kept (sorted).
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// An entry of these tags, if there is one.
    pub async fn get<T: DeserializeOwned>(&self, key: &str) -> laravel::Result<Option<T>> {
        self.store.get(&self.entry_key(key).await?).await
    }

    /// Whether these tags have an entry for `key`.
    pub async fn has(&self, key: &str) -> laravel::Result<bool> {
        self.store.has(&self.entry_key(key).await?).await
    }

    /// Keep a value under these tags for `ttl`.
    pub async fn put(
        &self,
        key: &str,
        value: impl Serialize,
        ttl: impl Into<laravel::time::ZonedDateTimeArithmetic>,
    ) -> laravel::Result<()> {
        self.store
            .put(&self.entry_key(key).await?, value, ttl)
            .await
    }

    /// Remove one entry of these tags.
    pub async fn forget(&self, key: &str) -> laravel::Result<bool> {
        self.store.forget(&self.entry_key(key).await?).await
    }

    /// The entry, or what `callback` makes, kept for `ttl`.
    pub async fn remember<T, F, Fut>(
        &self,
        key: &str,
        ttl: impl Into<laravel::time::ZonedDateTimeArithmetic>,
        callback: F,
    ) -> laravel::Result<T>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> Fut,
        Fut: Future<Output = laravel::Result<T>>,
    {
        let entry = self.entry_key(key).await?;
        self.store.remember(&entry, ttl, callback).await
    }

    /// Invalidate every entry written under **any** of these tags, including entries that also have
    /// other tags: a flushed tag has a new id, so the keys of the old one are never read again.
    pub async fn flush(&self) -> laravel::Result<()> {
        for tag in &self.tags {
            self.store.forget(&tag_key(tag)).await?;
        }
        Ok(())
    }

    /// The key an entry lives under: a hash of the ids of the tags, then the key.
    async fn entry_key(&self, key: &str) -> laravel::Result<String> {
        let mut ids = Vec::with_capacity(self.tags.len());
        for tag in &self.tags {
            ids.push(self.tag_id(tag).await?);
        }
        let namespace = format!("{:x}", Sha256::digest(ids.join("|").as_bytes()));
        Ok(format!("tagged:{namespace}:{key}"))
    }

    /// The tag's id, made on first use. Callers that make one at once all end up with the same.
    async fn tag_id(&self, tag: &str) -> laravel::Result<String> {
        let key = tag_key(tag);
        if let Some(id) = self.store.get::<String>(&key).await? {
            return Ok(id);
        }
        // `add` only sets the id if nobody has: when two callers race, one wins and both read the
        // winner back, so there is no branch that depends on who it was.
        self.store
            .add(&key, laravel::str::uuid7().to_string(), TAG_TTL)
            .await?;
        self.store.get::<String>(&key).await?.ok_or_else(|| {
            laravel::Error::msg("cache tag: the id vanished while it was being made")
        })
    }
}

fn tag_key(tag: &str) -> String {
    format!("tagid:{tag}")
}

/// A tag name: letters, digits and `_ - .`, up to 128 bytes (no `:` or `|`, which build the keys).
fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 128
        && tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

#[cfg(test)]
mod tests {
    use super::valid_tag;

    #[test]
    fn tag_names_cannot_break_the_keys() {
        for good in ["reports", "daily.totals", "a-b_c", "X1"] {
            assert!(valid_tag(good), "{good}");
        }
        for bad in ["", "a:b", "a|b", "a b", "ñ", &"x".repeat(129)] {
            assert!(!valid_tag(bad), "{bad:?}");
        }
    }
}
