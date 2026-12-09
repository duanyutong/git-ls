#![allow(clippy::expect_used)]

mod support;
use support::TestRepo;

fn write(repo: &TestRepo, name: &str, content: impl AsRef<[u8]>) {
    let path = repo.path().join(name);
    std::fs::create_dir_all(path.parent().expect("fixture directory")).expect("fixture directory");
    std::fs::write(path, content).expect("fixture file");
}

fn run(repo: &TestRepo, backend: &str, options: &[&str]) -> (String, String) {
    run_environment(repo, backend, options, &[])
}

fn run_environment(
    repo: &TestRepo,
    backend: &str,
    options: &[&str],
    environment: &[(&str, &str)],
) -> (String, String) {
    let output = repo
        .command(assert_cmd::cargo::cargo_bin!("git-ls"))
        .args([
            "--backend",
            backend,
            "--layout",
            "columns",
            "--color",
            "never",
            "--debug",
        ])
        .args(options)
        .envs(environment.iter().copied())
        .assert()
        .success();
    (
        String::from_utf8(output.get_output().stdout.clone()).expect("output"),
        String::from_utf8(output.get_output().stderr.clone()).expect("diagnostics"),
    )
}

fn row<'a>(output: &'a str, branch: &str) -> &'a str {
    output
        .lines()
        .find(|line| line.contains(branch))
        .expect("branch row")
}

#[test]
fn measures_combined_layer_changes_with_renames_binary_files_and_shared_ancestry() {
    let repo = TestRepo::new();
    write(&repo, "data", "one\ntwo\nthree\n");
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/base"]);
    write(&repo, "data", "changed\ntwo\nthree\nfour\n");
    repo.commit("temporary change");
    write(&repo, "data", "one\ntwo\nthree\nfour\n");
    repo.commit("retain only final change");
    repo.git(&["checkout", "-b", "feature/child"]);
    write(&repo, "data", "one\nthree\nfour\n");
    repo.commit("remove second line");
    repo.git(&["branch", "feature/alias"]);
    repo.git(&["checkout", "-b", "feature/rename", "feature/base"]);
    repo.git(&["mv", "data", "renamed\tfile\nname"]);
    write(&repo, "binary", b"\0new binary\0");
    repo.commit("rename and add binary");
    repo.git(&["checkout", "-b", "feature/edited", "feature/base"]);
    repo.git(&["mv", "data", "edited"]);
    write(&repo, "edited", "one\ntwo\nthree\nfour\nfive\n");
    repo.commit("edit a renamed file");
    std::fs::create_dir(repo.path().join("nested")).expect("nested directory");
    repo.git(&["config", "diff.relative", "true"]);
    for backend in ["gix", "shell"] {
        let (output, _) = run(&repo, backend, &["-vv"]);
        assert!(row(&output, "feature/base").contains("+1 -0"), "{output}");
        assert!(row(&output, "feature/child").contains("+0 -1"), "{output}");
        assert!(row(&output, "feature/rename").contains("+0 -0"), "{output}");
        assert!(row(&output, "feature/edited").contains("+1 -0"), "{output}");
        assert_eq!(
            output.matches("retain only final change").count(),
            1,
            "{output}"
        );
        let (cached, debug) = run(&repo, backend, &["-vv"]);
        assert!(debug.contains("cache=hit"), "{debug}");
        assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
        assert!(debug.contains("diff_cache_hits=4"), "{debug}");
        assert_eq!(cached, output);
        assert_eq!(cached, run(&repo, backend, &["-vv", "--no-cache"]).0);
        let (plain, debug) = run(&repo, backend, &["-vv", "--no-diff-stat"]);
        assert!(!plain.contains("+1 -0"), "{plain}");
        assert!(!debug.contains("operation=diff_stat"), "{debug}");
        assert!(plain.contains("retain only final change"));
        let nested = repo
            .command(assert_cmd::cargo::cargo_bin!("git-ls"))
            .current_dir(repo.path().join("nested"))
            .args(["--backend", backend, "--color", "never", "-vv"])
            .assert()
            .success();
        let nested_output = String::from_utf8(nested.get_output().stdout.clone()).expect("output");
        assert!(
            row(&nested_output, "feature/base").contains("+1 -0"),
            "{nested_output}"
        );
    }
}

fn assert_count(repo: &TestRepo, backend: &str, expected: &str) {
    let (output, _) = run(repo, backend, &["-vv"]);
    assert!(row(&output, "feature/topic").contains(expected), "{output}");
    assert_eq!(output, run(repo, backend, &["-vv", "--no-cache"]).0);
    let (warm, debug) = run(repo, backend, &["-vv"]);
    assert_eq!(warm, output);
    assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
}

