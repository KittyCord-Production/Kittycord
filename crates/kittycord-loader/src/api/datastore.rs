// Persistent JSON key-value store matching Equicord's @api/DataStore (idb-keyval).
// Default store lives at home()/settings/datastore.json; custom stores created via
// createStore(dbName, storeName) live at home()/settings/stores/<sanitized>.json.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{home, log};

// Starts a key that is not a string, its JSON follows.
const TYPED_KEY: char = '\u{1}';

static CACHE: OnceLock<RwLock<HashMap<PathBuf, BTreeMap<String, Value>>>> = OnceLock::new();
static KEPT_PATHS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
static WRITER: Mutex<()> = Mutex::new(());
static DISK_WRITER: Mutex<()> = Mutex::new(());
static DIRTY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_path(target: &Path) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut os = target.as_os_str().to_os_string();
    os.push(format!(".tmp.{}.{seq}", std::process::id()));
    PathBuf::from(os)
}

fn is_kept(path: &Path) -> bool {
    kept_paths().lock().unwrap_or_else(|e| e.into_inner()).contains(path)
}

fn cache() -> &'static RwLock<HashMap<PathBuf, BTreeMap<String, Value>>> {
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn kept_paths() -> &'static Mutex<HashSet<PathBuf>> {
    KEPT_PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn bad_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bad");
    PathBuf::from(os)
}

fn sanitize_store_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim_matches('.');
    if trimmed.is_empty() {
        "custom".to_owned()
    } else {
        trimmed.chars().take(96).collect()
    }
}

fn store_path(store: Option<&str>) -> PathBuf {
    let base = home().join("settings");
    match store.map(str::trim).filter(|s| !s.is_empty()) {
        None => base.join("datastore.json"),
        Some(name) => base.join("stores").join(format!("{}.json", sanitize_store_name(name))),
    }
}

fn load_from_disk(path: &Path) -> BTreeMap<String, Value> {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<BTreeMap<String, Value>>(&bytes) {
            Ok(map) => map,
            Err(err) => {
                log(&format!("datastore: {} could not be read: {err}", path.display()));
                let bad = bad_path(path);
                let tmp_bad = unique_tmp_path(&bad);
                let backup_res = fs::write(&tmp_bad, &bytes).and_then(|()| fs::rename(&tmp_bad, &bad));
                if let Err(backup_err) = backup_res {
                    let _ = fs::remove_file(&tmp_bad);
                    log(&format!(
                        "datastore: no copy of the unreadable {} could be kept at {}, so it will not be overwritten: {backup_err}",
                        path.display(),
                        bad.display()
                    ));
                    kept_paths()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(path.to_path_buf());
                } else {
                    log(&format!(
                        "datastore: preserved unreadable {} at {}",
                        path.display(),
                        bad.display()
                    ));
                }
                BTreeMap::new()
            }
        },
        Err(err) if err.kind() == ErrorKind::NotFound => BTreeMap::new(),
        Err(err) => {
            log(&format!(
                "datastore: {} could not be read, so it will not be overwritten: {err}",
                path.display()
            ));
            kept_paths()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(path.to_path_buf());
            BTreeMap::new()
        }
    }
}

