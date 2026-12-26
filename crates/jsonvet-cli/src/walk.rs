//! The files a folder argument stands for, as ripgrep would walk it.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use jsonvet::Dialect;

use crate::args::STDIN;
use crate::read::{MAX_CONFIG_BYTES, read_small, read_small_bytes};
use crate::settings::Resolver;
use crate::{lock, messages, output, parallel};

/// The files to check: each argument as given, except that a directory stands for the files under
/// it that jsonvet checks by default, in sorted order. The walk skips hidden files and what
/// `.gitignore`, `.ignore` and the `exclude` setting of each folder's settings name, as ripgrep
/// would.
pub(crate) fn expand(
    args: Vec<OsString>,
    resolver: &Arc<Mutex<Resolver>>,
    threads: usize,
) -> Result<Vec<OsString>, String> {
    let mut files = Vec::with_capacity(args.len());
    // Each argument costs a call to the system, so thousands of them are asked about in parallel:
    // whether it is a folder, and which file it is, for `unique`.
    let found = parallel(
        &args,
        threads,
        || false,
        |arg| {
            let meta = std::fs::metadata(arg);
            let dir = arg != STDIN && meta.as_ref().is_ok_and(std::fs::Metadata::is_dir);
            (dir, identity(arg, &meta))
        },
    );
    // The identity of each of `files`, or `None` for a file a walk found.
    let mut ids = Vec::with_capacity(args.len());
    // Folders that share no file need no check for repeats: the walk follows no symlinks.
    let mut roots = Vec::new();
    let mut distinct = true;
    // The user's global git ignore file, read once for every folder.
    let mut global = None;
    for (arg, (dir, id)) in args.into_iter().zip(found) {
        if !dir {
            distinct = false;
            files.push(arg);
            ids.push(Some(id));
            continue;
        }
        let start = files.len();
        let above = std::fs::canonicalize(&arg).ok();
        match &above {
            Some(root) => roots.push(root.clone()),
            None => distinct = false,
        }
        let global = global.get_or_insert_with(|| Arc::new(Gitignore::global().0));
        walk(&arg, above, global, resolver, &mut files, None)?;
        ids.resize(files.len(), None);
        files[start..].sort_unstable();
    }
    // Checking costs a call to the system for each file, 12% of a run over 10,000 small files.
    let overlap = |i: usize, root: &PathBuf| {
        roots[..i]
            .iter()
            .any(|r| r.starts_with(root) || root.starts_with(r))
    };
    if distinct && !roots.iter().enumerate().any(|(i, root)| overlap(i, root)) {
        return Ok(files);
    }
    Ok(unique(files, ids, threads))
}

/// For inspection, walk only the path and its ancestors, recording the first reason it is skipped.
#[derive(Clone)]
pub(crate) struct WalkTarget {
    pub(crate) path: PathBuf,
    pub(crate) skipped: Arc<Mutex<Option<String>>>,
}

impl WalkTarget {
    fn record(&self, path: &Path, id: &str) {
        let path = output::printable(&path.display().to_string());
        let reason = messages::text(id);
        *lock(&self.skipped) = Some(format!("{path}: {reason}"));
    }
}