#[test]
fn invalidates_statistics_for_effective_worktree_index_info_and_global_attributes() {
    for backend in ["gix", "shell"] {
        let repo = TestRepo::new();
        repo.commit("root");
        repo.git(&["checkout", "-b", "feature/topic"]);
        write(&repo, "data", "line\n");
        repo.commit("topic");
        assert_count(&repo, backend, "+1 -0");
        write(&repo, ".gitattributes", "data -diff\n");
        assert_count(
            &repo,
            backend,
            if backend == "gix" { "+1 -0" } else { "+0 -0" },
        );
        repo.git(&["add", ".gitattributes"]);
        std::fs::remove_file(repo.path().join(".gitattributes"))
            .expect("remove working attributes");
        assert_count(&repo, backend, "+0 -0");
        repo.git(&["rm", "--cached", ".gitattributes"]);
        assert_count(&repo, backend, "+1 -0");
        write(&repo, ".git/info/attributes", "data -diff\n");
        assert_count(&repo, backend, "+0 -0");
        write(&repo, ".git/info/attributes", "");
        assert_count(&repo, backend, "+1 -0");
        write(&repo, "global-attributes", "data -diff\n");
        repo.git(&[
            "config",
            "core.attributesFile",
            repo.path()
                .join("global-attributes")
                .to_str()
                .expect("attribute path"),
        ]);
        assert_count(&repo, backend, "+0 -0");
        write(&repo, "global-attributes", "data diff=custom\n");
        repo.git(&["config", "diff.custom.binary", "true"]);
        assert_count(&repo, backend, "+0 -0");
        repo.git(&["config", "diff.custom.binary", "false"]);
        assert_count(&repo, backend, "+1 -0");
    }
}

#[test]
fn shares_graph_facts_but_keeps_attribute_sensitive_statistics_worktree_specific() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "data", "line\n");
    repo.commit("topic");
    let linked = tempfile::tempdir().expect("linked worktree directory");
    repo.git(&[
        "worktree",
        "add",
        "--detach",
        linked.path().to_str().expect("worktree path"),
        "HEAD",
    ]);
    std::fs::write(linked.path().join(".gitattributes"), "data -diff\n")
        .expect("linked attributes");
    for backend in ["gix", "shell"] {
        assert_count(&repo, backend, "+1 -0");
        let linked_output = repo
            .command(assert_cmd::cargo::cargo_bin!("git-ls"))
            .current_dir(linked.path())
            .args(["--backend", backend, "--color", "never", "-vv"])
            .assert()
            .success();
        let output = String::from_utf8_lossy(&linked_output.get_output().stdout);
        let expected = if backend == "gix" { "+1 -0" } else { "+0 -0" };
        assert!(row(&output, "feature/topic").contains(expected), "{output}");
        assert_count(&repo, backend, "+1 -0");
    }
}

#[test]
fn batches_many_layers_and_skips_equal_trees_without_changing_endpoint_totals() {
    let repo = TestRepo::new();
    repo.commit("root");
    for index in 0..8 {
        repo.git(&["checkout", "-b", &format!("feature/{index}"), "main"]);
        write(&repo, "data", format!("{index}\n"));
        repo.commit("change");
    }
    repo.git(&["checkout", "-b", "feature/empty", "main"]);
    repo.commit("empty");
    for backend in ["gix", "shell"] {
        let (_, debug) = run(&repo, backend, &["-vv", "--no-cache"]);
        if backend == "gix" {
            assert!(debug.contains("native_diff_comparisons=8"), "{debug}");
        } else {
            assert!(debug.contains("diff_batch_launches=1"), "{debug}");
        }
        assert!(debug.contains("diff_equal_tree_skips=1"), "{debug}");
        run(&repo, backend, &["-vv", "--refresh-cache"]);
        let (_, debug) = run(&repo, backend, &["-vv"]);
        assert!(debug.contains("diff_cache_hits=9"), "{debug}");
        assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
        assert!(!debug.contains("stage=cache_revalidation"), "{debug}");
    }
}

#[test]
fn typed_boolean_batch_preserves_effective_values_and_rejects_invalid_ones() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "data", "one\n");
    repo.commit("topic");
    for key in ["git-ls.diffStat", "git-ls.cache", "git-ls.cacheMaintenance"] {
        repo.git(&["config", "--add", key, "false"]);
        repo.git(&["config", "--add", key, "true"]);
    }
    assert!(run(&repo, "gix", &["-vv"]).0.contains("+1 -0"));
    repo.git(&["config", "--add", "git-ls.cache", "invalid"]);
    repo.command(assert_cmd::cargo::cargo_bin!("git-ls"))
        .assert()
        .failure()
        .stdout("");
}

