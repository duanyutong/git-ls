//! Checked native tree statistics using the repository's configured diff rules.
use std::collections::BTreeSet;

use gix::bstr::ByteSlice as _;
use gix::diff::blob::Platform;
use gix::object::tree::diff::Change;
use gix::prelude::ObjectIdExt as _;

use crate::backend::{DiffBatch, DiffPair};
use crate::error::{GitLsError, Result};
use crate::model::DiffStat;

use super::GixBackend;

#[derive(Clone)]
pub(super) struct Resources {
    numeric: Platform,
    rewrites: Platform,
}

impl Resources {
    pub(super) fn new(repo: &gix::Repository) -> Result<Self> {
        let mut platform = repo
            .diff_resource_cache_for_tree_diff()
            .map_err(|error| GitLsError::gix("prepare native diff resources", error))?;
        let _ = platform
            .attr_stack
            .at_entry(gix::bstr::BStr::new(".gitattributes"), None, &repo.objects)
            .map_err(|error| GitLsError::gix("read native diff attributes", error))?;
        Ok(Self {
            numeric: platform.clone(),
            rewrites: platform,
        })
    }

    fn add_change(
        numeric: &mut Platform,
        change: Change<'_, '_, '_>,
        stat: &mut DiffStat,
    ) -> Result<()> {
        let previous_mode = match change {
            Change::Modification {
                previous_entry_mode,
                ..
            } => previous_entry_mode,
            Change::Rewrite {
                source_entry_mode, ..
            } => source_entry_mode,
            _ => change.entry_mode(),
        };
        if [previous_mode, change.entry_mode()]
            .into_iter()
            .any(|mode| mode.is_tree() || mode.is_commit())
        {
            return Ok(());
        }
        let counts = change
            .diff(numeric)
            .and_then(|mut diff| diff.line_counts())
            .map_err(|error| GitLsError::gix("count native diff lines", error))?;
        numeric.clear_resource_cache_keep_allocation();
        if let Some(counts) = counts {
            let overflow =
                || GitLsError::git_command("native diff statistics", "line count overflow");
            stat.added = stat
                .added
                .checked_add(u64::from(counts.insertions))
                .ok_or_else(overflow)?;
            stat.deleted = stat
                .deleted
                .checked_add(u64::from(counts.removals))
                .ok_or_else(overflow)?;
        }
        Ok(())
    }

    fn subtotal(
        &mut self,
        left: &gix::Tree<'_>,
        right: &gix::Tree<'_>,
        paths: &[String],
    ) -> Result<(DiffStat, BTreeSet<String>)> {
        let mut stat = DiffStat::default();
        let mut observed = BTreeSet::new();
        for path in paths {
            let lookup = |tree: &gix::Tree<'_>| {
                tree.lookup_entry(path.as_bytes().split(|byte| *byte == b'/'))
                    .map(|entry| entry.map(|item| (item.object_id(), item.mode())))
                    .map_err(|error| GitLsError::gix("read native subtotal entry", error))
            };
            let old = lookup(left)?;
            let new = lookup(right)?;
            if old == new {
                continue;
            }
            let location = gix::bstr::BStr::new(path);
            let change = match (old, new) {
                (Some((old, previous_entry_mode)), Some((new, entry_mode))) => {
                    Change::Modification {
                        location,
                        previous_entry_mode,
                        previous_id: old.attach(left.repo()),
                        entry_mode,
                        id: new.attach(right.repo()),
                    }
                }
                (Some((old, entry_mode)), None) => Change::Deletion {
                    location,
                    entry_mode,
                    relation: None,
                    id: old.attach(left.repo()),
                },
                (None, Some((new, entry_mode))) => Change::Addition {
                    location,
                    entry_mode,
                    relation: None,
                    id: new.attach(right.repo()),
                },
                (None, None) => continue,
            };
            Self::add_change(&mut self.numeric, change, &mut stat)?;
            observed.insert(path.to_owned());
        }
        Ok((stat, observed))
    }

    pub(super) fn compare(
        &mut self,
        repo: &gix::Repository,
        pair: &DiffPair,
        paths: Option<&[String]>,
    ) -> Result<(DiffStat, BTreeSet<String>)> {
        if pair.base.as_ref() == Some(&pair.head) {
            return Ok((DiffStat::default(), BTreeSet::new()));
        }
        let base = pair
            .base
            .as_deref()
            .map(GixBackend::object_id)
            .transpose()?;
        let left = match base {
            Some(id) if id != gix::ObjectId::empty_tree(repo.object_hash()) => {
                repo.find_tree(id)
                    .map_err(|error| GitLsError::gix("read native diff base tree", error))?
            }
            _ => repo.empty_tree(),
        };
        let right = repo
            .find_tree(GixBackend::object_id(&pair.head)?)
            .map_err(|error| GitLsError::gix("read native diff head tree", error))?;
        if let Some(paths) = paths {
            return self.subtotal(&left, &right, paths);
        }
        let mut changes = left
            .changes()
            .map_err(|error| GitLsError::gix("prepare native tree diff", error))?;
        let mut total = DiffStat::default();
        let mut observed = BTreeSet::new();
        let numeric = &mut self.numeric;
        let mut error = None;
        changes
            .for_each_to_obtain_tree_with_cache(&right, &mut self.rewrites, |change| {
                let location = change.location().to_str_lossy();
                if !change.entry_mode().is_tree() {
                    observed.insert(location.clone().into_owned());
                }
                if let Change::Rewrite {
                    source_location, ..
                } = change
                {
                    observed.insert(source_location.to_str_lossy().into_owned());
                }
                error = Self::add_change(numeric, change, &mut total).err();
                Ok(if error.is_some() {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                })
            })
            .map_err(|error| GitLsError::gix("traverse native tree diff", error))?;
        self.rewrites.clear_resource_cache_keep_allocation();
        error.map_or_else(|| Ok((total, observed)), Err)
    }
}

