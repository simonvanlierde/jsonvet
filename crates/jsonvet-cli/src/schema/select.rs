//! Which schema each file is checked against, and whether its errors may quote it: the one
//! `--schema` gives, else the one a config file names, else the one a file's own `$schema`
//! names (ADR 0012).

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use jsonvet::{Dialect, Event, EventKind, Rule};

use memchr::memmem;

use super::limits::{PATTERN_BYTES, RUN_PATTERNS};
use super::{Diagnostic, Schema};
use crate::settings::{self, Settings};
use crate::{Checked, check, lock, messages, output};

/// Whether the file of `job`, shown as `name`, with `text`, is checked against a schema: the one
/// given, or one its own `$schema` may name.
pub(crate) fn with_schema(((settings, schema), _): &Job, name: &OsStr, text: &str) -> bool {
    schema.is_some()
        || may_name_a_path(text)
            && settings.config_for(&name.to_string_lossy(), text).dialect() != Dialect::JsonLines
}

/// A file to check, with its settings and the schema it is checked against, if any.
pub(crate) type Job = ((Arc<Settings>, Option<Arc<Schema>>), OsString);

pub(crate) enum ConfiguredSchema<'a> {
    Explicit(&'a Path),
    Config(&'a settings::SchemaPattern),
}

pub(crate) fn configured_schema<'a>(
    given: Option<&'a Path>,
    settings: &'a Settings,
    name: &OsStr,
) -> Option<ConfiguredSchema<'a>> {
    given.map(ConfiguredSchema::Explicit).or_else(|| {
        settings
            .schema_for(&name.to_string_lossy())
            .map(ConfiguredSchema::Config)
    })
}

/// Each file, shown by the name `shown` gives it, with its settings and schema: the one at
/// `given`, from `--schema`, or else the one its config file names, through `load`.
pub(crate) fn jobs(
    files: Vec<OsString>,
    shown: &impl Fn(&OsStr) -> OsString,
    settings_for: &impl Fn(&Path) -> Result<Arc<Settings>, String>,
    given: Option<&Path>,
    load: &impl Fn(&Path, bool) -> Loaded,
) -> Result<Vec<Job>, String> {
    // `--schema` is the user's own choice, so it may be anywhere and its errors quote it.
    let explicit = given
        .map(|path| load(path, false))
        .transpose()
        .map_err(|e| output::printable(&e))?;
    // Settings are shared between files of a folder, so each set is walked once.
    let mut walked = std::collections::HashSet::new();
    files
        .into_iter()
        .map(|file| {
            let name = shown(&file);
            let settings = settings_for(Path::new(&name))?;
            // A schema the config names is read even if no file matches its glob, so a missing
            // one is never passed over. `--schema` replaces them all.
            if explicit.is_none() && walked.insert(Arc::as_ptr(&settings)) {
                for entry in &settings.schemas {
                    load(&entry.schema, entry.confined).map_err(|e| output::printable(&e))?;
                }
            }
            let schema = match configured_schema(given, &settings, &name) {
                Some(ConfiguredSchema::Explicit(_)) => explicit.clone(),
                Some(ConfiguredSchema::Config(entry)) => {
                    Some(load(&entry.schema, entry.confined).map_err(|e| output::printable(&e))?)
                }
                None => None,
            };
            Ok(((settings, schema), file))
        })
        .collect()
}

/// A schema, or why it cannot be used.
pub(crate) type Loaded = Result<Arc<Schema>, String>;

/// Local schemas are cached by canonical path and whether their errors are quiet. Downloaded
/// schemas are cached by source and URL.
#[derive(Default)]
pub(crate) struct Schemas {
    loaded: Mutex<HashMap<(SchemaKey, bool), Loaded>>,
    /// The regexes of the schemas read, as [`RUN_PATTERNS`] counts them, also of those that
    /// failed after they were counted. Changed only while `loaded` is held.
    patterns: AtomicUsize,
    /// Why the run stops: a schema took it past [`RUN_PATTERNS`].
    over: OnceLock<String>,
    /// What each `$schema` path, from each folder of the files that hold one, leads to.
    own: Mutex<HashMap<(PathBuf, String), Own>>,
    /// The `$schema` paths that lead to no file, each joined to the folder of a file naming it
    /// and folded by name, so `a/../s.json` and `b/../s.json` are one.
    missing: Mutex<BTreeSet<PathBuf>>,
    /// `--require-schema-files`: a missing `$schema` file is an error, not a note.
    require_files: bool,
    /// Editor requests need the schema even when the document is not ready to validate.
    editor: bool,
    /// Local schemas compiled by earlier checks, which a language server keeps.
    kept: Option<Arc<KeptSchemas>>,
}