#[test]
fn shell_statistics_support_sha256_roots_and_stacks() {
    let repo = TestRepo::new();
    std::fs::remove_dir_all(repo.path().join(".git")).expect("replace repository");
    repo.git(&[
        "-c",
        "init.templateDir=",
        "init",
        "-b",
        "main",
        "--object-format=sha256",
    ]);
    repo.git(&["config", "user.name", "Example"]);
    repo.git(&["config", "user.email", "example@example.invalid"]);
    repo.git(&["config", "commit.gpgSign", "false"]);
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "data", "one\n");
    repo.commit("topic");
    repo.git(&["checkout", "--orphan", "feature/island"]);
    write(&repo, "data", "one\ntwo\n");
    repo.commit("island");
    let (output, debug) = run(&repo, "shell", &["-vv"]);
    assert!(row(&output, "feature/topic").contains("+1 -0"), "{output}");
    assert!(row(&output, "feature/island").contains("+2 -0"), "{output}");
    assert!(debug.contains("diff_batch_launches=1"), "{debug}");
}

#[test]
fn cli_and_boolean_configuration_override_the_verbosity_preset() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "data", "one\ntwo\n");
    repo.commit("topic");
    for backend in ["gix", "shell"] {
        for level in ["0", "1", "2"] {
            let (output, debug) = run(&repo, backend, &["--verbosity", level]);
            assert_eq!(output.contains("+2 -0"), level == "2");
            assert_eq!(debug.contains("operation=diff_stat"), level == "2");
        }
        repo.git(&["config", "git-ls.diffStat", "false"]);
        assert!(!run(&repo, backend, &["-vv"]).0.contains("+2 -0"));
        assert!(
            run(&repo, backend, &["--verbosity", "0", "--diff-stat"])
                .0
                .contains("+2 -0")
        );
        repo.git(&["config", "git-ls.diffStat", "2"]);
        assert!(
            run(&repo, backend, &["--verbosity", "0"])
                .0
                .contains("+2 -0")
        );
        assert!(!run(&repo, backend, &["--no-diff-stat"]).0.contains("+2 -0"));
        repo.git(&["config", "git-ls.diffStat", ""]);
        assert!(!run(&repo, backend, &["-vv"]).0.contains("+2 -0"));
        repo.git(&["config", "--unset", "git-ls.diffStat"]);
    }
    repo.git(&["config", "git-ls.diffStat", "invalid"]);
    repo.command(assert_cmd::cargo::cargo_bin!("git-ls"))
        .assert()
        .failure()
        .stdout("");
}

#[test]
fn unrelated_layers_are_compared_with_the_empty_tree() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "--orphan", "feature/island"]);
    write(&repo, "data", "first\nsecond\n");
    repo.commit("island root");
    write(&repo, "data", "first\nsecond\nthird\n");
    repo.commit("island tip");
    repo.git(&["checkout", "--orphan", "feature/second"]);
    write(&repo, "data", "other\n");
    repo.commit("second island");
    for backend in ["gix", "shell"] {
        let (output, debug) = run(&repo, backend, &["-vv"]);
        assert!(row(&output, "feature/island").contains("+3 -0"), "{output}");
        assert!(row(&output, "feature/second").contains("+1 -0"), "{output}");
        assert!(row(&output, "feature/island").contains("(orphaned)"));
        if backend == "shell" {
            let hash = debug
                .lines()
                .find(|line| line.contains("operation=subprocess_hash_object"))
                .expect("empty-tree resolution");
            assert!(hash.contains("calls=1"), "{debug}");
        } else {
            assert!(
                !debug.contains("operation=subprocess_hash_object"),
                "{debug}"
            );
        }
    }
}

#[test]
fn compares_merge_endpoints_and_coalesces_distinct_commits_with_identical_trees() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/base"]);
    write(&repo, "data", "one\n");
    let base = repo.commit("base");
    repo.git(&["checkout", "-b", "side", "main"]);
    write(&repo, "side", "two\nthree\n");
    repo.commit("side");
    repo.git(&["checkout", "-b", "feature/merged", "feature/base"]);
    repo.git(&["merge", "--no-ff", "side", "-m", "merge"]);
    repo.git(&["branch", "-D", "side"]);
    repo.git(&["checkout", "-b", "feature/twin", "feature/base"]);
    repo.git(&["commit", "--amend", "-m", "same tree, different commit"]);
    assert_ne!(repo.git(&["rev-parse", "HEAD"]), base);
    for backend in ["gix", "shell"] {
        let (output, debug) = run(&repo, backend, &["-vv", "--no-cache"]);
        assert!(row(&output, "feature/base").contains("+1 -0"), "{output}");
        assert!(row(&output, "feature/twin").contains("+1 -0"), "{output}");
        assert!(row(&output, "feature/merged").contains("+2 -0"), "{output}");
        assert!(debug.contains("diff_unique_pairs=3"), "{debug}");
        assert!(debug.contains("diff_tree_pairs=2"), "{debug}");
    }
}

