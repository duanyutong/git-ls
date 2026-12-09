use super::*;

#[test]
fn answer_comparison_ignores_recency_but_detects_each_fact_category() {
    let original = Facts::default();
    let mut facts = original.clone();
    facts.touch("unused");
    assert!(facts.same_answers(&original));
    facts.bases.insert("base".into(), None);
    assert!(!facts.same_answers(&original));
    facts.bases.clear();
    facts.distances.insert("distance".into(), None);
    assert!(!facts.same_answers(&original));
    facts.distances.clear();
    facts
        .metadata
        .insert("meta".into(), CommitMeta::new("meta", 0, "subject"));
    assert!(!facts.same_answers(&original));
    facts.metadata.clear();
    facts.diff.scopes.insert(1, DiffScope::default());
    assert!(!facts.same_answers(&original));
}

#[test]
fn statistics_have_bounded_retention_and_are_discarded_before_graph_facts() {
    let mut facts = Facts::default();
    facts.bases.insert("base".into(), None);
    for (used, key) in [(1, "old"), (2, "new")] {
        facts.diff.scopes.entry(1).or_default().values.insert(
            key.into(),
            DiffValue {
                stat: DiffStat::default(),
                paths: std::rc::Rc::new(vec!["file".into()]),
                fingerprint: 1,
                configuration: 1,
                dependency_depth: 0,
                used,
            },
        );
    }
    facts.compact(1);
    assert_eq!(
        facts.diff.scopes[&1].values.keys().collect::<Vec<_>>(),
        vec!["new"]
    );
    facts.fit(1, &|value| value.diff.scopes.is_empty());
    assert_eq!(facts.diff, DiffFacts::default());
    assert!(facts.bases.contains_key("base"));
}
#[test]
fn compaction_retains_recently_reused_facts() {
    let mut facts = Facts::default();
    for key in ["old", "warm", "new"] {
        facts.bases.insert(key.to_string(), None);
        facts.distances.insert(key.to_string(), Some(1));
        facts
            .metadata
            .insert(key.to_string(), CommitMeta::new(key, 0, key));
        facts.touch(key);
    }
    facts.touch("warm");
    facts.recency.insert("discarded".to_string(), 100);
    facts.compact(1);
    assert_eq!(facts.bases.keys().collect::<Vec<_>>(), vec!["warm"]);
    assert_eq!(facts.distances.len(), 1);
    assert_eq!(facts.metadata.len(), 1);
    assert_eq!(facts.recency.len(), 1);
    let mut facts = Facts::default();
    facts.bases.insert("base".to_string(), None);
    facts.bases.insert("untouched".to_string(), None);
    facts.distances.insert("distance".to_string(), None);
    facts.metadata.insert(
        "metadata".to_string(),
        CommitMeta::new("metadata", 0, "meta"),
    );
    for key in ["base", "distance", "metadata", "removed"] {
        facts.touch(key);
    }
    facts.compact(1);
    assert_eq!(facts.recency.len(), 3);
}

#[test]
fn byte_admission_prefers_graph_facts_and_recent_metadata() {
    let mut facts = Facts::default();
    for key in ["old", "warm", "new"] {
        facts
            .metadata
            .insert(key.into(), CommitMeta::new(key, 0, key));
        facts.touch(key);
    }
    facts.touch("warm");
    facts.bases.insert("base".into(), Some("oid".into()));
    facts.bases.insert("other-base".into(), None);
    facts.distances.insert("distance".into(), Some(1));
    facts.distances.insert("other-distance".into(), None);
    facts.fit(512, &|value| value.metadata.len() <= 1);
    assert!(facts.metadata.contains_key("warm"));
    assert_eq!(facts.bases.len(), 2);
    assert_eq!(facts.distances.len(), 2);
    assert_eq!(facts.recency.len(), 1);
    facts.fit(512, &|value| {
        value.metadata.is_empty() && value.bases.is_empty() && value.distances.is_empty()
    });
    assert!(facts.metadata.is_empty());
    assert!(facts.bases.is_empty());
    assert!(facts.distances.is_empty());
    facts.fit(0, &|_| false);
    assert!(facts.recency.is_empty());
}

