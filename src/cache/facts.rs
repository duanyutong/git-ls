//! Successful object-ID-keyed facts and pure retention policy.
use crate::model::{CommitMeta, DiffStat};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

mod encoding;

pub(crate) const DEPENDENCY_REUSE_LIMIT: u8 = 8;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub(crate) bases: HashMap<String, Option<String>>,
    pub(crate) distances: HashMap<String, Option<usize>>,
    pub(crate) metadata: HashMap<String, CommitMeta>,
    #[serde(default)]
    pub(crate) diff: DiffFacts,
    #[serde(default)]
    recency: HashMap<String, u64>,
    #[serde(default)]
    clock: u64,
    #[serde(skip)]
    active_trees: HashSet<String>,
    #[serde(skip)]
    active_metadata: HashSet<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct DiffFacts {
    pub(crate) trees: HashMap<String, String>,
    pub(crate) scopes: BTreeMap<u64, DiffScope>,
    pub(crate) clock: u64,
    pub(crate) active: HashSet<(u64, String)>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct DiffScope {
    pub(crate) values: HashMap<String, DiffValue>,
    pub(crate) used: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DiffValue {
    pub(crate) stat: DiffStat,
    pub(crate) paths: Rc<Vec<String>>,
    pub(crate) fingerprint: u64,
    pub(crate) configuration: u64,
    pub(crate) dependency_depth: u8,
    pub(crate) used: u64,
}

impl DiffValue {
    fn same_answer(&self, other: &Self) -> bool {
        self.stat == other.stat
            && self.paths == other.paths
            && self.fingerprint == other.fingerprint
            && self.configuration == other.configuration
            && self.dependency_depth == other.dependency_depth
    }
}

impl DiffFacts {
    fn same_answers(&self, other: &Self) -> bool {
        self.trees == other.trees
            && self.scopes.len() == other.scopes.len()
            && self.scopes.iter().all(|(id, scope)| {
                other.scopes.get(id).is_some_and(|previous| {
                    scope.values.len() == previous.values.len()
                        && scope.values.iter().all(|(key, value)| {
                            previous
                                .values
                                .get(key)
                                .is_some_and(|old| value.same_answer(old))
                        })
                })
            })
    }

    pub(crate) const fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn ordered_pairs(&self) -> Vec<(u64, String)> {
        let mut entries = Vec::new();
        let mut weights = HashMap::new();
        for (&scope, values) in &self.scopes {
            for (key, value) in &values.values {
                let pair = (scope, key.clone());
                let weight = *weights
                    .entry(std::rc::Rc::as_ptr(&value.paths))
                    .or_insert_with(|| dependency_weight(&value.paths));
                entries.push((
                    self.active.contains(&pair),
                    std::cmp::Reverse(weight),
                    value.used,
                    pair,
                ));
            }
        }
        entries.sort_unstable_by(|left, right| right.cmp(left));
        entries.into_iter().map(|(_, _, _, pair)| pair).collect()
    }

    fn prune_active(&mut self) {
        self.active.retain(|(context, key)| {
            self.scopes
                .get(context)
                .is_some_and(|scope| scope.values.contains_key(key))
        });
    }

    fn resize_pairs(
        &mut self,
        order: &[(u64, String)],
        discarded: &mut Vec<(u64, u64, String, DiffValue)>,
        size: usize,
    ) {
        let current = order.len().saturating_sub(discarded.len());
        if size < current {
            for (context, key) in order.iter().take(current).skip(size).rev() {
                let removed = self.scopes.get_mut(context).and_then(|scope| {
                    scope
                        .values
                        .remove(key)
                        .map(|value| (*context, scope.used, key.clone(), value))
                });
                discarded.extend(removed);
            }
        } else {
            for (context, used, key, value) in (current..size).filter_map(|_| discarded.pop()) {
                let scope = self.scopes.entry(context).or_default();
                scope.used = used;
                scope.values.insert(key, value);
            }
        }
        self.scopes.retain(|_, scope| !scope.values.is_empty());
    }

    fn compact(
        &mut self,
        limit: usize,
        recency: &HashMap<String, u64>,
        active_trees: &HashSet<String>,
    ) {
        retain(&mut self.trees, recency, Some(active_trees), limit);
        let mut scopes: Vec<_> = self
            .scopes
            .iter()
            .map(|(&id, scope)| {
                (
                    self.active.iter().any(|(context, _)| *context == id),
                    scope.used,
                    id,
                )
            })
            .collect();
        scopes.sort_unstable();
        for (_, _, id) in scopes.iter().rev().skip(4) {
            self.scopes.remove(id);
        }
        let retained: HashSet<_> = self.ordered_pairs().into_iter().take(limit).collect();
        self.scopes.retain(|id, scope| {
            scope
                .values
                .retain(|key, _| retained.contains(&(*id, key.clone())));
            !scope.values.is_empty()
        });
        self.prune_active();
    }
}

fn dependency_weight(paths: &[String]) -> usize {
    paths.iter().fold(0usize, |total, path| {
        path.bytes().fold(total.saturating_add(4), |total, byte| {
            total.saturating_add(match byte {
                b'"' | b'\\' => 4,
                b'\n' | b'\r' | b'\t' | 8 | 12 => 3,
                0..=31 => 7,
                _ => 1,
            })
        })
    })
}

fn retain<T>(
    map: &mut HashMap<String, T>,
    recency: &HashMap<String, u64>,
    active: Option<&HashSet<String>>,
    limit: usize,
) {
    if map.len() <= limit {
        return;
    }
    let mut newest = std::collections::BinaryHeap::new();
    for key in map.keys() {
        newest.push(std::cmp::Reverse((
            active.is_some_and(|keys| keys.contains(key)),
            recency.get(key).copied().unwrap_or(0),
            key,
        )));
        if newest.len() > limit {
            newest.pop();
        }
    }
    let retained: std::collections::HashSet<_> = newest
        .into_iter()
        .map(|std::cmp::Reverse((_, _, key))| key.clone())
        .collect();
    map.retain(|key, _| retained.contains(key));
}

fn extend_missing<K: Eq + std::hash::Hash, V>(
    target: &mut HashMap<K, V>,
    incoming: HashMap<K, V>,
) -> usize {
    let before = target.len();
    for (key, value) in incoming {
        target.entry(key).or_insert(value);
    }
    target.len().saturating_sub(before)
}

fn largest_fitting_prefix(mut upper: usize, mut fits: impl FnMut(usize) -> bool) -> usize {
    let mut lower = 0;
    while lower < upper {
        let size = lower + (upper - lower).div_ceil(2);
        if fits(size) {
            lower = size;
        } else {
            upper = size.saturating_sub(1);
        }
    }
    lower
}

impl Facts {
    /// Merge only facts identified by the same immutable compatibility key.
    /// Newly calculated answers take precedence; unchanged loaded answers may adopt a concurrent writer's update.
    /// Active protection remains local.
    pub(crate) fn merge_concurrent(&mut self, incoming: Self, original: &Self) -> usize {
        let mut added = extend_missing(&mut self.bases, incoming.bases);
        added = added.saturating_add(extend_missing(&mut self.distances, incoming.distances));
        added = added.saturating_add(extend_missing(&mut self.metadata, incoming.metadata));
        self.clock = self.clock.max(incoming.clock);
        for (key, used) in incoming.recency {
            self.recency
                .entry(key)
                .and_modify(|value| *value = (*value).max(used))
                .or_insert(used);
        }
        self.diff.clock = self.diff.clock.max(incoming.diff.clock);
        added = added.saturating_add(extend_missing(&mut self.diff.trees, incoming.diff.trees));
        for (context, values) in incoming.diff.scopes {
            let scope = self.diff.scopes.entry(context).or_default();
            scope.used = scope.used.max(values.used);
            for (key, value) in values.values {
                match scope.values.entry(key) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(value);
                        added = added.saturating_add(1);
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        let unchanged = original
                            .diff
                            .scopes
                            .get(&context)
                            .and_then(|scope| scope.values.get(entry.key()))
                            .is_some_and(|before| entry.get().same_answer(before));
                        if unchanged && !entry.get().same_answer(&value) {
                            entry.insert(value);
                            added = added.saturating_add(1);
                        } else {
                            let used = entry.get().used.max(value.used);
                            entry.get_mut().used = used;
                        }
                    }
                }
            }
        }
        added
    }

    pub(crate) fn same_answers(&self, other: &Self) -> bool {
        self.bases == other.bases
            && self.distances == other.distances
            && self.metadata == other.metadata
            && self.diff.same_answers(&other.diff)
    }
    pub(crate) fn touch(&mut self, key: &str) {
        self.clock = self.clock.saturating_add(1);
        self.recency.insert(key.to_string(), self.clock);
    }

    pub(crate) fn touch_tree(&mut self, key: &str) {
        self.active_trees.insert(key.to_owned());
        self.touch(key);
    }

    pub(crate) fn touch_metadata(&mut self, key: &str) {
        self.active_metadata.insert(key.to_owned());
        self.touch(key);
    }

    /// Preserve graph answers and retain the active statistics where the working set fits.
    pub(crate) fn fit(&mut self, limit: usize, fits: &dyn Fn(&Self) -> bool) -> usize {
        self.compact(limit);
        if fits(self) {
            return 0;
        }
        let reclaimed = if self.diff.scopes.is_empty() {
            0
        } else {
            self.fit_statistics(fits)
        };
        while !fits(self) {
            if !self.diff.trees.is_empty() {
                let tree_limit = self.diff.trees.len() / 2;
                retain(
                    &mut self.diff.trees,
                    &self.recency,
                    Some(&self.active_trees),
                    tree_limit,
                );
                continue;
            }
            if self.metadata.is_empty() {
                if self.bases.is_empty() && self.distances.is_empty() {
                    break;
                }
                self.compact(self.bases.len().max(self.distances.len()) / 2);
            } else {
                let metadata_limit = self.metadata.len() / 2;
                retain(
                    &mut self.metadata,
                    &self.recency,
                    Some(&self.active_metadata),
                    metadata_limit,
                );
                self.compact(limit);
            }
        }
        reclaimed
    }

    fn fit_statistics(&mut self, fits: &dyn Fn(&Self) -> bool) -> usize {
        let order = self.diff.ordered_pairs();
        let mut discarded = Vec::new();
        let retained = largest_fitting_prefix(order.len(), |size| {
            self.diff.resize_pairs(&order, &mut discarded, size);
            fits(self)
        });
        let active = self.diff.active.len();
        if retained < active {
            self.diff.resize_pairs(&order, &mut discarded, active);
            if let Some(reclaimed) = self
                .fit_inactive_history(fits, false)
                .or_else(|| self.fit_inactive_history(fits, true))
            {
                return reclaimed;
            }
        }
        self.diff.resize_pairs(&order, &mut discarded, retained);
        self.diff.prune_active();
        0
    }

    fn fit_inactive_history(
        &mut self,
        fits: &dyn Fn(&Self) -> bool,
        include_metadata: bool,
    ) -> Option<usize> {
        let mut inactive = BTreeMap::new();
        for (key, tree) in self
            .diff
            .trees
            .extract_if(|key, _| !self.active_trees.contains(key))
        {
            inactive.entry(key).or_insert((None, None)).0 = Some(tree);
        }
        for (key, meta) in self
            .metadata
            .extract_if(|key, _| include_metadata && !self.active_metadata.contains(key))
        {
            inactive.entry(key).or_insert((None, None)).1 = Some(meta);
        }
        if inactive.is_empty() {
            return None;
        }
        let mut inactive: Vec<_> = inactive
            .into_iter()
            .map(|(key, (tree, meta))| {
                let used = self.recency.get(&key).copied();
                let orphaned = !self.bases.contains_key(&key)
                    && !self.distances.contains_key(&key)
                    && !self.metadata.contains_key(&key)
                    && !self.diff.trees.contains_key(&key);
                if orphaned {
                    self.recency.remove(&key);
                }
                (used, key, tree, meta, orphaned)
            })
            .collect();
        inactive.sort_unstable_by(|left, right| (right.0, &right.1).cmp(&(left.0, &left.1)));

        let mut current = 0;
        let mut resize = |facts: &mut Self, size: usize| {
            for (used, key, tree, meta, orphaned) in inactive
                .iter()
                .take(size.max(current))
                .skip(size.min(current))
            {
                if size < current {
                    if tree.is_some() {
                        facts.diff.trees.remove(key);
                    }
                    if meta.is_some() {
                        facts.metadata.remove(key);
                    }
                    if *orphaned {
                        facts.recency.remove(key);
                    }
                } else {
                    if let Some(tree) = tree {
                        facts.diff.trees.insert(key.clone(), tree.clone());
                    }
                    if let Some(meta) = meta {
                        facts.metadata.insert(key.clone(), meta.clone());
                    }
                    if *orphaned && let Some(used) = used {
                        facts.recency.insert(key.clone(), *used);
                    }
                }
            }
            current = size;
        };
        if !fits(self) {
            resize(self, inactive.len());
            return None;
        }
        let retained = largest_fitting_prefix(inactive.len(), |size| {
            resize(self, size);
            fits(self)
        });
        resize(self, retained);
        Some(
            inactive[retained..]
                .iter()
                .filter(|entry| entry.2.is_some())
                .count(),
        )
    }

    pub(crate) fn compact(&mut self, limit: usize) {
        retain(&mut self.bases, &self.recency, None, limit);
        retain(&mut self.distances, &self.recency, None, limit);
        retain(
            &mut self.metadata,
            &self.recency,
            Some(&self.active_metadata),
            limit,
        );
        self.diff.compact(limit, &self.recency, &self.active_trees);
        self.recency.retain(|key, _| {
            self.bases.contains_key(key)
                || self.distances.contains_key(key)
                || self.metadata.contains_key(key)
                || self.diff.trees.contains_key(key)
        });
    }
}

#[cfg(test)]
#[path = "tests/facts.rs"]
mod tests;