/// Compiled local schemas a language server keeps from one check to the next, so a keystroke
/// does not read and compile the document's schema again. Each is kept under the config file
/// whose settings compiled it, with a [`Stamp`] of the schema file and one of that config file,
/// and read again once either differs.
#[derive(Default)]
pub(crate) struct KeptSchemas(Mutex<HashMap<KeptKey, KeptSchema>>);

/// The canonical schema path, whether its errors are quiet, and the config file read for it.
type KeptKey = (PathBuf, bool, Option<PathBuf>);

/// What tells an edited file apart: its length and modification time, and on Unix its inode and
/// change time, which still move when a copy or a coarse clock keeps the modification time.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            inode: meta.ino(),
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

struct KeptSchema {
    stamp: (Stamp, Option<Stamp>),
    /// Its regexes, as [`RUN_PATTERNS`] counts them, so each check counts them again.
    patterns: usize,
    schema: Arc<Schema>,
}

impl KeptSchemas {
    /// Drop the schemas at none of `paths`, the schemas open documents use.
    pub(crate) fn retain(&self, paths: &BTreeSet<PathBuf>) {
        let paths: BTreeSet<PathBuf> = paths.iter().map(|path| canonical(path)).collect();
        lock(&self.0).retain(|(path, ..), _| paths.contains(path));
    }

    /// The schema at the `canonical` path, read under the config file `source`, kept if neither
    /// file changed, else from `load`.
    fn get(
        &self,
        (canonical, quiet, source): KeptKey,
        admit: &dyn Fn(usize) -> Result<(), String>,
        load: impl FnOnce(&dyn Fn(usize) -> Result<(), String>) -> Result<Schema, String>,
    ) -> Loaded {
        // Taken before the reads: a file written in between reads again next time.
        let stamp = Stamp::of(&canonical).and_then(|schema| match &source {
            Some(source) => Some((schema, Some(Stamp::of(source)?))),
            None => Some((schema, None)),
        });
        let key = (canonical, quiet, source);
        let mut kept = lock(&self.0);
        if let Some(found) = kept.get(&key).filter(|found| Some(found.stamp) == stamp) {
            admit(found.patterns)?;
            return Ok(Arc::clone(&found.schema));
        }
        #[cfg(test)]
        KEPT_MISSES.set(KEPT_MISSES.get() + 1);
        let patterns = Cell::new(0);
        let schema = Arc::new(load(&|count| {
            patterns.set(count);
            admit(count)
        })?);
        if let Some(stamp) = stamp {
            let patterns = patterns.get();
            let schema = Arc::clone(&schema);
            kept.insert(
                key,
                KeptSchema {
                    stamp,
                    patterns,
                    schema,
                },
            );
        }
        Ok(schema)
    }
}

/// The schema a file's own `$schema` names: none if it is not there, or why it cannot be used.
type Own = Result<Option<SelectedSchema>, String>;

#[derive(Clone)]
pub(crate) enum SelectedSchema {
    Ready(Arc<Schema>),
    Deferred(OwnSchemaFile),
}

#[derive(Clone)]
pub(crate) struct OwnSchemaFile {
    folder: PathBuf,
    name: String,
    root: PathBuf,
}

impl OwnSchemaFile {
    fn new(name: &str, path: String, root: &impl Fn(&Path) -> PathBuf) -> Self {
        let name = Path::new(name);
        Self {
            folder: name.parent().unwrap_or(Path::new("")).to_owned(),
            name: path,
            root: root(name),
        }
    }

    pub(crate) fn path(&self) -> PathBuf {
        self.folder.join(&self.name)
    }

    pub(crate) fn exists(&self) -> Result<bool, String> {
        settings::confined(&self.name, &self.folder, &self.root)
    }
}

#[derive(Eq, Hash, PartialEq)]
enum SchemaKey {
    Local(PathBuf),
    Download(DownloadSource, String),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(crate) enum DownloadSource {
    Catalog,
    Remote,
}

/// `path` with symlinks and `..` resolved, so every spelling of a file is one key.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
thread_local! {
    /// How many schemas [`KeptSchemas`] had to read.
    pub(crate) static KEPT_MISSES: Cell<usize> = const { Cell::new(0) };
}

impl Schemas {
    /// No schema read yet; with `require_files`, a missing `$schema` file is an error.
    pub(crate) fn requiring_files(require_files: bool) -> Self {
        Self {
            require_files,
            ..Self::default()
        }
    }