/// Add to `files` the files under the folder `arg` that jsonvet checks by default, in the order
/// the walk finds them. `above` is the folder as a canonical path, if it has one, and `global`
/// the rules of the user's global git ignore file.
pub(crate) fn walk(
    arg: &OsStr,
    above: Option<PathBuf>,
    global: &Arc<Gitignore>,
    resolver: &Arc<Mutex<Resolver>>,
    files: &mut Vec<OsString>,
    target: Option<WalkTarget>,
) -> Result<(), String> {
    let global = Arc::clone(global);
    // The rules of the folders above the walk, from `/` down, then of the walk's own.
    let mut rules = None;
    let mut ups: Vec<_> = above
        .iter()
        .flat_map(|dir| dir.ancestors().skip(1))
        .collect();
    ups.reverse();
    for dir in ups {
        rules = folder_rules(rules.as_ref(), dir, true)?;
    }
    let root = PathBuf::from(arg);
    let rules = folder_rules(rules.as_ref(), &root, false)?;
    let absolute = above.unwrap_or_default();
    // The rules of each folder the walk has let in, by its path as walked.
    let mut folders = std::collections::HashMap::new();
    folders.insert(root.clone(), rules);
    let folders = Mutex::new(folders);
    let skipped = Arc::new(Mutex::new(None));
    let walk_errors = Arc::clone(&skipped);
    // The filter must own what it reads.
    let resolver = Arc::clone(resolver);
    // A config file that cannot be read excludes nothing here: the run reports it when it
    // looks up the settings of the files under it. The `ignore` crate's own ignore-file
    // readers stay off: they open a FIFO or `/dev/zero` unchecked.
    let walk = ignore::WalkBuilder::new(arg)
        .standard_filters(false)
        .filter_entry(move |entry| {
            let path = entry.path();
            if target
                .as_ref()
                .is_some_and(|target| !target.path.starts_with(path))
            {
                return false;
            }
            let skip = |reason| {
                if let Some(target) = &target {
                    target.record(path, reason);
                }
                false
            };
            let kind = entry.file_type();
            let dir = kind.is_some_and(|t| t.is_dir());
            if target.is_some() && kind.is_some_and(|t| t.is_symlink()) {
                return skip("inspect.symlink");
            }
            // A name alone rules a file out, before any ignore rule or setting is looked up.
            if !dir && Dialect::for_path(path).is_none() {
                return skip("inspect.name");
            }
            let mut folders = folders
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let rules = path
                .parent()
                .and_then(|up| folders.get(up))
                .cloned()
                .flatten();
            let matched = rules.as_ref().map_or(ignore::Match::None, |rules| {
                let absolute = || absolute.join(path.strip_prefix(&root).unwrap_or(path));
                rules.matched(path, dir, absolute, &global)
            });
            if matched.is_ignore() {
                return skip("inspect.ignored");
            }
            if matched.is_none() && hidden(entry) {
                return skip("inspect.hidden");
            }
            let settings = lock(&resolver).for_file(path);
            if settings.is_ok_and(|settings| settings.excluded(path)) {
                return skip("inspect.config-exclude");
            }
            if dir {
                match folder_rules(rules.as_ref(), path, false) {
                    Ok(rules) => {
                        folders.insert(path.to_path_buf(), rules);
                    }
                    Err(problem) => {
                        // A poisoned lock still holds the message.
                        walk_errors
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_or_insert(problem);
                        return false;
                    }
                }
            }
            true
        })
        .build();
    for entry in walk {
        let entry = entry
            .map_err(|e| output::printable(&messages::fill("error.walk", &[("error", &e)])))?;
        // The filter has ruled out the names jsonvet does not check; the folder itself, the only
        // entry the filter does not see, is no file.
        if entry.file_type().is_some_and(|t| t.is_file()) {
            files.push(entry.into_path().into_os_string());
        }
    }
    if let Some(problem) = skipped
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    {
        return Err(problem);
    }
    Ok(())
}

/// What names a file apart from its spelling.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Identity {
    #[cfg(unix)]
    Inode(u64, u64),
    Path(PathBuf),
}

/// The identity of `file`, from `meta`, what `std::fs::metadata` said about it.
fn identity(file: &OsStr, meta: &io::Result<std::fs::Metadata>) -> Identity {
    #[cfg(unix)]
    if let Ok(meta) = meta {
        use std::os::unix::fs::MetadataExt;
        return Identity::Inode(meta.dev(), meta.ino());
    }
    // Elsewhere the metadata has no stable file id, so the canonical path stands in.
    #[cfg(not(unix))]
    let _ = meta;
    // A file that cannot be found stays as spelled, so it is reported once per spelling.
    Identity::Path(std::fs::canonicalize(file).unwrap_or_else(|_| file.into()))
}