impl GixBackend {
    pub(super) fn native_stats(
        &self,
        pairs: &[DiffPair],
        paths: Option<&[String]>,
    ) -> Result<DiffBatch> {
        if pairs.is_empty() {
            return Ok(DiffBatch::default());
        }
        crate::diagnostics::count(
            "diff_equal_tree_skips",
            pairs
                .iter()
                .filter(|pair| pair.base.as_ref() == Some(&pair.head))
                .count(),
        );
        if let Some(paths) = paths {
            crate::diagnostics::count("diff_incremental_pathspecs", paths.len());
        }
        let _perf = crate::diagnostics::operation("diff_stat");
        let mut captured = self.native_context.borrow_mut();
        let cacheable = captured.is_some();
        let mut fresh;
        let (repo, resources) = if let Some(context) = captured.as_mut() {
            (&context.repo, &mut context.resources)
        } else {
            fresh = Resources::new(&self.repo)?;
            (&self.repo, &mut fresh)
        };
        let mut batch = DiffBatch::default();
        let mut observed = BTreeSet::new();
        let mut pair_paths: Vec<Vec<String>> = Vec::with_capacity(pairs.len());
        let mut seen = std::collections::HashMap::<&DiffPair, usize>::new();
        let distinct = pairs
            .iter()
            .filter(|pair| pair.base.as_ref() != Some(&pair.head))
            .collect::<std::collections::HashSet<_>>()
            .len();
        crate::diagnostics::count("diff_tree_pairs", distinct);
        if cacheable
            && paths.is_none()
            && distinct == pairs.len()
            && distinct >= PARALLEL_PAIR_THRESHOLD
        {
            let workers = std::thread::available_parallelism()
                .map_or(1, |cpus| worker_count(distinct, cpus.get()));
            if workers > 1
                && let Some(store) = crate::cache::Store::open(repo.common_dir())
                && let Some(_lease) = store.lock(WORKER_LEASE)
            {
                return parallel(repo, resources, pairs, workers);
            }
        }
        for pair in pairs {
            if let Some(&index) = seen.get(pair) {
                batch.stats.push(batch.stats[index]);
                let paths = pair_paths[index].clone();
                pair_paths.push(paths);
                continue;
            }
            seen.insert(pair, batch.stats.len());
            let (stat, paths) = resources.compare(repo, pair, paths)?;
            crate::diagnostics::count(
                "native_diff_comparisons",
                usize::from(pair.base.as_ref() != Some(&pair.head)),
            );
            batch.stats.push(stat);
            observed.extend(paths.iter().cloned());
            pair_paths.push(paths.into_iter().collect());
        }
        batch.observed = Some(pair_paths);
        batch.paths = observed.into_iter().collect();
        Ok(batch)
    }
}