    /// For a language server, which keeps compiled schemas in `kept` between checks.
    pub(crate) fn for_editor(kept: &Arc<KeptSchemas>) -> Self {
        Self {
            editor: true,
            kept: Some(Arc::clone(kept)),
            ..Self::default()
        }
    }

    /// As [`Schemas::get`], for the schema at `path` read under `settings`: a language server's
    /// schemas come from those it keeps while the file and the settings' config file are as
    /// they were.
    pub(crate) fn get_under(
        &self,
        path: &Path,
        quiet: bool,
        settings: &Settings,
        load: impl FnOnce(&dyn Fn(usize) -> Result<(), String>) -> Result<Schema, String>,
    ) -> Loaded {
        let canonical = canonical(path);
        let key = SchemaKey::Local(canonical.clone());
        self.get_named(key, path, quiet, |admit| match &self.kept {
            Some(kept) => kept.get((canonical, quiet, settings.source.clone()), admit, load),
            None => load(admit).map(Arc::new),
        })
    }

    /// The schema at `path`, from `load` the first time it is asked for with `quiet`. Every
    /// spelling of a path, such as `x/../s.json` for `s.json`, reads it once: else a file
    /// could name one large schema many ways and have it read for each. `load` hands the number
    /// of regexes in the schema to its argument before it compiles any: one that takes the run
    /// past [`RUN_PATTERNS`] is an error, and so is every schema after it.
    pub(crate) fn get(
        &self,
        path: &Path,
        quiet: bool,
        load: impl FnOnce(&dyn Fn(usize) -> Result<(), String>) -> Result<Schema, String>,
    ) -> Loaded {
        let key = SchemaKey::Local(canonical(path));
        self.get_named(key, path, quiet, |admit| load(admit).map(Arc::new))
    }

    pub(crate) fn get_download(
        &self,
        source: DownloadSource,
        url: &str,
        load: impl FnOnce(&dyn Fn(usize) -> Result<(), String>) -> Result<Schema, String>,
    ) -> Loaded {
        self.get_named(
            SchemaKey::Download(source, url.to_owned()),
            Path::new(&crate::catalog::shown_url(url)),
            false,
            |admit| load(admit).map(Arc::new),
        )
    }

    fn get_named(
        &self,
        key: SchemaKey,
        path: &Path,
        quiet: bool,
        load: impl FnOnce(&dyn Fn(usize) -> Result<(), String>) -> Loaded,
    ) -> Loaded {
        // A poisoned lock still holds every schema read.
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loaded
            .entry((key, quiet))
            .or_insert_with(|| {
                // A catalog load can parse a cached, a fetched and a stale body in turn: each
                // count replaces the last, so only the body it keeps stays counted.
                let counted = Cell::new(0);
                let admit = |count: usize| {
                    self.over()?;
                    let patterns = self.patterns.load(Ordering::Relaxed) - counted.get() + count;
                    if patterns > RUN_PATTERNS {
                        let error = messages::fill(
                            "schema.run-patterns",
                            &[
                                ("path", &path.display()),
                                ("limit", &RUN_PATTERNS),
                                ("mb", &(PATTERN_BYTES >> 20)),
                            ],
                        );
                        return Err(self.over.get_or_init(|| error).clone());
                    }
                    self.patterns.store(patterns, Ordering::Relaxed);
                    counted.set(count);
                    Ok(())
                };
                load(&admit)
            })
            .clone()
    }

    /// Why the run must stop, once a schema read took it past [`RUN_PATTERNS`]: a usage error,
    /// whichever file named the schema, so the verdict does not depend on which thread read it
    /// first.
    pub(crate) fn over(&self) -> Result<(), String> {
        self.over.get().map_or(Ok(()), |error| Err(error.clone()))
    }

    /// What the `$schema` `path` in a file in `folder` leads to, from `find` the first time it
    /// is asked for from that folder. Where a path leads, and whether it stays in the project,
    /// depend on the folder and the path alone, so the answer holds for every file there, and
    /// thousands of files that name one schema look it up once.
    fn own(&self, folder: &Path, path: &str, find: impl FnOnce() -> Own) -> Own {
        let key = (folder.to_owned(), path.to_owned());
        // A poisoned lock still holds every answer, and none is held while `find` runs: it
        // looks at the file system. Two threads may then both run it, with the same answer.
        let known = self
            .own
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(own) = known.get(&key) {
            return own.clone();
        }
        drop(known);
        let own = find();
        self.own
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key, own.clone());
        own
    }