#[test]
fn worktree_contexts_and_tree_mappings_share_a_bounded_recent_working_set() {
    let mut facts = Facts::default();
    for scope in 0..6 {
        let used = facts.diff.tick();
        facts.diff.scopes.insert(
            scope,
            DiffScope {
                used,
                values: HashMap::from([(
                    format!("tree-{scope}"),
                    DiffValue {
                        stat: DiffStat::default(),
                        paths: std::rc::Rc::new(vec![format!("path-{scope}")]),
                        fingerprint: scope,
                        configuration: scope,
                        dependency_depth: 0,
                        used,
                    },
                )]),
            },
        );
        facts
            .diff
            .trees
            .insert(format!("commit-{scope}"), format!("tree-{scope}"));
        facts.touch(&format!("commit-{scope}"));
    }
    let mut touched = facts.clone();
    touched.diff.clock += 100;
    touched.diff.scopes.get_mut(&5).unwrap().used = 100;
    touched
        .diff
        .scopes
        .get_mut(&5)
        .unwrap()
        .values
        .get_mut("tree-5")
        .unwrap()
        .used = 100;
    assert!(facts.same_answers(&touched));
    let mut configuration = facts.clone();
    configuration
        .diff
        .scopes
        .get_mut(&5)
        .unwrap()
        .values
        .get_mut("tree-5")
        .unwrap()
        .configuration = 99;
    assert!(!facts.same_answers(&configuration));
    touched
        .diff
        .scopes
        .get_mut(&5)
        .unwrap()
        .values
        .get_mut("tree-5")
        .unwrap()
        .fingerprint = 99;
    assert!(!facts.same_answers(&touched));
    facts.compact(3);
    assert_eq!(facts.diff.trees.len(), 3);
    assert_eq!(
        facts
            .diff
            .scopes
            .values()
            .map(|scope| scope.values.len())
            .sum::<usize>(),
        3
    );
    assert!(!facts.diff.scopes.contains_key(&0));
    let mut changed = facts.clone();
    changed.diff.trees.insert("new".into(), "tree".into());
    assert!(!changed.same_answers(&facts));
    facts.fit(3, &|value| value.diff.scopes.len() <= 1);
    assert_eq!(facts.diff.scopes.len(), 1);
    assert!(facts.diff.scopes.contains_key(&5));
}

fn statistics_fixture(count: usize) -> Facts {
    let mut facts = Facts::default();
    for index in 0..count {
        let key = format!("pair-{index:04}");
        facts.diff.scopes.entry(1).or_default().values.insert(
            key,
            DiffValue {
                stat: DiffStat {
                    added: index as u64,
                    deleted: 0,
                },
                paths: std::rc::Rc::new(vec!["x".repeat(500)]),
                fingerprint: 1,
                configuration: 1,
                dependency_depth: 0,
                used: index as u64,
            },
        );
    }
    facts
}

#[test]
fn byte_admission_preserves_requested_comparisons_and_tree_mappings() {
    let mut facts = statistics_fixture(20);
    facts.diff.trees.insert("commit".into(), "tree".into());
    facts
        .diff
        .active
        .extend([(1, "pair-0000".into()), (1, "pair-0001".into())]);
    let mut current = facts.clone();
    current
        .diff
        .scopes
        .get_mut(&1)
        .unwrap()
        .values
        .retain(|key, _| key == "pair-0000" || key == "pair-0001");
    let bound = serde_json::to_vec(&current).unwrap().len();
    facts.fit(4096, &|value| {
        serde_json::to_vec(value).unwrap().len() <= bound
    });
    assert_eq!(facts.diff.scopes[&1].values.len(), 2);
    assert!(facts.diff.scopes[&1].values.contains_key("pair-0000"));
    assert!(facts.diff.scopes[&1].values.contains_key("pair-0001"));
    assert_eq!(facts.diff.trees["commit"], "tree");
    assert!(serde_json::to_vec(&facts).unwrap().len() <= bound);
    let encoded = serde_json::to_value(&facts).unwrap();
    assert!(encoded["diff"].get("active").is_none());
    let mut transient = facts.clone();
    transient.diff.active.clear();
    assert!(facts.same_answers(&transient));
}