#[test]
fn cold_extension_and_metadata_only_amendments_use_at_most_one_numeric_batch() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "data", "one\n");
    repo.commit("topic");
    for backend in ["gix", "shell"] {
        let (_, cold) = run(
            &repo,
            backend,
            &["-vv", "--refresh-cache", "--no-cache-maintenance"],
        );
        let batch = if backend == "gix" {
            "native_diff_comparisons=1"
        } else {
            "diff_batch_launches=1"
        };
        assert!(cold.contains(batch), "{cold}");
        let (_, warm) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(!warm.contains("operation=subprocess_diff"), "{warm}");
        repo.git(&["config", "core.editor", "false"]);
        let (_, editor) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(!editor.contains("operation=subprocess_diff"), "{editor}");
        repo.git(&[
            "commit",
            "--amend",
            "--allow-empty",
            "-m",
            "amended metadata",
        ]);
        let (output, amended) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(!amended.contains("operation=subprocess_diff"), "{amended}");
        assert!(amended.contains("diff_tree_cache_hits=1"), "{amended}");
        assert_eq!(output, run(&repo, backend, &["-vv", "--no-cache"]).0);
        write(&repo, "data", format!("one\ntwo\n{backend}\n"));
        repo.commit("another change");
        let (output, extended) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        let batch = if backend == "gix" {
            "native_diff_comparisons=1"
        } else {
            "diff_batch_launches=1"
        };
        assert!(extended.contains(batch), "{extended}");
        assert_eq!(output, run(&repo, backend, &["-vv", "--no-cache"]).0);
    }
}

#[test]
fn attributes_of_a_deleted_branch_do_not_invalidate_requested_statistics() {
    let repo = TestRepo::new();
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/old"]);
    write(&repo, "old", "old\n");
    let old = repo.commit("old branch");
    repo.git(&["checkout", "-b", "feature/topic", "main"]);
    write(&repo, "new", "new\n");
    repo.commit("topic");
    for backend in ["gix", "shell"] {
        repo.git(&["branch", "-f", "feature/old", &old]);
        write(&repo, ".git/info/attributes", "");
        run(&repo, backend, &["-vv", "--refresh-cache"]);
        repo.git(&["branch", "-D", "feature/old"]);
        let (expected, _) = run(&repo, backend, &["-vv"]);
        write(&repo, ".git/info/attributes", "old -diff\n");
        let (output, debug) = run(&repo, backend, &["-vv"]);
        assert_eq!(output, expected);
        assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
    }
}

#[test]
fn diagnostics_explain_statistics_misses_and_publication_without_values() {
    for backend in ["gix", "shell"] {
        let repo = TestRepo::new();
        repo.commit("root");
        repo.git(&["checkout", "-b", "feature/topic"]);
        write(&repo, "data", "line\n");
        repo.commit("topic");
        let (_, cold) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(cold.contains("status=miss reason=context_absent"), "{cold}");
        assert!(cold.contains("cache_publication=published"), "{cold}");
        let (_, warm) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(warm.contains("status=hit reason=valid"), "{warm}");
        repo.git(&["config", "diff.algorithm", "minimal"]);
        let (_, config) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(
            config.contains("status=miss reason=configuration_changed"),
            "{config}"
        );
        write(&repo, ".git/info/attributes", "data -diff\n");
        let (_, attributes) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(
            attributes.contains("status=miss reason=attributes_changed"),
            "{attributes}"
        );
        write(&repo, "data", "next\n");
        repo.commit("next");
        let (_, changed) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(
            changed.contains("status=miss reason=pair_absent"),
            "{changed}"
        );
        for debug in [&cold, &warm, &config, &attributes, &changed] {
            assert!(!debug.contains("diff.algorithm=minimal"), "{debug}");
        }
    }
}

#[test]
fn unrelated_branch_and_fetch_configuration_preserves_warm_statistics() {
    for backend in ["gix", "shell"] {
        let repo = TestRepo::new();
        repo.commit("root");
        repo.git(&["checkout", "-b", "feature/topic"]);
        write(&repo, "data", "line\n");
        repo.commit("topic");
        run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        for (key, value) in [
            ("branch.feature/topic.description", "Annotation"),
            ("fetch.prune", "true"),
            ("push.default", "current"),
            ("user.name", "Other identity"),
        ] {
            repo.git(&["config", key, value]);
            let (output, debug) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
            assert!(debug.contains("diff_cache_hits=1"), "{debug}");
            assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
            assert_eq!(output, run(&repo, backend, &["-vv", "--no-cache"]).0);
        }
        repo.git(&["config", "diff.algorithm", "minimal"]);
        let (_, debug) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(debug.contains("reason=configuration_changed"), "{debug}");
        repo.git(&["config", "unclassified.setting", "value"]);
        let (_, debug) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(debug.contains("reason=configuration_changed"), "{debug}");
    }
}

