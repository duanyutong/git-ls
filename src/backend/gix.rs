use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

mod config;
mod diff;
mod grafts;
mod graph;
mod native;

use gix::bstr::ByteSlice as _;

use crate::error::{GitLsError, Result};
use crate::model::CommitMeta;

use super::metadata::{insert_commit_meta, missing_commit_aliases};
use super::process::ProcessGit;
use super::shell::{shell_query_branch_names, shell_query_revset};
use super::traits::{
    AncestryBackend, BranchlessQueries, CommitMetadataBackend, DiffStatBackend,
    RepositoryStateBackend,
};

/// Native Git repository access with external `git-branchless` queries for its revset language.
pub(crate) struct GixBackend {
    repo: gix::Repository,
    command: ProcessGit,
    native_context: RefCell<Option<native::Context>>,
    parents: RefCell<HashMap<gix::ObjectId, Vec<gix::ObjectId>>>,
    selection: RefCell<Option<graph::TipAnalysis>>,
    summaries: RefCell<Option<super::graph::LinearPaths<gix::ObjectId>>>,
    shallow: HashSet<gix::ObjectId>,
    grafts: grafts::ParentOverrides,
}

impl GixBackend {
    pub(crate) fn configuration(&self) -> gix::config::Snapshot<'_> {
        self.repo.config_snapshot()
    }

    fn open_repository(directory: impl AsRef<std::path::Path>) -> Result<gix::Repository> {
        let parameters = config::command_config()?;
        gix::ThreadSafeRepository::discover_with_environment_overrides_opts(
            directory,
            gix::discover::upwards::Options::default(),
            |mut options, _| {
                options.permissions.config.git_binary = false;
                options.permissions.attributes.git_binary = false;
                options.cli_overrides(parameters)
            },
        )
        .map(|repo| repo.to_thread_local())
        .map_err(|source| GitLsError::gix("discover repository", source))
    }

    pub(crate) fn discover_from(directory: impl AsRef<std::path::Path>) -> Result<Self> {
        let mut repo = Self::open_repository(directory)?;
        grafts::resolve_replacements(&mut repo)?;
        let grafts = grafts::read(&repo)?;
        repo.object_cache_size_if_unset(4 * 1024 * 1024);
        let shallow = repo
            .shallow_commits()
            .map_err(|error| GitLsError::gix("read shallow boundary", error))?
            .map_or_else(HashSet::new, |ids| ids.iter().copied().collect());
        Ok(Self {
            repo,
            shallow,
            grafts,
            command: ProcessGit::default(),
            native_context: RefCell::default(),
            parents: RefCell::default(),
            selection: RefCell::default(),
            summaries: RefCell::default(),
        })
    }

    pub(super) fn object_id(oid: &str) -> Result<gix::ObjectId> {
        oid.parse::<gix::ObjectId>()
            .map_err(|source| GitLsError::invalid_object_id(oid, source))
    }

    fn commit_meta(&self, alias: &str) -> Result<CommitMeta> {
        let oid = Self::object_id(alias)?;
        let commit = self
            .repo
            .find_commit(oid)
            .map_err(|source| GitLsError::gix("find commit", source))?;
        let full_oid = commit.id().detach().to_string();
        let subject = commit
            .message()
            .map_err(|source| GitLsError::gix("read commit message", source))?
            .summary()
            .to_str_lossy()
            .into_owned();
        let timestamp = commit
            .time()
            .map_err(|source| GitLsError::gix("read commit timestamp", source))?
            .seconds;
        Ok(CommitMeta::new(full_oid, timestamp, subject))
    }
}

impl BranchlessQueries for GixBackend {
    fn query_revset(&self, revset: &str, hidden: bool) -> Result<Vec<String>> {
        shell_query_revset(&self.command, revset, hidden)
    }

    fn query_branch_names(&self, revset: &str, hidden: bool) -> Result<Vec<String>> {
        shell_query_branch_names(&self.command, revset, hidden)
    }

    fn query_rewrites(
        &self,
        oids: &[String],
        targets: &[String],
    ) -> Result<HashMap<String, String>> {
        super::shell::shell_query_rewrites(&self.command, oids, targets)
    }

    fn query_rewrites_in_path(
        &self,
        base: Option<&str>,
        head: &str,
        oids: &[String],
        targets: &[String],
    ) -> Result<HashMap<String, String>> {
        super::shell::shell_path_rewrites(&self.command, base, head, oids, targets)
    }
}

