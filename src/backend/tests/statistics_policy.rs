use super::*;

#[test]
fn assembly_rejects_a_missing_comparison_instead_of_inventing_zero_counts() {
    let pair = DiffPair {
        base: None,
        head: "head".into(),
    };
    assert!(assembled(&[pair], &HashMap::new(), Vec::new()).is_err());
}

#[test]
fn records_without_dependency_proofs_are_neither_reused_nor_admitted() {
    let git = crate::test_support::MockGit::default();
    let session = Session::new(&git);
    let pair = DiffPair {
        base: None,
        head: "head".into(),
    };
    let context = DiffContext::uniform(1);
    let batch = DiffBatch {
        observed: None,
        stats: vec![DiffStat::default()],
        paths: Vec::new(),
    };
    session.retain_statistics(
        std::slice::from_ref(&pair),
        &batch,
        &HashMap::new(),
        &context,
    );
    assert!(session.facts.borrow().diff.scopes[&0].values.is_empty());
    session
        .facts
        .borrow_mut()
        .diff
        .scopes
        .get_mut(&0)
        .unwrap()
        .values
        .insert(
            pair.key(),
            DiffValue {
                stat: DiffStat::default(),
                paths: std::rc::Rc::new(vec!["missing".into()]),
                fingerprint: 1,
                configuration: context.configuration,
                dependency_depth: 0,
                used: 0,
            },
        );
    assert!(
        session
            .cached_statistics(&[pair], &HashMap::new(), &context)
            .is_empty()
    );
}

#[test]
fn unselected_comparisons_cannot_use_incremental_correction() {
    let git = crate::test_support::MockGit::default();
    let session = Session::new(&git);
    let current = DiffPair {
        base: None,
        head: "head".into(),
    };
    let selection = StatisticsSelection {
        dependencies: &HashMap::new(),
        pairs: vec![],
        paths: vec![],
        all_paths: BTreeSet::new(),
    };
    assert!(
        session
            .incremental_statistics(&[current], &selection, &DiffContext::uniform(1))
            .is_none()
    );
}

#[test]
fn native_proofs_cover_each_comparison_independently() {
    let first = DiffPair {
        base: None,
        head: "first".into(),
    };
    let second = DiffPair {
        base: None,
        head: "second".into(),
    };
    let requested = [first, second];
    let paired = HashMap::from([
        (requested[0].key(), Rc::new(vec!["alpha".to_string()])),
        (requested[1].key(), Rc::new(vec!["beta".to_string()])),
    ]);
    let selection = StatisticsSelection {
        dependencies: &paired,
        pairs: requested.to_vec(),
        paths: vec!["alpha".into(), "beta".into()],
        all_paths: BTreeSet::from(["alpha", "beta"]),
    };
    let mut batch = DiffBatch {
        observed: Some(vec![vec!["alpha".into()], vec!["beta".into()]]),
        ..DiffBatch::default()
    };
    assert!(covers_dependencies(&batch, &requested, &selection));
    assert!(!covers_dependencies(&batch, &requested[..1], &selection));
    batch.observed = Some(vec![
        vec!["alpha".into(), "beta".into()],
        vec!["beta".into()],
    ]);
    assert!(!covers_dependencies(&batch, &requested, &selection));
    let other = DiffPair {
        base: None,
        head: "other".into(),
    };
    assert!(!covers_dependencies(
        &batch,
        &[other, requested[1].clone()],
        &selection
    ));
}