#[test]
fn adjacent_endpoint_discovery_skips_unchanged_subtrees_and_matches_live_counts() {
    for backend in ["gix", "shell"] {
        let repo = TestRepo::new();
        for index in 0..128 {
            write(
                &repo,
                &format!("directory-{index:03}/data"),
                format!("base {index}\n"),
            );
        }
        repo.commit("root");
        repo.git(&["checkout", "-b", "feature/topic"]);
        for index in 0..128 {
            write(
                &repo,
                &format!("directory-{index:03}/data"),
                format!("changed {index}\n"),
            );
        }
        repo.commit("large layer");
        run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        write(&repo, "directory-000/data", "changed again 0\nextra\n");
        repo.commit("one file edit");
        let (output, debug) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        assert!(
            debug
                .lines()
                .any(|line| line.ends_with("diff_dependency_reuses=1")),
            "{debug}"
        );
        if backend == "gix" {
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_discovered_paths=1")),
                "{debug}"
            );
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_discovery_tree_reads=4")),
                "{debug}"
            );
        }
        if backend == "gix" {
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_incremental_reuses=1")),
                "{debug}"
            );
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_incremental_pathspecs=1")),
                "{debug}"
            );
        } else {
            assert!(!debug.contains("diff_incremental_reuses="), "{debug}");
        }
        assert_eq!(output, run(&repo, backend, &["-vv", "--no-cache"]).0);
        assert!(
            row(&output, "feature/topic").contains("+129 -128"),
            "{output}"
        );
        let (refreshed, direct) = run(
            &repo,
            backend,
            &["-vv", "--refresh-cache", "--no-cache-maintenance"],
        );
        assert_eq!(refreshed, output);
        if backend == "gix" {
            assert!(
                direct
                    .lines()
                    .any(|line| line.ends_with("diff_discovery_tree_reads=258")),
                "{direct}"
            );
        }
    }
}

fn incremental_layer() -> TestRepo {
    let repo = TestRepo::new();
    for index in 0..64 {
        write(
            &repo,
            &format!("nested/path-{index:03}"),
            format!("base {index}\n"),
        );
    }
    write(&repo, "nested/[literal]\tname\n", "base unusual\n");
    repo.commit("root");
    repo.git(&["checkout", "-b", "feature/topic"]);
    for index in 0..64 {
        write(
            &repo,
            &format!("nested/path-{index:03}"),
            format!("layer {index}\n"),
        );
    }
    write(&repo, "nested/[literal]\tname\n", "layer unusual\n");
    repo.commit("large layer");
    run(&repo, "gix", &["-vv", "--no-cache-maintenance"]);
    repo
}

fn assert_incremental_parity(repo: &TestRepo, expected: bool) {
    let (output, debug) = run(repo, "gix", &["-vv", "--no-cache-maintenance"]);
    assert_eq!(
        debug.contains("diff_incremental_reuses=1"),
        expected,
        "{debug}"
    );
    assert_eq!(output, run(repo, "gix", &["-vv", "--no-cache"]).0);
    assert_eq!(output, run(repo, "shell", &["-vv", "--no-cache"]).0);
}

#[test]
fn incremental_subtotals_match_git_for_literal_names_reverts_and_binary_transitions() {
    let repo = incremental_layer();
    for content in [
        "edit\nextra\n",
        "base unusual\n",
        "\0binary\0",
        "text again\n",
    ] {
        write(&repo, "nested/[literal]\tname\n", content);
        repo.commit("edit unusual file");
        assert_incremental_parity(&repo, true);
    }
    write(&repo, "nested/[literal]\tname\n", "nested edit\nextra\n");
    repo.commit("edit before nested invocation");
    let nested = repo
        .command(assert_cmd::cargo::cargo_bin!("git-ls"))
        .current_dir(repo.path().join("nested"))
        .args([
            "--backend",
            "gix",
            "--layout",
            "columns",
            "--color",
            "never",
            "-vv",
            "--debug",
            "--no-cache-maintenance",
        ])
        .assert()
        .success();
    assert!(
        String::from_utf8_lossy(&nested.get_output().stderr).contains("diff_incremental_reuses=1")
    );
    assert_eq!(
        String::from_utf8_lossy(&nested.get_output().stdout),
        run(&repo, "gix", &["-vv", "--no-cache"]).0
    );
}