#[test]
fn byte_admission_reclaims_only_the_inactive_mappings_needed_for_current_comparisons() {
    let mut facts = statistics_fixture(4);
    facts
        .diff
        .active
        .extend([(1, "pair-0000".into()), (1, "pair-0001".into())]);
    for key in [
        "active",
        "oldest",
        "old",
        "middle",
        "newer",
        "newest",
        "without-recency",
    ] {
        facts.diff.trees.insert(key.into(), "t".repeat(500));
    }
    facts.touch_tree("active");
    for key in ["oldest", "old", "middle", "newer", "newest"] {
        facts.touch(key);
    }
    facts.bases.insert("oldest".into(), None);
    facts
        .metadata
        .insert("middle".into(), CommitMeta::new("middle", 0, "subject"));

    let mut target = facts.clone();
    target
        .diff
        .scopes
        .get_mut(&1)
        .unwrap()
        .values
        .retain(|key, _| key == "pair-0000" || key == "pair-0001");
    for key in ["without-recency", "oldest", "old", "middle", "newer"] {
        target.diff.trees.remove(key);
    }
    target.recency.remove("old");
    target.recency.remove("newer");
    let bound = crate::cache::encoded_entry("key", &target).unwrap().len() + 20;

    let checks = std::cell::Cell::new(0);
    let reclaimed = facts.fit(4096, &|value| {
        checks.set(checks.get() + 1);
        crate::cache::encoded_entry("key", value).is_some_and(|bytes| bytes.len() <= bound)
    });
    assert_eq!(reclaimed, 5);
    assert!(facts.same_answers(&target));
    assert_eq!(facts.recency, target.recency);
    assert_eq!(facts.diff.active, target.diff.active);
    assert!(checks.get() <= 10, "{} envelope checks", checks.get());
    let encoded = serde_json::to_value(&facts).unwrap();
    assert!(encoded.get("active_trees").is_none());
}

#[test]
fn an_oversized_active_set_keeps_history_and_uses_the_existing_comparison_fallback() {
    let mut facts = statistics_fixture(3);
    facts
        .diff
        .active
        .extend([(1, "pair-0000".into()), (1, "pair-0001".into())]);
    facts.diff.trees.insert("active".into(), "tree".into());
    facts.diff.trees.insert("historical".into(), "tree".into());
    facts.touch_tree("active");
    facts.touch("historical");
    let original = facts.clone();

    assert_eq!(
        facts.fit(4096, &|value| value.diff.scopes[&1].values.len() <= 1),
        0
    );
    assert_eq!(facts.diff.scopes[&1].values.len(), 1);
    assert_eq!(facts.diff.active, HashSet::from([(1, "pair-0001".into())]));
    assert_eq!(facts.diff.trees, original.diff.trees);
    assert_eq!(facts.recency, original.recency);
}

#[test]
fn admission_uses_logarithmically_many_envelope_checks_and_bounded_partial_retention() {
    let mut facts = statistics_fixture(128);
    let full = serde_json::to_vec(&facts).unwrap().len();
    facts.diff.active = facts.diff.scopes[&1]
        .values
        .keys()
        .map(|key| (1, key.clone()))
        .collect();
    let calls = std::cell::Cell::new(0);
    facts.fit(4096, &|value| {
        calls.set(calls.get() + 1);
        serde_json::to_vec(value).unwrap().len() <= full / 2
    });
    let retained = facts.diff.scopes[&1].values.len();
    assert!(retained > 0 && retained < 128);
    assert_eq!(facts.diff.active.len(), retained);
    assert!(calls.get() <= 12, "{} envelope checks", calls.get());
    let mut count_limited = statistics_fixture(4);
    count_limited.diff.active.insert((1, "pair-0000".into()));
    count_limited.compact(1);
    assert!(
        count_limited.diff.scopes[&1]
            .values
            .contains_key("pair-0000")
    );
}