fn save_to_disk(path: &Path, map: &BTreeMap<String, Value>) -> Result<(), String> {
    if is_kept(path) {
        return Err(format!(
            "datastore {} could not be backed up when read, so it is not replaced",
            path.display()
        ));
    }
    let text = serde_json::to_string(map).map_err(|err| err.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = unique_tmp_path(path);
    if let Err(err) = fs::write(&tmp, &text).and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    Ok(())
}

#[cfg(not(test))]
mod flusher {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use super::{DIRTY, DISK_WRITER, cache, save_to_disk};
    use crate::log;

    const DEBOUNCE: Duration = Duration::from_millis(150);

    struct State {
        pending: HashMap<PathBuf, Instant>,
    }

    #[allow(clippy::type_complexity)]
    static FLUSHER: OnceLock<Option<Arc<(Mutex<State>, Condvar)>>> = OnceLock::new();

    fn shared() -> Option<&'static Arc<(Mutex<State>, Condvar)>> {
        FLUSHER
            .get_or_init(|| {
                let pair = Arc::new((
                    Mutex::new(State {
                        pending: HashMap::new(),
                    }),
                    Condvar::new(),
                ));
                let worker = Arc::clone(&pair);
                match std::thread::Builder::new()
                    .name("equicord-datastore-writer".to_owned())
                    .spawn(move || run(worker))
                {
                    Ok(_) => Some(pair),
                    Err(err) => {
                        log(&format!("datastore: background writer could not start: {err}"));
                        None
                    }
                }
            })
            .as_ref()
    }

    pub(super) fn schedule(path: PathBuf) -> bool {
        let Some(pair) = shared() else {
            return false;
        };
        let mut state = pair.0.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.entry(path).or_insert_with(|| Instant::now() + DEBOUNCE);
        pair.1.notify_one();
        true
    }

    pub(super) fn cancel(path: &Path) {
        let Some(Some(pair)) = FLUSHER.get() else {
            return;
        };
        let mut state = pair.0.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.remove(path);
    }

    fn run(pair: Arc<(Mutex<State>, Condvar)>) {
        let (lock, cv) = &*pair;
        loop {
            let ready: Vec<PathBuf> = {
                let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if state.pending.is_empty() {
                        state = cv.wait(state).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let now = Instant::now();
                    let next_due = state.pending.values().copied().min().unwrap();
                    if next_due <= now {
                        let due_paths: Vec<PathBuf> = state
                            .pending
                            .iter()
                            .filter(|&(_, &due)| due <= now)
                            .map(|(p, _)| p.clone())
                            .collect();
                        for p in &due_paths {
                            state.pending.remove(p);
                        }
                        break due_paths;
                    }
                    let wait = next_due.saturating_duration_since(now);
                    let (guard, _) = cv.wait_timeout(state, wait).unwrap_or_else(|e| e.into_inner());
                    state = guard;
                }
            };

            for path in ready {
                let _disk = DISK_WRITER.lock().unwrap_or_else(|e| e.into_inner());
                let snapshot = {
                    let guard = cache().read().unwrap_or_else(|e| e.into_inner());
                    guard.get(&path).cloned()
                };
                let Some(map) = snapshot else { continue };
                if let Err(err) = save_to_disk(&path, &map) {
                    log(&format!("datastore: async save {} failed: {err}", path.display()));
                    continue;
                }
                let mut dirty = DIRTY.lock().unwrap_or_else(|e| e.into_inner());
                if cache().read().unwrap_or_else(|e| e.into_inner()).get(&path) == Some(&map) {
                    dirty.remove(&path);
                }
            }
        }
    }
}

fn read_store<R>(store: Option<&str>, f: impl FnOnce(&BTreeMap<String, Value>) -> R) -> R {
    let path = store_path(store);
    if let Ok(guard) = cache().read()
        && let Some(map) = guard.get(&path)
    {
        return f(map);
    }
    let loaded = load_from_disk(&path);
    let result = f(&loaded);
    if let Ok(mut guard) = cache().write() {
        guard.entry(path).or_insert(loaded);
    }
    result
}

fn mutate_store_sync<R>(
    store: Option<&str>,
    f: impl FnOnce(&mut BTreeMap<String, Value>) -> (bool, R),
) -> Result<R, String> {
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let _disk = DISK_WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let path = store_path(store);
    let mut map = {
        let guard = cache().read().unwrap_or_else(|e| e.into_inner());
        guard.get(&path).cloned().unwrap_or_else(|| load_from_disk(&path))
    };
    let (dirty, result) = f(&mut map);
    if dirty {
        save_to_disk(&path, &map)?;
        #[cfg(not(test))]
        flusher::cancel(&path);
    }
    if let Ok(mut guard) = cache().write() {
        guard.insert(path, map);
    }
    Ok(result)
}

#[cfg(test)]
fn mutate_store<R>(
    store: Option<&str>,
    f: impl FnOnce(&mut BTreeMap<String, Value>) -> (bool, R),
) -> Result<R, String> {
    mutate_store_sync(store, f)
}

#[cfg(not(test))]
fn mutate_store<R>(
    store: Option<&str>,
    f: impl FnOnce(&mut BTreeMap<String, Value>) -> (bool, R),
) -> Result<R, String> {
    let _writer = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let path = store_path(store);
    let cached = cache().read().unwrap_or_else(|e| e.into_inner()).contains_key(&path);
    if !cached {
        let loaded = load_from_disk(&path);
        if let Ok(mut guard) = cache().write() {
            guard.entry(path.clone()).or_insert(loaded);
        }
    }
    if is_kept(&path) {
        let mut map = cache()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&path)
            .cloned()
            .unwrap_or_default();
        let (dirty, result) = f(&mut map);
        if dirty {
            return Err(format!(
                "datastore {} could not be backed up when read, so it is not replaced",
                path.display()
            ));
        }
        return Ok(result);
    }
    let (dirty, result) = {
        let mut guard = cache().write().unwrap_or_else(|e| e.into_inner());
        let map = guard.entry(path.clone()).or_default();
        f(map)
    };
    if dirty {
        DIRTY.lock().unwrap_or_else(|e| e.into_inner()).insert(path.clone());
    }
    if dirty && !flusher::schedule(path.clone()) {
        let _disk = DISK_WRITER.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = cache().read().unwrap_or_else(|e| e.into_inner()).get(&path).cloned();
        if let Some(map) = snapshot {
            save_to_disk(&path, &map)?;
        }
    }
    Ok(result)
}