#[test]
fn incremental_subtotals_reject_rename_candidates_and_changed_attribute_proofs() {
    let repo = incremental_layer();
    write(&repo, "new-file", "new\n");
    repo.commit("add a rename candidate");
    assert_incremental_parity(&repo, false);
    repo.git(&["mv", "new-file", "renamed-file"]);
    repo.commit("rename a file");
    assert_incremental_parity(&repo, false);
    std::fs::remove_file(repo.path().join("nested/path-000")).expect("remove file");
    repo.commit("delete a file");
    assert_incremental_parity(&repo, false);
    write(&repo, ".git/info/attributes", "nested/path-001 -diff\n");
    write(&repo, "nested/path-002", "edit\n");
    repo.commit("edit under changed attributes");
    assert_incremental_parity(&repo, false);
}

#[cfg(unix)]
#[test]
fn incremental_subtotals_reject_mode_and_symlink_changes() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    let repo = incremental_layer();
    std::fs::set_permissions(
        repo.path().join("nested/path-000"),
        std::fs::Permissions::from_mode(0o755),
    )
    .expect("executable mode");
    repo.commit("change mode");
    assert_incremental_parity(&repo, false);
    std::fs::remove_file(repo.path().join("nested/path-001")).expect("remove file");
    symlink("path-002", repo.path().join("nested/path-001")).expect("symlink");
    repo.commit("replace with symlink");
    assert_incremental_parity(&repo, false);
}

fn import_large_layer(repo: &TestRepo, branch: &str, base: &str, layer: usize, revision: usize) {
    use std::fmt::Write as _;
    let mut input = format!(
        "commit refs/heads/{branch}\ncommitter Fixture <fixture@example.invalid> 1700000000 +0000\ndata 6\nlayer\nfrom {base}\n"
    );
    for index in 0..2000 {
        let content = if index == 0 {
            format!("revision {revision}\n")
        } else {
            "content\n".into()
        };
        writeln!(
            input,
            "M 100644 inline layer-{layer}/file-{index:04}-{}\ndata {}\n{content}",
            "x".repeat(80),
            content.len()
        )
        .expect("fixture record");
    }
    repo.command("git")
        .args(["fast-import", "--quiet", "--force"])
        .write_stdin(input)
        .assert()
        .success();
}

#[test]
fn repeated_large_stack_top_edits_preserve_the_active_working_set() {
    for backend in ["gix", "shell"] {
        let repo = TestRepo::new();
        let mut base = repo.commit("root");
        for layer in 0..3 {
            let branch = format!("feature/layer-{layer}");
            import_large_layer(&repo, &branch, &base, layer, 0);
            base = repo.git(&["rev-parse", &branch]);
        }
        run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
        let base = repo.git(&["rev-parse", "feature/layer-1"]);
        for revision in 1..=4 {
            import_large_layer(&repo, "feature/layer-2", &base, 2, revision);
            let (output, changed) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
            assert!(
                changed
                    .lines()
                    .any(|line| line.ends_with("diff_cache_hits=2")),
                "{changed}"
            );
            assert!(
                changed
                    .lines()
                    .any(|line| line.ends_with("diff_cache_misses=1")),
                "{changed}"
            );
            let (warm, debug) = run(&repo, backend, &["-vv", "--no-cache-maintenance"]);
            assert_eq!(warm, output);
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_cache_hits=3")),
                "{debug}"
            );
            assert!(!debug.contains("operation=subprocess_diff"), "{debug}");
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_attribute_records=0")),
                "{debug}"
            );
            assert!(
                debug
                    .lines()
                    .any(|line| line.ends_with("diff_validated_paths=6000")),
                "{debug}"
            );
        }
        assert_eq!(
            run(&repo, backend, &["-vv"]).0,
            run(&repo, backend, &["-vv", "--no-cache"]).0
        );
    }
}