impl DiffStatBackend for GixBackend {
    fn diff_stats(&self, pairs: &[super::DiffPair]) -> Result<super::DiffBatch> {
        let trees = self
            .diff_tree_pairs(pairs, &mut HashMap::new())?
            .unwrap_or_default();
        self.native_stats(&trees, None)
    }

    fn diff_context(&self, paths: &[String]) -> Option<u64> {
        self.diff_snapshot(paths)
            .map(|context| crate::cache::hash(&(context.scope, context.fingerprint(paths))))
    }

    fn diff_snapshot<'a>(&self, paths: &'a [String]) -> Option<super::DiffContext<'a>> {
        let _perf = crate::diagnostics::stage("diff_context");
        if paths.iter().any(|path| path.contains('\u{fffd}')) {
            return None;
        }
        let mut context = self.native_context.borrow_mut();
        let fresh;
        let repo = if context.is_none() {
            &self.repo
        } else {
            fresh = Self::open_repository(self.repo.current_dir()).ok()?;
            &fresh
        };
        *context = native::Context::open(repo).ok();
        context.as_ref()?.snapshot(repo, paths)
    }

    fn supports_observed_diff(&self) -> bool {
        true
    }

    fn captured_diff_source(&self) -> Option<u64> {
        self.native_context
            .borrow()
            .as_ref()
            .map(|context| context.source)
    }

    fn captured_diff_snapshot<'a>(&self, paths: &'a [String]) -> Option<super::DiffContext<'a>> {
        if paths.iter().any(|path| path.contains('\u{fffd}')) {
            return None;
        }
        let context = self.native_context.borrow();
        let context = context.as_ref()?;
        context.snapshot(&context.repo, paths)
    }

    fn diff_tree_pairs(
        &self,
        pairs: &[super::DiffPair],
        trees: &mut HashMap<String, String>,
    ) -> Result<Option<Vec<super::DiffPair>>> {
        for id in super::diff::commit_ids(pairs) {
            if trees.contains_key(id) {
                continue;
            }
            let commit = self
                .repo
                .find_commit(Self::object_id(id)?)
                .map_err(|error| GitLsError::gix("find diff endpoint", error))?;
            let tree = commit
                .tree_id()
                .map_err(|error| GitLsError::gix("read endpoint tree", error))?;
            trees.insert(id.to_string(), tree.detach().to_string());
        }
        let empty = gix::ObjectId::empty_tree(self.repo.object_hash()).to_string();
        super::diff::resolved_pairs(pairs, trees, &empty).map(Some)
    }

    fn diff_paths(&self, pairs: &[super::DiffPair]) -> Result<Vec<Vec<String>>> {
        pairs.iter().map(|pair| self.tree_paths(pair)).collect()
    }

    fn incremental_stats(
        &self,
        previous: &super::DiffPair,
        current: &super::DiffPair,
        paths: &[String],
    ) -> Result<Option<super::DiffBatch>> {
        if [
            "GIT_LITERAL_PATHSPECS",
            "GIT_GLOB_PATHSPECS",
            "GIT_NOGLOB_PATHSPECS",
            "GIT_ICASE_PATHSPECS",
        ]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
        {
            crate::diagnostics::event(format_args!(
                "diff_incremental status=bypass reason=pathspec_environment"
            ));
            return Ok(None);
        }
        if !self.independent_paths(previous, current, paths)? {
            crate::diagnostics::event(format_args!(
                "diff_incremental status=bypass reason=path_shape"
            ));
            return Ok(None);
        }
        if native::Context::copies(&self.repo) {
            return Ok(None);
        }
        self.native_stats(&[previous.clone(), current.clone()], Some(paths))
            .map(Some)
    }

    fn diff_tree_stats(&self, pairs: &[super::DiffPair]) -> Result<super::DiffBatch> {
        self.native_stats(pairs, None)
    }
}

impl CommitMetadataBackend for GixBackend {
    fn cache_commit_metas(
        &self,
        oids: &[&str],
        cache: &mut HashMap<String, CommitMeta>,
    ) -> Result<()> {
        let _perf = crate::diagnostics::operation("metadata");
        for alias in missing_commit_aliases(oids, cache) {
            let meta = self.commit_meta(alias)?;
            insert_commit_meta(cache, alias, meta);
        }
        Ok(())
    }
}