/// `files` without any that is the same file as an earlier one, so that each is checked once,
/// under its first spelling. Standard input can be given only once, as the arguments check.
/// `ids` holds each file's identity where it is known already.
fn unique(files: Vec<OsString>, ids: Vec<Option<Identity>>, threads: usize) -> Vec<OsString> {
    let ids: Vec<Identity> = if ids.iter().all(Option::is_some) {
        ids.into_iter().flatten().collect()
    } else {
        let files: Vec<_> = files.iter().zip(ids).collect();
        parallel(
            &files,
            threads,
            || false,
            |(file, id)| {
                id.clone()
                    .unwrap_or_else(|| identity(file, &std::fs::metadata(file)))
            },
        )
    };
    let mut seen = std::collections::HashSet::with_capacity(files.len());
    files
        .into_iter()
        .zip(ids)
        .filter_map(|(file, id)| seen.insert(id).then_some(file))
        .collect()
}

/// The rules of one folder's ignore files, and of the folders above it that have any, applied
/// as the `ignore` crate applies them by default.
struct IgnoreRules {
    up: Option<Arc<IgnoreRules>>,
    /// A folder above the walk's own, whose rules match absolute paths.
    above: bool,
    /// The folder holds a `.git` or a `.jj`, so it is a repository's root.
    repo: bool,
    ignore: Gitignore,
    git: Gitignore,
    exclude: Gitignore,
}

impl IgnoreRules {
    /// What the rules say of `path`, as walked; `absolute` gives it as an absolute path, for the
    /// folders above the walk. `.ignore` wins over `.gitignore`, over `info/exclude`, over the
    /// user's `global` file, and the nearest folder wins within each. The git files apply only in
    /// a repository, and not across a nested repository's root.
    fn matched<'a>(
        &'a self,
        path: &Path,
        dir: bool,
        absolute: impl Fn() -> PathBuf,
        global: &'a Gitignore,
    ) -> ignore::Match<&'a ignore::gitignore::Glob> {
        let chain = || std::iter::successors(Some(self), |rules| rules.up.as_deref());
        let in_repo = chain().any(|rules| rules.repo);
        let (mut ignore, mut git, mut exclude) = (Match::None, Match::None, Match::None);
        let mut past_repo = false;
        let mut whole = None;
        for rules in chain() {
            let path = if rules.above {
                whole.get_or_insert_with(&absolute).as_path()
            } else {
                path
            };
            if ignore.is_none() {
                ignore = rules.ignore.matched(path, dir);
            }
            if in_repo && !past_repo {
                if git.is_none() {
                    git = rules.git.matched(path, dir);
                }
                if exclude.is_none() {
                    exclude = rules.exclude.matched(path, dir);
                }
            }
            past_repo |= rules.repo;
        }
        let global = if in_repo {
            global.matched(path, dir)
        } else {
            Match::None
        };
        ignore.or(git).or(exclude).or(global)
    }
}

/// The ignore rules for `dir`, under those of the folders above it, `up`: `up` itself when
/// `dir` adds none. Each ignore file is read as a config file is, so a link to `/dev/zero`
/// or a FIFO stops the walk with an error instead of filling memory or hanging it. A file that
/// is missing or cannot be opened adds no rules, as in git.
fn folder_rules(
    up: Option<&Arc<IgnoreRules>>,
    dir: &Path,
    above: bool,
) -> Result<Option<Arc<IgnoreRules>>, String> {
    let dot_git = std::fs::metadata(dir.join(".git")).ok();
    let repo = dot_git.is_some() || dir.join(".jj").exists();
    let ignore = ignore_rules(dir, Some(&dir.join(".ignore")))?;
    let git = ignore_rules(dir, Some(&dir.join(".gitignore")))?;
    let git_dir = match dot_git {
        Some(meta) if meta.is_file() => common_dir(dir)?,
        Some(_) => Some(dir.join(".git")),
        None => None,
    };
    let exclude = ignore_rules(dir, git_dir.map(|d| d.join("info/exclude")).as_deref())?;
    if !repo && ignore.is_empty() && git.is_empty() && exclude.is_empty() {
        return Ok(up.cloned());
    }
    Ok(Some(Arc::new(IgnoreRules {
        up: up.cloned(),
        above,
        repo,
        ignore,
        git,
        exclude,
    })))
}