    /// Observe local schema dependencies that passed confinement but do not exist yet.
    pub(crate) fn observe_missing(&self, observe: &impl Fn(&Path)) {
        let missing = self
            .missing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for path in missing.iter() {
            observe(path);
        }
    }

    /// One runtime note for each missing `$schema` path, sorted by path. These do not fail a run,
    /// and there are none when `require_files` reports each file instead.
    pub(crate) fn missing_notes(&self) -> Vec<String> {
        if self.require_files {
            return Vec::new();
        }
        let missing = self
            .missing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        missing
            .iter()
            .map(|path| messages::fill("schema.missing", &[("path", &path.to_string_lossy())]))
            .collect()
    }
}

/// A file's top-level `$schema` declaration, found as the parser emits events. Only the
/// declaration is kept, so no event has to outlive its callback.
#[derive(Default)]
pub(crate) struct OwnSchema {
    /// How many levels under the top-level object the events are, once it opens.
    depth: Option<usize>,
    /// Whether the next event is the value of the top-level `$schema`.
    value: bool,
    /// Whether the first top-level `$schema`, or the end of the object, has been seen.
    done: bool,
    /// What that `$schema` names.
    found: Option<(usize, String)>,
    /// That `$schema` if it is a URL, without its fragment, for `remote-schemas`.
    pub(crate) url: Option<String>,
}

/// A document parsed for its top-level `$schema`, kept so [`check_own_schema`] need not parse it
/// again.
pub(crate) type Parsed<'t> = (jsonvet::Report<'t>, OwnSchema);

/// Whether `parsed`, the parse of `text`, declares a local schema, which takes precedence over
/// the catalog.
pub(crate) fn names_local(text: &str, parsed: Option<&Parsed<'_>>) -> bool {
    parsed.is_some_and(|(_, own)| own.found.is_some()) && may_name_a_path(text)
}

/// The parse of a document that may declare a `$schema`, for a local path, or for a URL as well
/// with `urls`. JSON Lines holds many documents, so none applies.
pub(crate) fn parse_declared<'t>(
    name: &str,
    text: &'t str,
    settings: &Settings,
    urls: bool,
) -> Option<Parsed<'t>> {
    let config = settings.config_for(name, text);
    // `may_name_a_path` is true for every escape that may spell the key.
    let named =
        may_name_a_path(text) || urls && memmem::find(text.as_bytes(), b"$schema").is_some();
    (config.dialect() != Dialect::JsonLines && named).then(|| parse_own(text, &config))
}

/// The URL a document's top-level `$schema` names, if any, without its fragment. JSON Lines holds
/// many documents, so none applies.
pub(crate) fn schema_url(name: &str, text: &str, settings: &Settings) -> Option<String> {
    declared_url(name, text, settings, false)
}

/// Find the same URL while an earlier member of the editor buffer is unfinished.
pub(crate) fn editor_schema_url(name: &str, text: &str, settings: &Settings) -> Option<String> {
    declared_url(name, text, settings, true)
}

fn declared_url(name: &str, text: &str, settings: &Settings, editor: bool) -> Option<String> {
    let (report, own) = parse_declared(name, text, settings, true)?;
    if editor && !own.done && has_syntax_error(&report) {
        let dialect = settings.config_for(name, text).dialect();
        let (_, declared) = jsonvet::editor_schema(text, dialect)?;
        return remote_url(&declared);
    }
    own.url
}

/// Whether the pre-scan [`may_name_a_path`] would skip a document that does name a local schema:
/// a false negative, which silently drops the schema. Public only through the fuzz target
/// `prescan`.
pub(crate) fn prescan_misses(name: &str, text: &str, settings: &Settings) -> bool {
    let config = settings.config_for(name, text);
    if config.dialect() == Dialect::JsonLines || may_name_a_path(text) {
        return false;
    }
    parse_own(text, &config).1.found.is_some()
}

fn parse_own<'t>(text: &'t str, config: &jsonvet::Config) -> (jsonvet::Report<'t>, OwnSchema) {
    let mut own = OwnSchema::default();
    let report = jsonvet::parse_with(text, config, &mut |event| own.event(&event));
    (report, own)
}

