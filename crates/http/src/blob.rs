use mio_store::Store;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn fnv64(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub fn load_json<T: DeserializeOwned>(store: &dyn Store, name: &str) -> Option<T> {
    let bytes = store.blob(name).ok().flatten()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_json<T: Serialize>(store: &dyn Store, name: &str, value: &T) {
    match serde_json::to_vec(value) {
        Ok(bytes) => {
            if let Err(e) = store.set_blob(name, &bytes) {
                eprintln!("mio: cannot cache {name}: {e:#}");
            }
        }
        Err(e) => eprintln!("mio: cannot cache {name}: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mio_store::SqliteStore;

    use super::*;

    #[test]
    fn the_hash_is_fnv_1a_64() {
        assert_eq!(fnv64(""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv64("a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn json_survives_a_round_trip_and_garbage_reads_as_missing() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().unwrap());
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), None);
        save_json(&*store, "x", &vec![1u32, 2]);
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), Some(vec![1, 2]));
        store.set_blob("x", b"not json").unwrap();
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), None);
    }
}