#[test]
fn oversized_tree_mappings_are_trimmed_without_dropping_graph_answers() {
    let mut facts = Facts::default();
    facts.bases.insert("base".into(), None);
    facts.diff.trees.insert("commit".into(), "tree".into());
    facts.fit(4096, &|value| value.diff.trees.is_empty());
    assert!(facts.diff.trees.is_empty());
    assert!(facts.bases.contains_key("base"));
}

#[test]
fn concurrent_facts_merge_missing_answers_without_replacing_current_results() {
    let mut current = statistics_fixture(4);
    current.diff.active.insert((1, "pair-0000".into()));
    current.recency.insert("base".into(), 30);
    let mut incoming = statistics_fixture(6);
    incoming
        .bases
        .insert("base".into(), Some("ancestor".into()));
    incoming.distances.insert("distance".into(), Some(3));
    incoming
        .metadata
        .insert("meta".into(), CommitMeta::new("meta", 0, "subject"));
    incoming.diff.trees.insert("commit".into(), "tree".into());
    incoming.recency.insert("base".into(), 20);
    incoming.recency.insert("distance".into(), 20);
    incoming.clock = 20;
    incoming.diff.clock = 20;
    incoming.diff.scopes.get_mut(&1).unwrap().used = 20;
    incoming
        .diff
        .scopes
        .get_mut(&1)
        .unwrap()
        .values
        .get_mut("pair-0000")
        .unwrap()
        .stat
        .added = 999;
    let extra = incoming.diff.scopes[&1].clone();
    incoming.diff.scopes.insert(2, extra);
    incoming.diff.active.insert((2, "pair-0005".into()));
    assert_eq!(current.merge_concurrent(incoming, &Facts::default()), 12);
    assert_eq!(current.diff.scopes[&1].values["pair-0000"].stat.added, 0);
    assert_eq!(current.diff.scopes[&1].values.len(), 6);
    assert_eq!(current.diff.scopes[&2].values.len(), 6);
    assert_eq!(current.clock, 20);
    assert_eq!(current.diff.clock, 20);
    assert_eq!(current.diff.scopes[&1].used, 20);
    assert_eq!(current.recency["base"], 30);
    assert_eq!(current.recency["distance"], 20);
    assert_eq!(
        current.diff.active,
        HashSet::from([(1, "pair-0000".into())])
    );
    assert_eq!(current.bases["base"].as_deref(), Some("ancestor"));
    assert_eq!(current.diff.trees["commit"], "tree");
}

#[test]
fn concurrent_updates_replace_unchanged_loaded_counts_but_preserve_new_answers() {
    let original = statistics_fixture(3);
    let mut current = original.clone();
    current
        .diff
        .scopes
        .get_mut(&1)
        .unwrap()
        .values
        .get_mut("pair-0001")
        .unwrap()
        .stat
        .added = 101;
    let mut latest = original.clone();
    for (key, value) in &mut latest.diff.scopes.get_mut(&1).unwrap().values {
        if key != "pair-0002" {
            value.configuration = 2;
        }
        value.used = 99;
    }
    assert_eq!(current.merge_concurrent(latest, &original), 1);
    assert_eq!(current.diff.scopes[&1].values["pair-0000"].configuration, 2);
    assert_eq!(current.diff.scopes[&1].values["pair-0001"].stat.added, 101);
    assert_eq!(current.diff.scopes[&1].values["pair-0001"].configuration, 1);
    assert_eq!(current.diff.scopes[&1].values["pair-0001"].used, 99);
    assert_eq!(current.diff.scopes[&1].values["pair-0002"].configuration, 1);
    assert_eq!(current.diff.scopes[&1].values["pair-0002"].used, 99);
    let unchanged = current.clone();
    assert_eq!(current.merge_concurrent(unchanged, &original), 0);
}