// Writes what the debounce still holds, for when the process is about to end.
pub fn flush() {
    let Some(cache) = CACHE.get() else { return };
    let deadline = Instant::now() + Duration::from_millis(500);
    // At exit on Windows the other threads are gone, so a lock one of them held never opens.
    let (_disk, stores) = loop {
        let (disk, stores) = (DISK_WRITER.try_lock(), cache.try_read());
        let late = Instant::now() > deadline;
        if let Ok(stores) = stores
            && (late || disk.is_ok())
        {
            break (disk, stores);
        }
        if late {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let Ok(dirty) = DIRTY.try_lock() else { return };
    for path in dirty.iter() {
        if let Some(map) = stores.get(path)
            && let Err(err) = save_to_disk(path, map)
        {
            log(&format!("datastore: save {} at exit failed: {err}", path.display()));
        }
    }
}

pub fn get(store: Option<&str>, key: &str) -> Option<Value> {
    read_store(store, |map| map.get(key).cloned())
}

pub fn set(store: Option<&str>, key: String, value: Value) -> Result<(), String> {
    mutate_store(store, |map| {
        if map.get(&key) == Some(&value) {
            (false, ())
        } else {
            map.insert(key, value);
            (true, ())
        }
    })
}

pub fn set_many(store: Option<&str>, entries: Vec<(String, Value)>) -> Result<(), String> {
    mutate_store(store, |map| {
        let mut dirty = false;
        for (k, v) in entries {
            if map.get(&k) != Some(&v) {
                map.insert(k, v);
                dirty = true;
            }
        }
        (dirty, ())
    })
}

pub fn del(store: Option<&str>, key: &str) -> Result<(), String> {
    mutate_store(store, |map| (map.remove(key).is_some(), ()))
}

pub fn del_many(store: Option<&str>, keys: &[String]) -> Result<(), String> {
    mutate_store(store, |map| {
        let mut dirty = false;
        for k in keys {
            if map.remove(k).is_some() {
                dirty = true;
            }
        }
        (dirty, ())
    })
}

pub fn clear(store: Option<&str>) -> Result<(), String> {
    mutate_store(store, |map| {
        if map.is_empty() {
            (false, ())
        } else {
            map.clear();
            (true, ())
        }
    })
}

pub fn keys(store: Option<&str>) -> Vec<String> {
    read_store(store, |map| map.keys().cloned().collect())
}

pub fn entries(store: Option<&str>) -> Vec<(String, Value)> {
    read_store(store, |map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

// Wire format matching original Equicord's DataStore.entries() (`[[key, value], ...]`)
// for Cloud Sync v2 (`dataStore` key) and Backup/Restore.
pub fn export_entries() -> Value {
    let pairs: Vec<Value> = entries(None)
        .into_iter()
        .map(|(k, v)| {
            match k
                .strip_prefix(TYPED_KEY)
                .and_then(|typed| serde_json::from_str::<Value>(typed).ok())
            {
                Some(key) => json!([key, v]),
                None => json!([k, v]),
            }
        })
        .collect();
    let mut exported = Value::Array(pairs);
    strip_undefined(&mut exported);
    exported
}

// Equicord's JSON.stringify leaves out an undefined field and writes null anywhere else.
fn strip_undefined(value: &mut Value) {
    match value {
        Value::Array(list) => list.iter_mut().for_each(strip_undefined),
        Value::Object(map) if map.contains_key("equicord:undefined") => *value = Value::Null,
        Value::Object(map) => {
            map.retain(|_, field| field.get("equicord:undefined").is_none());
            map.values_mut().for_each(strip_undefined);
        }
        _ => {}
    }
}

pub fn import_entries(value: &Value) -> Result<usize, String> {
    let Some(list) = value.as_array() else {
        return Err("dataStore backup must be an array of [key, value] pairs".to_owned());
    };
    let mut pairs = Vec::with_capacity(list.len());
    for item in list {
        if let Some(pair) = item.as_array()
            && pair.len() >= 2
        {
            let key = match &pair[0] {
                Value::String(key) => key.clone(),
                Value::Null | Value::Bool(_) => continue,
                typed => format!("{TYPED_KEY}{typed}"),
            };
            pairs.push((key, pair[1].clone()));
        }
    }
    let count = pairs.len();
    mutate_store_sync(None, |map| {
        let before = map.clone();
        map.extend(pairs);
        (*map != before, ())
    })?;
    Ok(count)
}

// Single JSON dispatch entrypoint for the QuickJS bridge (`host.dataStoreOp`).
pub fn dispatch(store: Option<&str>, op: &str, payload: &Value) -> Result<Value, String> {
    match op {
        "get" => {
            let key = payload["key"].as_str().ok_or("dataStore.get expects a key")?;
            Ok(match get(store, key) {
                Some(v) => json!({ "found": true, "value": v }),
                None => json!({ "found": false }),
            })
        }
        "set" => {
            let key = payload["key"].as_str().ok_or("dataStore.set expects a key")?;
            set(store, key.to_owned(), payload["value"].clone())?;
            Ok(Value::Null)
        }
        "setMany" => {
            let list = payload["entries"]
                .as_array()
                .ok_or("dataStore.setMany expects entries array")?;
            let mut pairs = Vec::with_capacity(list.len());
            for item in list {
                if let Some(pair) = item.as_array()
                    && pair.len() >= 2
                    && let Some(key) = pair[0].as_str()
                {
                    pairs.push((key.to_owned(), pair[1].clone()));
                }
            }
            set_many(store, pairs)?;
            Ok(Value::Null)
        }
        "del" => {
            let key = payload["key"].as_str().ok_or("dataStore.del expects a key")?;
            del(store, key)?;
            Ok(Value::Null)
        }
        "delMany" => {
            let list: Vec<String> = payload["keys"]
                .as_array()
                .ok_or("dataStore.delMany expects keys array")?
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            del_many(store, &list)?;
            Ok(Value::Null)
        }
        "clear" => {
            clear(store)?;
            Ok(Value::Null)
        }
        "keys" => Ok(Value::Array(keys(store).into_iter().map(Value::String).collect())),
        "entries" => Ok(Value::Array(
            entries(store).into_iter().map(|(k, v)| json!([k, v])).collect(),
        )),
        _ => Err(format!("unknown dataStore op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crud_custom_stores_and_export_import_round_trip() {
        let _lock = crate::api::settings_model::tests::LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("eq-datastore-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        // SAFETY: the test holds LOCK, so no other test uses the variable.
        unsafe { std::env::set_var("KITTYCORD_HOME", &tmp) };

        assert_eq!(get(None, "alpha"), None);
        set(None, "alpha".into(), json!({ "n": 42 })).unwrap();
        assert_eq!(get(None, "alpha"), Some(json!({ "n": 42 })));

        set_many(None, vec![("b".into(), json!(true)), ("c".into(), json!("hi"))]).unwrap();
        assert_eq!(keys(None), vec!["alpha", "b", "c"]);

        let exported = export_entries();
        assert_eq!(exported.as_array().unwrap().len(), 3);

        // Custom store stays completely separate from default store.
        set(Some("MyPlugin:cache"), "k".into(), json!(99)).unwrap();
        assert_eq!(get(Some("MyPlugin:cache"), "k"), Some(json!(99)));
        assert_eq!(get(None, "k"), None);

        del(None, "b").unwrap();
        assert_eq!(get(None, "b"), None);
        clear(None).unwrap();
        assert!(keys(None).is_empty());

        // Re-import exported entries.
        assert_eq!(import_entries(&exported).unwrap(), 3);
        assert_eq!(get(None, "c"), Some(json!("hi")));

        let path = store_path(None);
        fs::remove_file(&path).unwrap();
        DIRTY.lock().unwrap().insert(path.clone());
        flush();
        assert_eq!(load_from_disk(&path).len(), 3);

        clear(None).unwrap();
        let gone = json!({ "equicord:undefined": true });
        set(None, "a".into(), json!({ "field": gone, "list": [gone], "kept": 1 })).unwrap();
        set(None, "b".into(), gone).unwrap();
        assert_eq!(
            export_entries(),
            json!([["a", { "list": [null], "kept": 1 }], ["b", null]])
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