/// Facts for one invocation use the same prepared resource state for all comparisons.
pub(super) struct Context {
    pub(super) resources: Resources,
    configuration: u64,
    pub(super) source: u64,
    pub(super) repo: gix::Repository,
    scope: u64,
}

impl Context {
    pub(super) fn open(repo: &gix::Repository) -> Result<Self> {
        let fingerprint = Self::fingerprint(repo)?;
        let resources = Resources::new(repo)?;
        if Self::fingerprint(repo)? != fingerprint {
            return Err(GitLsError::git_command(
                "capture native diff context",
                "attribute files changed during capture",
            ));
        }
        let scope = crate::cache::hash(
            &repo
                .git_dir()
                .canonicalize()
                .map_err(|error| GitLsError::gix("resolve diff worktree identity", error))?,
        );
        let configuration = if Self::copies(repo) {
            fingerprint
        } else {
            Self::configuration(repo)
        };
        Ok(Self {
            resources,
            configuration,
            source: fingerprint,
            repo: repo.clone(),
            scope,
        })
    }

    pub(super) fn snapshot<'a>(
        &self,
        repo: &gix::Repository,
        paths: &'a [String],
    ) -> Option<crate::backend::DiffContext<'a>> {
        let mut attributes = std::collections::BTreeMap::new();
        let mut stack = self.resources.numeric.attr_stack.clone();
        let mut outcome = gix::attrs::search::Outcome::default();
        for path in paths {
            let entry = stack
                .at_entry(gix::bstr::BStr::new(path), None, &repo.objects)
                .ok()?;
            if entry.matching_attributes(&mut outcome) {
                let mut matches: Vec<_> = outcome
                    .iter()
                    .map(|item| crate::cache::hash(&item.assignment))
                    .collect();
                matches.sort_unstable();
                attributes.insert(path.clone(), crate::cache::hash(&matches));
            }
        }
        crate::diagnostics::count("diff_attribute_records", attributes.len());
        Some(crate::backend::DiffContext {
            scope: self.scope,
            configuration: self.configuration,
            attributes,
            requested: Some(paths),
        })
    }

    pub(super) fn copies(repo: &gix::Repository) -> bool {
        repo.config_snapshot()
            .string("diff.renames")
            .is_some_and(|value| {
                value.eq_ignore_ascii_case(b"copy") || value.eq_ignore_ascii_case(b"copies")
            })
    }

    fn configuration(repo: &gix::Repository) -> u64 {
        let snapshot = repo.config_snapshot();
        let config: Vec<_> = snapshot
            .plumbing()
            .sections()
            .filter(|section| {
                let header = section.header();
                let name = header.name().to_ascii_lowercase();
                if name.as_slice() == b"gitoxide"
                    && header
                        .subsection_name()
                        .is_some_and(|sub| sub.eq_ignore_ascii_case(b"pathspec"))
                {
                    return false;
                }
                !matches!(
                    name.as_slice(),
                    b"git-ls"
                        | b"branch"
                        | b"fetch"
                        | b"push"
                        | b"pull"
                        | b"remote"
                        | b"credential"
                        | b"user"
                )
            })
            .map(|section| {
                let header = section.header();
                let values = section
                    .value_names()
                    .filter(|name| {
                        !header.name().eq_ignore_ascii_case(b"core")
                            || !matches!(name.to_ascii_lowercase().as_str(), "editor" | "pager")
                    })
                    .map(|name| (name.clone(), section.values(&name)))
                    .collect::<Vec<_>>();
                (
                    header.name().to_vec(),
                    header.subsection_name().map(|name| name.to_vec()),
                    values,
                )
            })
            .filter(|(_, _, values)| !values.is_empty())
            .collect();
        crate::cache::hash(&config)
    }

    fn fingerprint(repo: &gix::Repository) -> Result<u64> {
        let config = Self::configuration(repo);
        let index = repo
            .index_or_load_from_head_or_empty()
            .map_err(|error| GitLsError::gix("read diff attribute index", error))?;
        let attributes: Vec<_> =
            index
                .entries()
                .iter()
                .filter_map(|entry| {
                    let path = entry.path(&index);
                    (path.rsplit(|byte| *byte == b'/').next() == Some(b".gitattributes"))
                        .then_some((path, entry.id, entry.stage()))
                })
                .collect();
        let globals = repo
            .attribute_global_paths()
            .map_err(|error| GitLsError::gix("locate global diff attributes", error))?;
        let mut files = Vec::new();
        for path in globals
            .into_iter()
            .chain([repo.common_dir().join("info/attributes")])
        {
            let file = match std::fs::read(&path) {
                Ok(bytes) => Some(crate::cache::hash(&bytes)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(GitLsError::gix("read global diff attributes", error)),
            };
            // Only the ordered contents affect the rules.
            // The same repository can be rediscovered through an absolute path.
            files.push(file);
        }
        Ok(crate::cache::hash(&(config, attributes, files)))
    }
}