impl RepositoryStateBackend for GixBackend {
    fn upstream_branches(&self) -> Result<HashMap<String, crate::model::MainReference>> {
        let mut result = HashMap::new();
        for reference in self
            .repo
            .references()
            .map_err(|error| GitLsError::gix("open references", error))?
            .local_branches()
            .map_err(|error| GitLsError::gix("iterate local branches", error))?
        {
            let reference =
                reference.map_err(|error| GitLsError::gix("read local branch", error))?;
            let direction = gix::remote::Direction::Fetch;
            if reference
                .remote_name(direction)
                .is_none_or(|name| name.as_bstr() == ".")
            {
                continue;
            }
            let Some(name) = reference
                .remote_tracking_ref_name(direction)
                .transpose()
                .map_err(|error| GitLsError::gix("resolve upstream name", error))?
            else {
                continue;
            };
            let Some(mut upstream) = self
                .repo
                .try_find_reference(name.as_ref())
                .map_err(|error| GitLsError::gix("find upstream reference", error))?
            else {
                continue;
            };
            let name = upstream.name().as_bstr().to_str_lossy().into_owned();
            let oid = upstream
                .follow_to_object()
                .map_err(|error| GitLsError::gix("resolve upstream reference", error))?;
            result.insert(
                reference.name().shorten().to_str_lossy().into_owned(),
                crate::model::MainReference {
                    name: name
                        .strip_prefix("refs/remotes/")
                        .unwrap_or(&name)
                        .to_string(),
                    oid: oid.detach().to_string(),
                    cached: true,
                },
            );
        }
        Ok(result)
    }

    fn captured_shallow_boundary(&self) -> Option<Vec<String>> {
        let mut boundary: Vec<_> = self.shallow.iter().map(ToString::to_string).collect();
        boundary.sort_unstable();
        Some(boundary)
    }

    fn local_branches_by_oid(&self) -> Result<HashMap<String, Vec<String>>> {
        let mut result: HashMap<String, Vec<String>> = HashMap::new();
        for reference in self
            .repo
            .references()
            .map_err(|source| GitLsError::gix("open references", source))?
            .local_branches()
            .map_err(|source| GitLsError::gix("iterate local branches", source))?
        {
            let mut reference =
                reference.map_err(|source| GitLsError::gix("read local branch", source))?;
            // Following a symbolic ref mutates its target; retain its own name.
            let name = reference.name().shorten().to_str_lossy().into_owned();
            let id = reference
                .follow_to_object()
                .map_err(|source| GitLsError::gix("resolve local branch", source))?;
            result
                .entry(id.detach().to_string())
                .or_default()
                .push(name);
        }
        Ok(result)
    }

    fn current_head_and_branch(&self) -> Result<(Option<String>, Option<String>)> {
        let Ok(head) = self.repo.head_id() else {
            return Ok((None, None));
        };
        let branch = self
            .repo
            .head_name()
            .map_err(|source| GitLsError::gix("read HEAD name", source))?
            .map(|name| name.shorten().to_str_lossy().into_owned());
        Ok((Some(head.detach().to_string()), branch))
    }

    fn main_branch_name(&self) -> Result<String> {
        Ok(self
            .repo
            .config_snapshot()
            .string("branchless.core.mainBranch")
            .map_or_else(
                || "main".to_string(),
                |value| value.to_str_lossy().into_owned(),
            ))
    }
}

impl AncestryBackend for GixBackend {
    fn prepare_ancestry(&self, main: &str, points: &[&str]) -> Result<()> {
        self.summaries.replace(None);
        let selection = self.selection.borrow();
        let Some(analysis) = selection.as_ref().filter(|analysis| analysis.main == main) else {
            return Ok(());
        };
        let Some(nodes) = &analysis.nodes else {
            return Ok(());
        };
        let points: HashSet<_> = points
            .iter()
            .map(|id| Self::object_id(id))
            .collect::<Result<_>>()?;
        crate::diagnostics::count("shared_ancestry_preparations", 1);
        if let Some(paths) = super::graph::linear_paths(nodes, &points) {
            crate::diagnostics::count("shared_ancestry_vertices", nodes.len());
            self.summaries.replace(Some(paths));
        }
        Ok(())
    }