#[test]
fn fitting_working_set_preserves_all_answers_and_active_pairs() {
    let mut facts = statistics_fixture(3);
    facts.diff.trees.insert("commit".into(), "tree".into());
    facts.diff.active.insert((1, "pair-0000".into()));
    let original = facts.clone();
    facts.fit(4096, &|_| true);
    assert!(facts.same_answers(&original));
    assert_eq!(facts.diff.active, original.diff.active);
}

#[test]
fn oversized_escaped_dependencies_do_not_displace_smaller_active_comparisons() {
    let mut facts = statistics_fixture(3);
    let scope = facts.diff.scopes.get_mut(&1).unwrap();
    scope.values.get_mut("pair-0000").unwrap().used = 1000;
    scope.values.get_mut("pair-0000").unwrap().paths = std::rc::Rc::new(vec!["\"".repeat(300_000)]);
    scope.values.get_mut("pair-0001").unwrap().paths = std::rc::Rc::new(vec!["a".repeat(400_000)]);
    scope.values.get_mut("pair-0002").unwrap().paths = std::rc::Rc::new(vec!["small".into()]);
    facts.diff.active = scope.values.keys().map(|key| (1, key.clone())).collect();
    facts.fit(4096, &|value| {
        crate::cache::encoded_entry("key", value).is_some()
    });
    assert_eq!(facts.diff.scopes[&1].values.len(), 2);
    assert!(!facts.diff.scopes[&1].values.contains_key("pair-0000"));
    assert!(facts.diff.scopes[&1].values.contains_key("pair-0001"));
    assert!(facts.diff.scopes[&1].values.contains_key("pair-0002"));
}

#[test]
fn dependency_weights_account_for_nested_json_escaping() {
    for paths in [
        vec![],
        vec!["plain".to_owned()],
        vec![
            "quote\"\\\n\r\t\u{8}\u{c}\0\u{1}\u{7f}é".into(),
            "second".into(),
        ],
    ] {
        let encoded = serde_json::to_string(&serde_json::to_string(&paths).unwrap()).unwrap();
        assert_eq!(
            dependency_weight(&paths) + paths.len().saturating_sub(1) + 4,
            encoded.len()
        );
    }
}

#[test]
fn active_statistics_displace_inactive_metadata_under_the_entry_limit() {
    let mut facts = statistics_fixture(60);
    let stack_metadata = "stack-tip";
    facts.metadata.insert(
        stack_metadata.into(),
        CommitMeta::new(stack_metadata, 0, "Current stack"),
    );
    facts.touch_metadata(stack_metadata);
    for index in 0..3_000 {
        let oid = format!("{index:040x}");
        facts.metadata.insert(
            oid.clone(),
            CommitMeta::new(oid.clone(), 0, "Archived subject ".repeat(12)),
        );
        facts.touch(&oid);
    }
    facts.diff.active = facts.diff.scopes[&1]
        .values
        .keys()
        .map(|key| (1, key.clone()))
        .collect();
    let fits = |facts: &Facts| crate::cache::encoded_entry_checked("key", facts).is_ok();
    assert!(!fits(&facts));
    facts.fit(4_096, &fits);
    assert!(fits(&facts));
    assert_eq!(facts.diff.scopes[&1].values.len(), 60);
    assert!(facts.metadata.contains_key(stack_metadata));
    assert!(facts.metadata.len() < 3_001);
    assert!(facts.metadata.len() > 1);
}

#[test]
fn count_compaction_retains_metadata_read_for_the_current_stack() {
    let mut facts = Facts::default();
    for key in ["active", "recent"] {
        facts
            .metadata
            .insert(key.into(), CommitMeta::new(key, 0, key));
    }
    facts.touch_metadata("active");
    facts.touch("recent");
    facts.compact(1);
    assert!(facts.metadata.contains_key("active"));
    assert!(!facts.recency.contains_key("recent"));
}