/// The folder a worktree's `.git` file leads to, which holds its `info/exclude`, if it has one.
fn common_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    let first_line = |path: &Path| match read_small(path, MAX_CONFIG_BYTES) {
        Ok(text) => Ok(text.lines().next().map(str::to_owned)),
        Err(e) if e.kind() == io::ErrorKind::Other => Err(walk_error(path, &e)),
        Err(_) => Ok(None),
    };
    let Some(git_dir) = first_line(&dir.join(".git"))?
        .and_then(|line| line.strip_prefix("gitdir: ").map(|d| dir.join(d)))
    else {
        return Ok(None);
    };
    // A submodule's `.git` file leads to a folder with no `commondir`, and git reads no
    // `info/exclude` for it.
    let Some(common) = first_line(&git_dir.join("commondir"))? else {
        return Ok(None);
    };
    Ok(Some(git_dir.join(common)))
}

/// The rules in the ignore file at `file`, matched relative to `dir`. As in git, a line that is
/// not a valid pattern matches nothing, and reading stops at the first line that is not UTF-8.
fn ignore_rules(dir: &Path, file: Option<&Path>) -> Result<Gitignore, String> {
    let mut builder = GitignoreBuilder::new(dir);
    if let Some(file) = file {
        match read_small_bytes(file, MAX_CONFIG_BYTES) {
            Ok(bytes) => {
                let text = match std::str::from_utf8(&bytes) {
                    Ok(text) => text,
                    Err(e) => {
                        let valid = &bytes[..e.valid_up_to()];
                        let whole = valid
                            .iter()
                            .rposition(|&b| b == b'\n')
                            .map_or(&[][..], |end| &valid[..end]);
                        std::str::from_utf8(whole).unwrap_or_default()
                    }
                };
                let text = text.strip_prefix('\u{feff}').unwrap_or(text);
                for line in text.lines() {
                    let _ = builder.add_line(None, line);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Other => return Err(walk_error(file, &e)),
            Err(_) => {}
        }
    }
    Ok(builder.build().unwrap_or_else(|_| Gitignore::empty()))
}

/// The walk's error for the file at `path`.
fn walk_error(path: &Path, problem: &io::Error) -> String {
    let error = format!("{}: {problem}", path.display());
    output::printable(&messages::fill("error.walk", &[("error", &error)]))
}

/// Whether the walk skips `entry` as hidden: its name starts with a dot, or on Windows the
/// system marks it hidden.
fn hidden(entry: &ignore::DirEntry) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_HIDDEN
        if entry
            .metadata()
            .is_ok_and(|meta| meta.file_attributes() & 0x2 != 0)
        {
            return true;
        }
    }
    entry.file_name().as_encoded_bytes().starts_with(b".")
}

#[cfg(test)]
mod tests {
    use super::folder_rules;
    use crate::read::{MAX_CONFIG_BYTES, read_small};

    #[test]
    fn small_files_are_read_up_to_their_limit_and_no_further() {
        let dir = std::env::temp_dir().join(format!("jsonvet-small-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("f");
        std::fs::write(&path, "0123456789").expect("written");
        assert_eq!(read_small(&path, 10).expect("ten bytes"), "0123456789");
        assert!(read_small(&path, 9).is_err());
        // An ignore file is judged by its size alone; sparse files, so nothing is written.
        let sized = |len: u64| {
            std::fs::File::create(dir.join(".gitignore"))
                .and_then(|file| file.set_len(len))
                .expect("a large file");
        };
        sized(MAX_CONFIG_BYTES);
        assert!(folder_rules(None, &dir, false).is_ok());
        sized(MAX_CONFIG_BYTES + 1);
        assert!(folder_rules(None, &dir, false).is_err_and(|e| e.ends_with("larger than 16 MB")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
