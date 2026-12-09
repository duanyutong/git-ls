use super::*;

#[test]
fn publishes_atomically_and_validates_keys_versions_and_checksums() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let [name, _] = Store::snapshot_names("key");
    assert!(store.publish(&name, "key", &vec!["one", "two"]));
    assert_eq!(
        store.read::<Vec<String>>(&name, "key").unwrap(),
        vec!["one", "two"]
    );
    assert_eq!(store.read::<Vec<String>>(&name, "wrong"), None);
    assert_eq!(store.read::<Vec<String>>("missing", "key"), None);
    let path = store.root.join(&name);
    let original = fs::read(&path).unwrap();
    for change in ["checksum", "semantics", "payload"] {
        let mut json: serde_json::Value = serde_json::from_slice(&original).unwrap();
        json[change] = if change == "checksum" {
            serde_json::json!(0)
        } else {
            serde_json::json!("corrupt")
        };
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(store.read::<Vec<String>>(&name, "key"), None);
    }
    fs::write(&path, b"{truncated").unwrap();
    assert_eq!(store.read::<Vec<String>>(&name, "key"), None);
    File::create(&path)
        .unwrap()
        .set_len(ENTRY_LIMIT + 1)
        .unwrap();
    assert_eq!(store.read::<Vec<String>>(&name, "key"), None);
}

#[test]
fn colliding_snapshots_coexist_and_replace_the_oldest_publication() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let mut by_primary = std::collections::BTreeMap::<_, Vec<_>>::new();
    for index in 0..=2 * SLOTS {
        let key = format!("key-{index}");
        let [primary, _] = Store::snapshot_names(&key);
        by_primary.entry(primary).or_default().push(key);
    }
    // Among 65 keys, at least three share a primary slot.
    let keys = by_primary
        .into_values()
        .find(|keys| keys.len() >= 3)
        .unwrap();
    let (first, second, third) = (&keys[0], &keys[1], &keys[2]);
    let names = Store::snapshot_names(first);
    assert_eq!(Store::snapshot_names(second), names);
    assert_eq!(Store::snapshot_names(third), names);

    assert!(store.publish(&names[0], first, &1));
    assert_eq!(store.publish_snapshot(&names, second, &2), Some(1));
    assert_eq!(store.read_snapshot::<u32>(&names, first), Some((0, 1)));
    assert_eq!(store.read_snapshot::<u32>(&names, second), Some((1, 2)));
    assert_eq!(store.publish_snapshot(&names, second, &3), Some(1));
    assert_eq!(store.read_snapshot::<u32>(&names, first), Some((0, 1)));
    assert_eq!(store.read_snapshot::<u32>(&names, second), Some((1, 3)));

    File::options()
        .write(true)
        .open(store.root.join(&names[1]))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    assert_eq!(store.publish_snapshot(&names, third, &4), Some(1));
    assert_eq!(store.read_snapshot::<u32>(&names, first), Some((0, 1)));
    assert_eq!(store.read_snapshot::<u32>(&names, second), None);
    assert_eq!(store.read_snapshot::<u32>(&names, third), Some((1, 4)));
}

#[test]
fn encoded_updates_observe_the_latest_value_and_preserve_it_when_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let name = "facts-gix.json";
    assert!(store.publish(name, "key", &vec!["latest"]));
    assert!(store.update_encoded::<Vec<String>>(name, "key", |latest| {
        let mut latest = latest.unwrap();
        latest.push("current".into());
        encoded_entry("key", &latest)
    }));
    assert_eq!(
        store.read::<Vec<String>>(name, "key").unwrap(),
        vec!["latest", "current"]
    );
    assert!(!store.update_encoded::<Vec<String>>(name, "key", |_| None));
    assert_eq!(
        store.read::<Vec<String>>(name, "key").unwrap(),
        vec!["latest", "current"]
    );
    let lock = store.lock("publication.lock").unwrap();
    assert_eq!(
        store.lock_checked("publication.lock").err(),
        Some(LockFailure::Busy)
    );
    assert!(
        !store
            .update_encoded::<Vec<String>>(name, "key", |_| panic!("busy update must not execute"))
    );
    drop(lock);
    assert!(
        store.update_encoded::<Vec<String>>(name, "other", |latest| {
            assert!(latest.is_none());
            encoded_entry("other", &vec!["replacement"])
        })
    );
    assert_eq!(
        store.read::<Vec<String>>(name, "other").unwrap(),
        vec!["replacement"]
    );
    fs::remove_file(store.root.join("publication.lock")).unwrap();
    fs::create_dir(store.root.join("publication.lock")).unwrap();
    assert_eq!(
        store.lock_checked("publication.lock").err(),
        Some(LockFailure::Unavailable)
    );
}

#[test]
fn bounded_publication_and_clearing_do_not_wait_for_active_writers() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    let lock = store.lock("publication.lock").unwrap();
    assert!(!store.publish("facts-gix.json", "key", &42));
    assert!(!store.clear());
    drop(lock);
    assert!(!store.publish(
        "facts-gix.json",
        "key",
        &"x".repeat(usize::try_from(ENTRY_LIMIT).unwrap() + 1)
    ));
    fs::write(store.root.join("publication.tmp"), "interrupted").unwrap();
    assert!(store.publish("facts-gix.json", "key", &42));
    assert_eq!(store.read::<u64>("facts-gix.json", "key"), Some(42));
    fs::write(store.root.join("foreign"), "retain").unwrap();
    assert!(store.clear());
    assert_eq!(store.read::<u64>("facts-gix.json", "key"), None);
    assert!(store.root.join("foreign").exists());
}

#[test]
fn slot_count_bounds_history_and_unwritable_paths_are_optional() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(directory.path()).unwrap();
    for key in 0..100 {
        let key = key.to_string();
        assert!(
            store
                .publish_snapshot(&Store::snapshot_names(&key), &key, &key)
                .is_some()
        );
    }
    assert!(fs::read_dir(&store.root).unwrap().count() <= usize::try_from(SLOTS).unwrap() + 1);
    assert!(Store::open(&directory.path().join("missing")).is_none());
    fs::write(directory.path().join("file"), "not a directory").unwrap();
    assert!(Store::open(&directory.path().join("file")).is_none());
}

#[cfg(unix)]
#[test]
fn refuses_symlink_namespaces_and_entries() {
    let directory = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), directory.path().join("git-ls")).unwrap();
    assert!(Store::open(directory.path()).is_none());
    let store = Store::open(other.path()).unwrap();
    std::os::unix::fs::symlink(directory.path(), store.root.join("publication.lock")).unwrap();
    assert!(!store.publish("facts-gix.json", "key", &42));
    std::os::unix::fs::symlink(directory.path(), store.root.join("facts-gix.json")).unwrap();
    assert_eq!(store.read::<u64>("facts-gix.json", "key"), None);
}