fn has_syntax_error(report: &jsonvet::Report<'_>) -> bool {
    report.problems().iter().any(|p| p.rule() == Rule::Syntax)
}

pub(crate) enum OwnPolicy {
    Absent,
    InvalidDocument,
    Local(OwnSchemaFile),
}

pub(crate) fn own_policy(
    name: &str,
    text: &str,
    config: &jsonvet::Config,
    root: &impl Fn(&Path) -> PathBuf,
) -> OwnPolicy {
    if !may_name_a_path(text) {
        return OwnPolicy::Absent;
    }
    let (report, own) = parse_own(text, config);
    let Some((_, path)) = own.found else {
        return OwnPolicy::Absent;
    };
    if has_syntax_error(&report) {
        return OwnPolicy::InvalidDocument;
    }
    OwnPolicy::Local(OwnSchemaFile::new(name, path, root))
}

impl OwnSchema {
    fn event(&mut self, event: &Event<'_>) {
        if self.done {
            return;
        }
        if self.value {
            self.done = true;
            if let EventKind::String(path) = &event.kind {
                // A fragment points into the schema, as in `s.json#`; the file is the same.
                self.found = local_path(event.offset, path);
                self.url = remote_url(path);
            }
            return;
        }
        let Some(depth) = &mut self.depth else {
            self.depth = Some(0);
            self.done = event.kind != EventKind::ObjectStart;
            return;
        };
        match &event.kind {
            EventKind::ObjectStart | EventKind::ArrayStart => *depth += 1,
            EventKind::End if *depth == 0 => self.done = true,
            EventKind::End => *depth -= 1,
            EventKind::Key(key) if *depth == 0 && **key == *b"$schema" => self.value = true,
            _ => {}
        }
    }
}

fn remote_url(declared: &str) -> Option<String> {
    let url = declared.split_once('#').map_or(declared, |(url, _)| url);
    is_url(url).then(|| url.to_owned())
}

fn local_path(offset: usize, path: &str) -> Option<(usize, String)> {
    let path = path.split_once('#').map_or(path, |(path, _)| path);
    (!path.is_empty() && !is_url(path)).then(|| (offset, path.to_owned()))
}

/// Whether some `$schema` in `text` may hold a path rather than a URL, so the text is worth
/// parsing into events: they take 10 times its memory and 2.5 times as long as a plain check,
/// and most `$schema` values are URLs. Anything but `$schema`, a quote, `:` and a URL is a maybe,
/// and so is any escape that [`may_spell_the_key`] says can spell the key.
fn may_name_a_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    memmem::find_iter(bytes, b"$schema").any(|at| {
        let rest = text[at + "$schema".len()..].trim_start_matches(['"', '\'']);
        rest.trim_start().strip_prefix(':').is_none_or(|value| {
            // Only the opening quote: a quote after it is part of the value.
            let value = value.trim_start();
            !is_url(value.strip_prefix(['"', '\'']).unwrap_or(value))
        })
    }) || {
        let mut from = 0;
        while let Some(found) = memchr::memchr(b'\\', &bytes[from..]) {
            let at = from + found;
            match bytes.get(at + 1) {
                // An escaped backslash, so the byte after it stands for itself.
                Some(b'\\') => from = at + 2,
                _ if may_spell_the_key(&bytes[at + 1..]) => return true,
                _ => from = at + 1,
            }
        }
        false
    }
}

/// Whether the escape whose backslash comes just before `next` can stand for a character of
/// `$schema` or join two parts of it: `\u` or JSON5's `\x` with the code of one of its
/// characters, one of them that JSON5 lets stand for itself, such as `\s`, or a backslash that
/// continues a JSON5 string over a line break.
fn may_spell_the_key(next: &[u8]) -> bool {
    let digit = |b: u8| char::from(b).to_digit(16);
    match *next {
        [b'u', b'0', b'0', high, low, ..] | [b'x', high, low, ..] => digit(high)
            .zip(digit(low))
            .is_some_and(|(high, low)| b"$schema".iter().any(|&c| u32::from(c) == high * 16 + low)),
        // U+2028 and U+2029 are E2 80 A8 and E2 80 A9.
        [
            b'$' | b's' | b'c' | b'h' | b'e' | b'm' | b'a' | b'\n' | b'\r',
            ..,
        ]
        | [0xE2, 0x80, 0xA8 | 0xA9, ..] => true,
        _ => false,
    }
}