const PARALLEL_PAIR_THRESHOLD: usize = 60;
// Linked worktrees share the worker limit through their common directory.
const WORKER_LEASE: &str = "native-diff-workers.lock";

type Comparison = (usize, DiffStat, BTreeSet<String>);

fn worker_count(pairs: usize, cpus: usize) -> usize {
    // Spawning workers must pay for separate diff buffers and object caches.
    if pairs < PARALLEL_PAIR_THRESHOLD {
        1
    } else {
        cpus.clamp(1, 2)
    }
}

fn parallel(
    repo: &gix::Repository,
    resources: &Resources,
    pairs: &[DiffPair],
    workers: usize,
) -> Result<DiffBatch> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let repo = repo.clone().into_sync();
    let next = AtomicUsize::new(0);
    let cancelled = AtomicBool::new(false);
    let (mut rows, worker_time) = std::thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers);
        let mut failure = None;
        for _ in 0..workers {
            let repo = &repo;
            let next = &next;
            let cancelled = &cancelled;
            let mut local = resources.clone();
            let job = std::thread::Builder::new().spawn_scoped(
                scope,
                move || -> Result<(Vec<Comparison>, std::time::Duration)> {
                    let started = std::time::Instant::now();
                    let mut repo = repo.to_thread_local();
                    repo.object_cache_size(16 * 1024 * 1024 / workers);
                    let mut rows = Vec::new();
                    while !cancelled.load(Ordering::Relaxed) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(pair) = pairs.get(index) else { break };
                        let (stat, paths) = local.compare(&repo, pair, None).inspect_err(|_| {
                            cancelled.store(true, Ordering::Relaxed);
                        })?;
                        rows.push((index, stat, paths));
                    }
                    Ok((rows, started.elapsed()))
                },
            );
            match job {
                Ok(job) => jobs.push(job),
                Err(error) => {
                    cancelled.store(true, Ordering::Relaxed);
                    failure = Some(GitLsError::gix("start native diff worker", error));
                    break;
                }
            }
        }
        let mut rows = Vec::with_capacity(pairs.len());
        let mut worker_time = std::time::Duration::ZERO;
        for job in jobs {
            match job.join() {
                Ok(Ok((batch, elapsed))) => {
                    rows.extend(batch);
                    worker_time = worker_time.saturating_add(elapsed);
                }
                Ok(Err(error)) => {
                    failure.get_or_insert(error);
                }
                Err(_) => {
                    failure.get_or_insert_with(|| {
                        GitLsError::git_command(
                            "native diff statistics",
                            "comparison worker failed",
                        )
                    });
                }
            }
        }
        failure.map_or(Ok((rows, worker_time)), Err)
    })?;
    if rows.len() != pairs.len() {
        return Err(GitLsError::git_command(
            "native diff statistics",
            "incomplete parallel batch",
        ));
    }
    rows.sort_unstable_by_key(|row| row.0);
    let mut batch = DiffBatch::default();
    let mut observed = BTreeSet::new();
    let mut pair_paths = Vec::with_capacity(rows.len());
    for (_, stat, paths) in rows {
        batch.stats.push(stat);
        observed.extend(paths.iter().cloned());
        pair_paths.push(paths.into_iter().collect());
    }
    batch.observed = Some(pair_paths);
    batch.paths = observed.into_iter().collect();
    crate::diagnostics::event(format_args!(
        "native_diff_worker_time cumulative_ms={:.3}",
        worker_time.as_secs_f64() * 1000.0,
    ));
    crate::diagnostics::count("native_diff_workers", workers);
    crate::diagnostics::count("native_diff_comparisons", pairs.len());
    Ok(batch)
}

#[cfg(test)]
#[path = "../tests/native_workers.rs"]
mod repositories;
