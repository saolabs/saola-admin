//! Runtime dictionary source: `<dir>/<locale>/*.json` is the base, translations published from the language screen (imported,
//! i.e. edited by people) override it. Seed values in the database are ignored: the files are their truth, so a key added or
//! reworded in the files shows without a sync.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use laravel::db::{self, col, values};
use saola_kit::i18n::{FileLanguageStore, LanguageSnapshot, LanguageStore, LanguageTree};

use super::sha;

pub struct HybridStore {
    dir: PathBuf,
    files: FileLanguageStore,
    merged: RwLock<BTreeMap<String, LanguageSnapshot>>,
    loaded: AtomicBool,
}

impl LanguageStore for HybridStore {
    fn snapshot(&self, locale: &str) -> LanguageSnapshot {
        if let Some(s) = self.merged.read().ok().and_then(|m| m.get(locale).cloned()) {
            return s;
        }
        self.files.snapshot(locale)
    }
}

impl HybridStore {
    pub fn new(dir: impl AsRef<Path>) -> Self {
        Self {
            dir: dir.as_ref().to_path_buf(),
            files: FileLanguageStore::new(dir),
            merged: RwLock::new(BTreeMap::new()),
            loaded: AtomicBool::new(false),
        }
    }

    /// Reads the published edits again (after publishing, after a sync, on the first request).
    pub async fn refresh(&self) -> laravel::Result<()> {
        let mut merged = BTreeMap::new();
        for (code, revision) in db::table("saola_locales").select(("code", "published_revision")).get::<(String, i64)>().await? {
            let edits = db::table("saola_translation_values as v")
                .join("saola_translation_keys as k", col("k.id").eq(col("v.key_id")))
                .select(("k.path", "v.published_value"))
                .filter(col("v.locale").eq(code.as_str()) & col("v.origin").ne("seed") & col("v.published_value").is_not_null())
                .get::<(String, Option<String>)>()
                .await?;
            if edits.is_empty() {
                continue;
            }
            let base = self.files.snapshot(&code);
            let Ok(mut flat) = LanguageTree::flatten(&base.messages) else { continue };
            flat.extend(edits.into_iter().filter_map(|(p, v)| v.map(|v| (p, v))));
            if let Ok(messages) = LanguageTree::nest(&flat) {
                merged.insert(code, LanguageSnapshot { revision: base.revision + revision, messages });
            }
        }
        if let Ok(mut m) = self.merged.write() {
            *m = merged;
        }
        self.loaded.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Forgets the edits (tests switch databases).
    pub fn reset(&self) {
        if let Ok(mut m) = self.merged.write() {
            m.clear();
        }
        self.loaded.store(false, Ordering::SeqCst);
    }

    /// The first request loads the published edits; later ones never touch the database for it.
    pub async fn ensure_loaded(&self) {
        if !self.loaded.load(Ordering::SeqCst) {
            let _ = self.refresh().await;
            self.loaded.store(true, Ordering::SeqCst);
        }
    }

    /// Puts every key of the files into the database so the language screen can export it: new keys are added, seed values
    /// follow the files until someone edits them. `source` is the language the others are translated from, `locales` the
    /// `(code, name)` pairs to read. Returns `(keys changed, values changed)`.
    pub async fn sync_from_files(&self, source: &str, locales: &[(&str, &str)]) -> laravel::Result<(usize, usize)> {
        // A fresh reader: the files may have changed since this store cached them.
        let files = FileLanguageStore::new(&self.dir);
        let mut catalog: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
        for &(locale, _) in locales {
            let snap = files.snapshot(locale);
            if snap.revision > 0 {
                catalog.insert(locale, LanguageTree::flatten(&snap.messages).map_err(|e| laravel::Error::msg(e.to_string()))?);
            }
        }
        let source_texts = catalog.get(source).cloned().unwrap_or_default();
        let (mut keys_changed, mut values_changed) = (0, 0);
        let existing: BTreeSet<String> =
            db::table("saola_locales").select(("code",)).get::<(String,)>().await?.into_iter().map(|r| r.0).collect();
        for &(code, name) in locales {
            if catalog.contains_key(code) && !existing.contains(code) {
                db::table("saola_locales").insert(values! { code: code, published_revision: 0, name: name }).await?;
            }
        }
        let mut ids = key_ids().await?;
        for (path, text) in &source_texts {
            let hash = sha(text);
            match ids.get(path) {
                None => {
                    let owner = path.split('.').next().unwrap_or("app");
                    db::table("saola_translation_keys").insert(values! { path: path.as_str(), owner: owner, source_file: "lang", source_locale: source, source_text: text.as_str(), source_hash: hash.as_str() }).await?;
                    keys_changed += 1;
                }
                Some((id, old)) if *old != hash => {
                    db::table("saola_translation_keys")
                        .filter(col("id").eq(*id))
                        .update(values! { source_text: text.as_str(), source_hash: hash.as_str() })
                        .await?;
                    db::table("saola_translation_values")
                        .filter(col("key_id").eq(*id) & col("origin").ne("seed"))
                        .update(values! { needs_review: true })
                        .await?;
                    keys_changed += 1;
                }
                _ => {}
            }
        }
        ids = key_ids().await?;
        for (&locale, entries) in &catalog {
            let mut have: BTreeMap<i64, (String, Option<String>, Option<String>)> = BTreeMap::new();
            for (key_id, origin, seed_hash, value) in db::table("saola_translation_values")
                .select(("key_id", "origin", "seed_hash", "published_value"))
                .filter(col("locale").eq(locale))
                .get::<(i64, String, Option<String>, Option<String>)>()
                .await?
            {
                have.insert(key_id, (origin, seed_hash, value));
            }
            let mut changed = false;
            for (path, text) in entries {
                let Some((id, _)) = ids.get(path) else { continue };
                let hash = sha(text);
                match have.get(id) {
                    None => {
                        db::table("saola_translation_values").insert(values! { key_id: *id, locale: locale, published_value: text.as_str(), origin: "seed", seed_hash: hash.as_str(), needs_review: false }).await?;
                    }
                    Some((origin, Some(seed), Some(value))) if origin == "seed" && *seed == sha(value) && *seed != hash => {
                        db::table("saola_translation_values")
                            .filter(col("key_id").eq(*id) & col("locale").eq(locale))
                            .update(values! { published_value: text.as_str(), seed_hash: hash.as_str(), needs_review: false })
                            .await?;
                    }
                    _ => continue,
                }
                changed = true;
                values_changed += 1;
            }
            if changed {
                let rev = db::table("saola_locales")
                    .select(("published_revision",))
                    .filter(col("code").eq(locale))
                    .first::<(i64,)>()
                    .await?
                    .map(|r| r.0)
                    .unwrap_or(0);
                db::table("saola_locales").filter(col("code").eq(locale)).update(values! { published_revision: rev + 1 }).await?;
            }
        }
        self.refresh().await?;
        Ok((keys_changed, values_changed))
    }
}

/// `path → (id, source hash)`.
async fn key_ids() -> laravel::Result<BTreeMap<String, (i64, String)>> {
    Ok(db::table("saola_translation_keys")
        .select(("id", "path", "source_hash"))
        .get::<(i64, String, String)>()
        .await?
        .into_iter()
        .map(|(i, p, h)| (p, (i, h)))
        .collect())
}