/// Whether `text` starts with a URI scheme: a letter, then letters, digits, `+`, `-` or `.`,
/// then `:`. One letter is a Windows drive, as in `C:\schemas\a.json`, so a scheme takes two.
fn is_url(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// Check a file's text with no schema given for it, which [`with_schema`] says may name one in its
/// own `$schema`, against that schema if any, relative to the file's folder, through `load`. The schema must be inside the file's own
/// project, as `root` gives it, and its errors quote nothing from it (ADR 0012). One that does not
/// exist is skipped and noted by [`Schemas::missing_notes`]. One outside the project or that cannot
/// be used is an error at the `$schema` value, and so is a missing one with `require_files`. JSON Lines holds many documents, so no one
/// `$schema` applies. `parsed` is the file's parse from [`parse_declared`], if it has one.
#[expect(
    clippy::too_many_arguments,
    reason = "the catalog's selection parse comes along with the file it was made of"
)]
pub(crate) fn check_own_schema<'t>(
    name: &str,
    text: &'t str,
    settings: &Settings,
    schemas: &Schemas,
    root: &impl Fn(&Path) -> PathBuf,
    load: &impl Fn(&Path) -> Loaded,
    parts: usize,
    parsed: Option<Parsed<'t>>,
) -> (Checked<'t>, Option<SelectedSchema>) {
    let config = settings.config_for(name, text);
    if config.dialect() == Dialect::JsonLines {
        return (check(name, text, settings, None, parts, None), None);
    }
    // With the file's own depth limit, so a file with no usable `$schema` gets the report a
    // plain check gives, without a second parse.
    let (report, own) = parsed.unwrap_or_else(|| parse_own(text, &config));
    let syntax_error = has_syntax_error(&report);
    let found = if !syntax_error {
        own.found
    } else if schemas.editor && (own.found.is_some() || !own.done) {
        own.found.or_else(|| {
            let (offset, path) = jsonvet::editor_schema(text, config.dialect())?;
            local_path(offset, &path)
        })
    } else {
        None
    };
    let Some((offset, path)) = found else {
        return ((report, Vec::new()), None);
    };
    let folder = Path::new(name).parent().unwrap_or(Path::new(""));
    let own = schemas.own(folder, &path, || {
        // A schema that is not there is skipped like a URL: tools name one under
        // `node_modules` that a CI run may not have installed.
        let boundary = root(Path::new(name));
        if !settings::confined(&path, folder, &boundary)? {
            schemas
                .missing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(settings::lexical(&folder.join(&path)));
            return Ok(None);
        }
        if syntax_error {
            Ok(Some(SelectedSchema::Deferred(OwnSchemaFile {
                folder: folder.to_owned(),
                name: path.clone(),
                root: boundary,
            })))
        } else {
            load(&folder.join(&path)).map(|schema| Some(SelectedSchema::Ready(schema)))
        }
    });
    if syntax_error {
        return ((report, Vec::new()), own.ok().flatten());
    }
    let checked = match own {
        // With `require_files`, a schema that is not there is an error at the `$schema` value.
        Ok(None) if schemas.require_files => (
            report,
            vec![Diagnostic {
                offset,
                message: output::printable(&messages::fill(
                    "schema.missing-required",
                    &[("path", &path)],
                )),
                summary: false,
                path: None,
            }],
        ),
        Ok(None | Some(SelectedSchema::Deferred(_))) => (report, Vec::new()),
        // As with `--schema`.
        Ok(Some(SelectedSchema::Ready(schema))) => {
            let checked = check(name, text, settings, Some(&schema), parts, None);
            return (checked, Some(SelectedSchema::Ready(schema)));
        }
        Err(error) => (
            report,
            vec![Diagnostic {
                offset,
                message: output::printable(&error),
                summary: false,
                path: None,
            }],
        ),
    };
    (checked, None)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{DownloadSource, Job, Schema, Schemas, Settings, with_schema};

    /// The answer decides whether a file counts at its size or at many times it when a chunk is
    /// cut, which no report shows.
    #[test]
    fn only_a_file_that_may_have_a_schema_counts_as_checked_against_one() {
        let schema = Schema::load_text(
            std::path::Path::new("s.json"),
            "{}",
            &Settings::default(),
            false,
            |_| Ok(()),
        )
        .expect("schema");
        let given = Some(std::sync::Arc::new(schema));
        let local = r#"{"$schema": "s.json"}"#;
        for (name, text, schema, expected) in [
            ("a.json", "{}", &given, true),
            ("a.json", local, &None, true),
            ("a.json", "{}", &None, false),
            ("a.json", r#"{"$schema": "https://x"}"#, &None, false),
            // JSON Lines holds many documents, so no one `$schema` applies.
            ("a.jsonl", local, &None, false),
        ] {
            let job: Job = ((std::sync::Arc::default(), schema.clone()), name.into());
            assert_eq!(with_schema(&job, &job.1, text), expected, "{name}: {text}");
        }
    }

    #[test]
    fn only_the_editor_recovers_a_schema_url_after_an_unfinished_member() {
        let url = "https://schemas.example.test/app.json";
        let settings = Settings::default();
        for (text, cli_url) in [
            (format!(r#"{{"port":0,"$schema":"{url}"}}"#), Some(url)),
            (format!(r#"{{"port":,"$schema":"{url}"}}"#), None),
        ] {
            assert_eq!(
                super::schema_url("app.json", &text, &settings).as_deref(),
                cli_url
            );
            assert_eq!(
                super::editor_schema_url("app.json", &text, &settings).as_deref(),
                Some(url)
            );
        }
    }

    #[test]
    fn incomplete_schema_is_watched_without_compiling_for_diagnostics() {
        let dir =
            std::env::temp_dir().join(format!("jsonvet-incomplete-schema-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let dir = dir.canonicalize().expect("canonical project root");
        let schema = dir.join("s.json");
        std::fs::write(&schema, "{}").expect("schema");
        let name = dir.join("a.json");
        let settings = Settings::default();
        let check = |schemas: &Schemas| {
            super::check_own_schema(
                &name.to_string_lossy(),
                r#"{"p": , "$schema":"s.json"}"#,
                &settings,
                schemas,
                &|_| dir.clone(),
                &|_| panic!("an incomplete document must not load this schema"),
                1,
                None,
            )
        };
        let ((report, findings), selected) =
            check(&Schemas::for_editor(&std::sync::Arc::default()));
        let Some(super::SelectedSchema::Deferred(file)) = selected else {
            panic!("diagnostics must retain the schema source");
        };
        assert_eq!(file.path(), schema);
        assert_eq!(report.problems()[0].rule(), jsonvet::Rule::Syntax);
        assert_eq!(findings.len(), 0);
        let (_, selected) = check(&Schemas::default());
        assert!(
            selected.is_none(),
            "the CLI does not need a deferred schema"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_spelling_of_a_schema_path_reads_it_once() {
        let dir = std::env::temp_dir().join(format!("jsonvet-spellings-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("x")).expect("a temporary directory");
        std::fs::write(dir.join("s.json"), "{}").expect("written");
        let schemas = Schemas::default();
        let reads = AtomicUsize::new(0);
        let read = |admit: &dyn Fn(usize) -> Result<(), String>| {
            reads.fetch_add(1, Ordering::Relaxed);
            Schema::load(&dir.join("s.json"), &Settings::default(), false, admit)
        };
        for path in ["s.json", "x/../s.json", "x/../x/../s.json", "./s.json"] {
            assert!(schemas.get(&dir.join(path), true, read).is_ok(), "{path}");
        }
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        // Quiet and not are two reads, since their errors differ.
        assert!(schemas.get(&dir.join("s.json"), false, read).is_ok());
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_last_attempt_of_one_load_counts_its_patterns() {
        // A catalog load may parse a cached, a fetched and a stale body; only the one it keeps
        // stays counted.
        let schemas = Schemas::default();
        let loaded = schemas.get_download(
            DownloadSource::Catalog,
            "https://json.schemastore.org/x.json",
            |admit| {
                admit(600)?;
                admit(600)?;
                Schema::load_text(
                    std::path::Path::new("x.json"),
                    "{}",
                    &Settings::default(),
                    false,
                    admit,
                )
            },
        );
        assert_eq!(loaded.err(), None);
        assert!(schemas.over().is_ok());
        assert!(
            schemas
                .get_download(
                    DownloadSource::Catalog,
                    "https://json.schemastore.org/y.json",
                    |admit| {
                        admit(super::RUN_PATTERNS)?;
                        Schema::load_text(
                            std::path::Path::new("y.json"),
                            "{}",
                            &Settings::default(),
                            false,
                            admit,
                        )
                    }
                )
                .is_ok()
        );
    }

    /// Documents and whether the pre-scan finds a `$schema` that may hold a path in each.
    const PRESCANNED: &[(&str, bool)] = &[
        ("{}", false),
        (r#"{"$schema": "https://x/s.json", "a": 1}"#, false),
        ("{$schema: 'https://x/s.json'}", false),
        (
            r#"{"a": {"$schema":"http://x"}, "$schema" : "urn:x"}"#,
            false,
        ),
        (r#"{"$schema": "s.json"}"#, true),
        (r#"{"$schema": "C:\\s.json"}"#, true),
        (r#"{"$schema": /* https://x */ "s.json"}"#, true),
        (r#"{"$schema" /* c */: "https://x"}"#, true),
        (r#"{"$schema": 1}"#, true),
        (r#"{"a": "https://x", "$schema": "s.json"}"#, true),
        ("{\"$schema", true),
        (r#"{"\u0024schema": "https://x"}"#, true),
        (r#"{"\x24schema": "https://x"}"#, true),
        ("{\"$sch\\\nema\": \"https://x\"}", true),
        ("{\"$sch\\\u{2028}ema\": \"https://x\"}", true),
        (r#"{"a\tb": "c:\\d", "$schema": "https://x"}"#, false),
        // JSON5 reads `\a` as `a`.
        (r#"{"$schem\a": "https://x"}"#, true),
        (r#"{"$\u0073chema": "https://x"}"#, true),
        (r#"{"$sch\x45ma": "https://x"}"#, false),
        (r#"{"$sch\x65ma": "https://x"}"#, true),
        // Escapes that spell no character of the key, and an escaped backslash.
        (
            r#"{"a": "caf\u00e9 \u4e2d \"q\"", "b": "C:\\src\\schemas"}"#,
            false,
        ),
        ("{\"a\": \"\\\\u0024schema\"}", false),
        ("{\"a\": \"\\\\\\u0024schema\"}", true),
        // A quote inside the value is part of it, so this names no URL.
        (r#"{"$schema": "'https://x"}"#, true),
        (r#"{$schema: '"https://x'}"#, true),
    ];

    #[test]
    fn only_a_dollar_schema_that_may_hold_a_path_is_worth_parsing() {
        for &(text, path) in PRESCANNED {
            assert_eq!(super::may_name_a_path(text), path, "{text}");
        }
    }

    #[test]
    fn the_prescan_misses_no_local_schema_in_its_own_table() {
        for &(text, _) in PRESCANNED {
            for name in ["x.json", "x.jsonc", "x.json5"] {
                // Through the crate's wrapper for the fuzz target, which reaches this module's.
                let misses = crate::prescan_misses(name, text);
                assert!(!misses, "{name}: {text}");
            }
        }
    }

    #[test]
    fn is_url_tells_a_scheme_from_a_windows_drive() {
        for (text, url) in [
            ("https://x", true),
            ("ab:x", true),
            ("C:\\a.json", false),
            ("./a.json", false),
            ("a.json", false),
            // A scheme starts with a letter.
            ("1a:x", false),
        ] {
            assert_eq!(super::is_url(text), url, "{text}");
        }
    }

    #[test]
    fn check_own_schema_runs_on_duplicate_key_without_syntax_error() {
        let dir = std::env::temp_dir().join(format!("jsonvet-own-schema-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let dir = dir.canonicalize().expect("canonical project root");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties": {"b": {"type": "integer"}}, "required": ["b"]}"#,
        )
        .expect("write schema");
        let settings = Settings::default();
        let schemas = Schemas::default();
        let root = |_path: &std::path::Path| dir.clone();
        let load = |path: &std::path::Path, quiet: bool| {
            Schema::load(path, &settings, quiet, |_| Ok(())).map(std::sync::Arc::new)
        };
        let file = dir.join("test.json");
        let text = r#"{"$schema": "s.json", "k": 1, "k": 2, "b": "bad"}"#;
        let ((report, errors), _) = super::check_own_schema(
            &file.to_string_lossy(),
            text,
            &settings,
            &schemas,
            &root,
            &|path| load(path, true),
            1,
            None,
        );
        assert_eq!(report.problems().len(), 1);
        assert_eq!(report.problems()[0].rule(), jsonvet::Rule::DuplicateKey);
        assert_eq!(errors.len(), 1);
        assert_eq!(Some(errors[0].offset), text.find(r#""bad""#));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