#[test]
fn saturated_tree_history_does_not_force_unchanged_stack_diffs() {
    use std::fmt::Write as _;
    use std::hash::{DefaultHasher, Hash, Hasher};

    let repo = TestRepo::new();
    let mut base = repo.commit("root");
    let mut input = String::new();
    for layer in 1..=71 {
        let branch = format!("refs/heads/layer-{layer:02}");
        writeln!(
            input,
            "commit {branch}\ncommitter Fixture <fixture@example.invalid> 1700000000 +0000\ndata 6\nlayer\nfrom {base}\nM 100644 inline path-{layer:02}\ndata 5\nline\n"
        )
        .expect("fixture record");
        base = branch;
    }
    repo.command("git")
        .args(["fast-import", "--quiet"])
        .write_stdin(input)
        .assert()
        .success();
    run(&repo, "gix", &["--no-diff-stat", "--no-cache-maintenance"]);

    let file = repo
        .path()
        .join(".git/git-ls/cache/v1/facts-gix-native-v1.json");
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).expect("facts entry"))
            .expect("facts envelope");
    let mut facts: serde_json::Value =
        serde_json::from_str(envelope["payload"].as_str().expect("payload"))
            .expect("facts payload");
    for index in 1..=2253 {
        let key = format!("{index:040x}");
        facts["diff"]["trees"][&key] = serde_json::json!("f".repeat(40));
        facts["recency"][&key] = serde_json::json!(index);
    }
    facts["clock"] = serde_json::json!(2253);
    let history = "e".repeat(40);
    facts["metadata"][&history] = serde_json::json!({
        "oid": history,
        "short_oid": "eeeeeee",
        "subject": "",
        "timestamp": 1_700_000_000,
    });
    envelope["payload"] = serde_json::json!(facts.to_string());
    let padding = 1024 * 1024 - 4096 - envelope.to_string().len();
    facts["metadata"][&history]["subject"] = serde_json::json!("x".repeat(padding));
    let payload = facts.to_string();
    let mut hasher = DefaultHasher::new();
    payload.hash(&mut hasher);
    envelope["checksum"] = serde_json::json!(hasher.finish());
    envelope["payload"] = serde_json::json!(payload);
    std::fs::write(file, envelope.to_string()).expect("saturated facts entry");

    let options = ["-vv", "--no-cache-maintenance"];
    let (output, seed) = run(&repo, "gix", &options);
    assert!(seed.contains("diff_cache_misses=71"), "{seed}");
    for _ in 0..2 {
        let (warm, debug) = run(&repo, "gix", &options);
        assert_eq!(warm, output);
        assert!(debug.contains("perf cache=hit"), "{debug}");
        assert!(debug.contains("diff_cache_hits=71"), "{debug}");
        assert!(debug.contains("persistent_metadata_hits=72"), "{debug}");
        assert!(!debug.contains("diff_discovery_tree_reads="), "{debug}");
        assert!(!debug.contains("operation=subprocess_diff "), "{debug}");
    }
    assert!(seed.contains("inactive_tree_mappings_evicted="), "{seed}");
    assert_eq!(output, run(&repo, "gix", &["-vv", "--no-cache"]).0);
}

#[test]
fn incremental_orphan_layers_allow_regular_additions_and_deletions_without_rename_sources() {
    let repo = TestRepo::new();
    repo.commit("main root");
    repo.git(&["checkout", "--orphan", "feature/topic"]);
    for index in 0..64 {
        write(
            &repo,
            &format!("orphan-{index:03}"),
            format!("orphan {index}\n"),
        );
    }
    repo.commit("large orphan layer");
    run(&repo, "gix", &["-vv", "--no-cache-maintenance"]);
    write(&repo, "orphan-new", "new\n");
    repo.commit("add orphan file");
    assert_incremental_parity(&repo, true);
    std::fs::remove_file(repo.path().join("orphan-000")).expect("remove orphan file");
    repo.commit("delete orphan file");
    assert_incremental_parity(&repo, true);
}

#[test]
fn incremental_subtotals_bypass_pathspec_environment_overrides() {
    let repo = incremental_layer();
    for (index, key) in [
        "GIT_LITERAL_PATHSPECS",
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
    ]
    .into_iter()
    .enumerate()
    {
        write(&repo, "nested/path-000", format!("edit {index}\nextra\n"));
        repo.commit("edit under pathspec override");
        let environment = [(key, "1")];
        let (output, debug) = run_environment(
            &repo,
            "gix",
            &["-vv", "--no-cache-maintenance"],
            &environment,
        );
        assert!(!debug.contains("diff_incremental_reuses="), "{debug}");
        assert!(debug.contains("reason=pathspec_environment"), "{debug}");
        assert_eq!(
            output,
            run_environment(&repo, "gix", &["-vv", "--no-cache"], &environment).0
        );
    }
}

