use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Store;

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

    use super::*;
    use crate::MemoryStore;

    #[test]
    fn json_survives_a_round_trip_and_garbage_reads_as_missing() {
        let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), None);
        save_json(&*store, "x", &vec![1u32, 2]);
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), Some(vec![1, 2]));
        store.set_blob("x", b"not json").unwrap();
        assert_eq!(load_json::<Vec<u32>>(&*store, "x"), None);
    }
}