    fn ancestry_summary(&self, main: &str, head: &str) -> Result<Option<super::AncestrySummary>> {
        if self
            .selection
            .borrow()
            .as_ref()
            .is_none_or(|selection| selection.main != main)
        {
            return Ok(None);
        }
        let summary = self
            .summaries
            .borrow()
            .as_ref()
            .and_then(|paths| paths.summary(&Self::object_id(head).ok()?));
        Ok(summary.map(|(base, points)| {
            crate::diagnostics::count("lane_summary_hits", 1);
            super::AncestrySummary {
                base: base.map(|id| id.to_string()),
                points: points
                    .into_iter()
                    .map(|(id, count)| (id.to_string(), count))
                    .collect(),
            }
        }))
    }

    fn unmerged_tips(&self, main: &str, tips: &[String]) -> Result<Vec<String>> {
        let analysis = self.analyse_tips(main, tips)?;
        let result = analysis.unmerged.clone();
        *self.selection.borrow_mut() = Some(analysis);
        self.summaries.replace(None);
        Ok(result)
    }

    fn independent_heads(&self, main: &str, tips: &[String]) -> Result<Vec<String>> {
        let mut sorted = tips.to_vec();
        sorted.sort();
        sorted.dedup();
        if let Some(analysis) = self.selection.borrow().as_ref()
            && analysis.main == main
            && analysis.unmerged == sorted
        {
            return Ok(analysis.heads.clone());
        }
        Ok(self.analyse_tips(main, &sorted)?.heads)
    }

    fn main_distances(
        &self,
        main: &str,
        bases: &[String],
    ) -> Result<HashMap<String, Option<usize>>> {
        self.distances(main, bases)
    }

    fn merge_base(&self, main_oid: &str, head_oid: &str) -> Result<Option<String>> {
        let _perf = crate::diagnostics::operation("merge_base");
        if let Some(selection) = self.selection.borrow().as_ref()
            && selection.main == main_oid
            && let Some(base) = selection.bases.get(head_oid)
        {
            crate::diagnostics::count("merge_base_selection_hits", 1);
            return Ok(base.clone());
        }
        crate::diagnostics::count("merge_base_searches", 1);
        let main_oid = Self::object_id(main_oid)?;
        let head_oid = Self::object_id(head_oid)?;
        if !self.grafts.is_empty() {
            return self
                .grafted_merge_base(main_oid, head_oid)
                .map(|id| id.map(|id| id.to_string()));
        }
        let bases = self
            .repo
            .merge_bases_many(main_oid, &[head_oid])
            .map_err(|source| GitLsError::gix("find merge base", source))?;
        Ok(bases.first().map(ToString::to_string))
    }

    fn ancestry_path(&self, base_oid: Option<&str>, head_oid: &str) -> Result<Vec<String>> {
        let _perf = crate::diagnostics::operation("ancestry_path");
        let head_oid = Self::object_id(head_oid)?;
        let mut walk =
            self.repo
                .rev_walk([head_oid])
                .sorting(gix::revision::walk::Sorting::ByCommitTime(
                    gix::traverse::commit::simple::CommitTimeOrder::NewestFirst,
                ));
        let base_oid = base_oid.map(Self::object_id).transpose()?;
        if let Some(base_oid) = base_oid {
            walk = walk.with_hidden([base_oid]);
        }

        let nodes = if self.grafts.is_empty() {
            let mut nodes = Vec::new();
            for info in walk
                .all()
                .map_err(|source| GitLsError::gix("walk revisions", source))?
            {
                let info =
                    info.map_err(|source| GitLsError::gix("read revision walk entry", source))?;
                let parents = self.effective_parents(info.id, info.parent_ids.into_vec());
                self.remember_parents(info.id, &parents);
                nodes.push((info.id, parents));
            }
            nodes
        } else {
            self.grafted_range([head_oid], base_oid, true)?
        };
        crate::diagnostics::count("ancestry_vertices", nodes.len());
        crate::diagnostics::count(
            "ancestry_edges",
            nodes.iter().map(|(_, parents)| parents.len()).sum(),
        );
        let included = base_oid.map(|base| super::graph::descendants(&nodes, base));
        let mut path: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter(|(index, _)| included.as_ref().is_none_or(|flags| flags[*index]))
            .map(|(_, (oid, _))| oid.to_string())
            .collect();
        crate::diagnostics::count("returned_commits", path.len());
        crate::diagnostics::maximum("peak_path_entries", path.len());
        crate::diagnostics::maximum("peak_parent_entries", self.parents.borrow().len());
        path.reverse();
        Ok(path)
    }
}
