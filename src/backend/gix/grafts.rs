use std::collections::{HashMap, HashSet};

use crate::error::{GitLsError, Result};

type Oid = gix::ObjectId;
pub(super) type ParentOverrides = HashMap<Oid, Vec<Oid>>;

pub(super) fn read(repo: &gix::Repository) -> Result<ParentOverrides> {
    let path = std::env::var_os("GIT_GRAFT_FILE").map_or_else(
        || repo.common_dir().join("info/grafts"),
        std::path::PathBuf::from,
    );
    let data = match std::fs::read_to_string(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(GitLsError::gix("read grafts", error)),
    };
    let mut parents = HashMap::new();
    for line in data.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut fields = line
            .split_ascii_whitespace()
            .map(super::GixBackend::object_id);
        if let Some(Ok(id)) = fields.next()
            && let Ok(grafted) = fields.collect::<Result<Vec<_>>>()
        {
            parents.entry(id).or_insert(grafted);
        }
    }
    Ok(parents)
}

pub(super) fn resolve_replacements(repo: &mut gix::Repository) -> Result<()> {
    let original = repo.objects.store_ref();
    let replacements: HashMap<_, _> = original.replacements().collect();
    if repo.objects.ignore_replacements || replacements.is_empty() {
        return Ok(());
    }
    let mut resolved = Vec::with_capacity(replacements.len());
    let mut needs_resolution = false;
    for (&source, &replacement) in &replacements {
        let mut destination = replacement;
        for _ in 0..4 {
            let Some(&next) = replacements.get(&destination) else {
                break;
            };
            destination = next;
            needs_resolution = true;
        }
        if replacements.contains_key(&destination) {
            return Err(GitLsError::git_command(
                "resolve replacement objects",
                "replacement depth exceeded",
            ));
        }
        resolved.push((source, destination));
    }
    if needs_resolution {
        let handle = gix::odb::at_opts(
            original.path().to_path_buf(),
            original.object_hash(),
            resolved,
            gix::odb::store::init::Options {
                use_multi_pack_index: original.use_multi_pack_index(),
                current_dir: Some(repo.current_dir().to_owned()),
                ..Default::default()
            },
        )
        .map_err(|error| GitLsError::gix("open replacement object store", error))?;
        *repo.objects = handle;
    }
    Ok(())
}

impl super::GixBackend {
    fn reachable(
        &self,
        tips: impl IntoIterator<Item = Oid>,
        hidden: &mut HashSet<Oid>,
    ) -> Result<Vec<(Oid, Vec<Oid>)>> {
        let mut pending: Vec<_> = tips.into_iter().collect();
        let mut found = Vec::new();
        while let Some(id) = pending.pop() {
            if hidden.insert(id) {
                let parents = self.parents(id)?;
                pending.extend(parents.iter().rev().copied());
                found.push((id, parents));
            }
        }
        Ok(found)
    }

    pub(super) fn grafted_range(
        &self,
        tips: impl IntoIterator<Item = Oid>,
        hidden: Option<Oid>,
        sort: bool,
    ) -> Result<Vec<(Oid, Vec<Oid>)>> {
        let mut excluded = HashSet::new();
        self.reachable(hidden, &mut excluded)?;
        let mut nodes = self.reachable(tips, &mut excluded)?;
        if sort {
            let mut timestamps = HashMap::new();
            for (id, _) in &nodes {
                timestamps.insert(*id, self.commit_time(*id)?);
            }
            nodes.sort_by_key(|(id, _)| std::cmp::Reverse(timestamps.get(id).copied()));
        }
        Ok(nodes)
    }

    pub(super) fn grafted_merge_base(&self, one: Oid, two: Oid) -> Result<Option<Oid>> {
        let left: HashSet<_> = self
            .reachable([one], &mut HashSet::new())?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut candidates = Vec::new();
        let mut ancestors = HashSet::new();
        for (id, parents) in self.reachable([two], &mut HashSet::new())? {
            if left.contains(&id) {
                ancestors.extend(parents);
                candidates.push(id);
            }
        }
        let mut selected = None;
        for id in candidates.into_iter().filter(|id| !ancestors.contains(id)) {
            let rank = (self.commit_time(id)?, id);
            if selected.is_none_or(|old| old < rank) {
                selected = Some(rank);
            }
        }
        Ok(selected.map(|(_, id)| id))
    }

    fn commit_time(&self, id: Oid) -> Result<i64> {
        self.repo
            .find_commit(id)
            .and_then(|commit| commit.time())
            .map(|time| time.seconds)
            .map_err(|error| GitLsError::gix("read grafted commit time", error))
    }
}