#[test]
fn repairs_a_partially_cached_stack_without_recomputing_it_again() {
    use std::collections::hash_map::DefaultHasher;
    use std::fmt::Write as _;
    use std::hash::{Hash as _, Hasher as _};

    let repo = TestRepo::new();
    let mut base = repo.commit("root");
    let mut records = String::new();
    let options = ["-vv", "--no-cache-maintenance"];
    for layer in 1..=60 {
        let branch = format!("refs/heads/repair-{layer:02}");
        writeln!(
            records,
            "commit {branch}\ncommitter Fixture <fixture@example.invalid> 1700000000 +0000\ndata 6\nlayer\nfrom {base}\nM 100644 inline entry-{layer:02}\ndata 5\nline\n"
        ).expect("fixture record");
        base = branch;
        if matches!(layer, 36 | 60) {
            repo.command("git")
                .args(["fast-import", "--quiet"])
                .write_stdin(std::mem::take(&mut records))
                .assert()
                .success();
        }
        if layer == 36 {
            run(&repo, "gix", &options);
        }
    }
    let file = repo
        .path()
        .join(".git/git-ls/cache/v1/facts-gix-native-v1.json");
    let mut envelope: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).expect("facts entry")).expect("envelope");
    let mut facts: serde_json::Value =
        serde_json::from_str(envelope["payload"].as_str().expect("payload")).expect("facts");
    for index in 0..2850 {
        let oid = format!("{index:040x}");
        facts["metadata"][&oid] = serde_json::json!({
            "oid": oid, "short_oid": "0000000", "subject": "archived subject ".repeat(8),
            "timestamp": 1_700_000_000,
        });
        facts["recency"][&oid] = serde_json::json!(index);
    }
    envelope["payload"] = serde_json::json!(facts.to_string());
    let padding_per_subject = (1024 * 1024 - 1_024 - envelope.to_string().len()) / 2_850;
    for meta in facts["metadata"]
        .as_object_mut()
        .expect("metadata")
        .values_mut()
    {
        if let Some(subject) = meta["subject"]
            .as_str()
            .filter(|s| s.starts_with("archived"))
        {
            meta["subject"] =
                serde_json::json!(format!("{subject}{}", "x".repeat(padding_per_subject)));
        }
    }
    let payload = facts.to_string();
    let mut hasher = DefaultHasher::new();
    payload.hash(&mut hasher);
    envelope["checksum"] = serde_json::json!(hasher.finish());
    envelope["payload"] = serde_json::json!(payload);
    assert!(envelope.to_string().len() < 1024 * 1024);
    std::fs::write(file, envelope.to_string()).expect("partial facts");

    let (output, repair) = run(&repo, "gix", &options);
    assert!(repair.contains("diff_cache_hits=36"), "{repair}");
    assert!(repair.contains("diff_cache_misses=24"), "{repair}");
    for _ in 0..2 {
        let (repeat, debug) = run(&repo, "gix", &options);
        assert_eq!(repeat, output);
        assert!(debug.contains("perf cache=hit"), "{debug}");
        assert!(debug.contains("diff_cache_hits=60"), "{debug}");
        assert!(debug.contains("persistent_metadata_hits=61"), "{debug}");
        assert!(!debug.contains("diff_discovery_tree_reads="), "{debug}");
        assert!(!debug.contains("operation=subprocess_diff "), "{debug}");
        assert!(!debug.contains("cache_publication=published"), "{debug}");
    }
}

#[test]
fn native_and_shell_own_their_line_counts() {
    let repo = TestRepo::new();
    write(&repo, "text", b"line");
    repo.commit("base");
    repo.git(&["checkout", "-b", "feature/topic"]);
    write(&repo, "text", b"line\n");
    repo.commit("changed final newline");
    let (shell, _) = run(&repo, "shell", &["-vv", "--refresh-cache"]);
    assert!(row(&shell, "feature/topic").contains("+1 -1"));
    let cache = repo.path().join(".git/git-ls/cache/v1");
    let mut legacy: serde_json::Value = serde_json::from_slice(
        &std::fs::read(cache.join("facts-shell.json")).expect("shell facts"),
    )
    .expect("facts envelope");
    legacy["key"] = serde_json::json!(
        legacy["key"]
            .as_str()
            .expect("legacy key")
            .replace(r#""backend":"shell""#, r#""backend":"gix""#)
    );
    std::fs::write(cache.join("facts-gix.json"), legacy.to_string()).expect("legacy Gix facts");

    let reference = gix::open(repo.path()).expect("native repository");
    let base = reference
        .rev_parse_single("main^{tree}")
        .unwrap()
        .object()
        .unwrap()
        .try_into_tree()
        .unwrap();
    let head = reference
        .rev_parse_single("HEAD^{tree}")
        .unwrap()
        .object()
        .unwrap()
        .try_into_tree()
        .unwrap();
    let stat = base.changes().unwrap().stats(&head).unwrap();
    let expected = format!("+{} -{}", stat.lines_added, stat.lines_removed);
    let (native, debug) = run(&repo, "gix", &["-vv"]);
    assert!(row(&native, "feature/topic").contains(&expected));
    assert!(debug.contains("native_diff_comparisons=1"));
    assert!(!debug.contains("operation=subprocess_diff "));
    let (_, debug) = run(&repo, "gix", &["-vv"]);
    assert!(debug.contains("diff_cache_hits=1"));
    assert!(!debug.contains("native_diff_comparisons="));
}
