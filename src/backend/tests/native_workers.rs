use super::{DiffPair, GixBackend, Resources, WORKER_LEASE, parallel, worker_count};
use crate::backend::DiffStatBackend as _;
use crate::repo_support::TestRepo;

#[test]
fn worker_count_keeps_small_batches_serial_and_bounds_the_pool() {
    assert_eq!(worker_count(0, 8), 1);
    assert_eq!(worker_count(59, 8), 1);
    assert_eq!(worker_count(60, 1), 1);
    assert_eq!(worker_count(60, 8), 2);
}

#[test]
fn only_one_comparison_pool_can_lease_the_common_directory() {
    let repo = TestRepo::new();
    let git = GixBackend::discover_from(repo.path()).unwrap();
    let first = crate::cache::Store::open(git.repo.common_dir()).unwrap();
    let second = crate::cache::Store::open(git.repo.common_dir()).unwrap();
    let lease = first.lock(WORKER_LEASE).unwrap();
    assert!(second.lock(WORKER_LEASE).is_none());
    assert!(first.clear());
    assert!(second.lock(WORKER_LEASE).is_none());
    drop(lease);
    assert!(second.lock(WORKER_LEASE).is_some());
}

#[test]
fn independent_workers_preserve_direction_output_and_failure() {
    let repo = TestRepo::new();
    std::fs::write(repo.path().join("data"), "first\n").unwrap();
    repo.commit("base");
    let base = repo.git(&["rev-parse", "HEAD^{tree}"]);
    std::fs::write(repo.path().join("data"), "first\nsecond\n").unwrap();
    repo.commit("second");
    let second = repo.git(&["rev-parse", "HEAD^{tree}"]);
    let mut pairs = vec![
        DiffPair {
            base: Some(base.clone()),
            head: second.clone(),
        },
        DiffPair {
            base: Some(second.clone()),
            head: base,
        },
        DiffPair {
            base: None,
            head: second,
        },
    ];
    let git = GixBackend::discover_from(repo.path()).unwrap();
    let resources = Resources::new(&git.repo).unwrap();
    let serial = git.diff_tree_stats(&pairs).unwrap();
    for workers in [1, 2, 4] {
        assert_eq!(
            parallel(&git.repo, &resources, &pairs, workers).unwrap(),
            serial
        );
    }
    pairs[1].head = "bad object ID".into();
    assert!(parallel(&git.repo, &resources, &pairs, 2).is_err());
}
