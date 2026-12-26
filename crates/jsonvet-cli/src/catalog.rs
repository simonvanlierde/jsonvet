//! Schema downloads: SchemaStore by file name with `--schema-catalog`, and a document's own
//! `$schema` URL under a `remote-schemas` prefix of the user's own config file. Repository
//! settings never enable either (ADR 0023).

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::Value;

use crate::glob::normalize;
use crate::read::read_small;
use crate::schema::{
    Schema,
    select::{DownloadSource, Loaded, Parsed, Schemas, names_local, parse_declared},
};
use crate::settings::Settings;
use crate::{messages, output};

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
pub(crate) const WEEK: u64 = 7 * 24 * 60 * 60;
const CATALOG_BYTES: u64 = 4 << 20;
const SCHEMA_BYTES: u64 = 8 << 20;
const MAX_ENTRIES: usize = 10_000;
const MAX_PATTERNS: usize = 100_000;
/// Remote schema downloads per CLI run or language server session. A repository picks the paths
/// and queries under a prefix, so without a cap it picks the number of downloads.
pub(crate) const MAX_REMOTE_DOWNLOADS: usize = 32;
/// Past four staleness windows, as a stale copy is a fallback the same run may still need.
const PRUNE_AGE: u64 = 4 * WEEK;
static TEMP: AtomicU64 = AtomicU64::new(0);

/// The catalog's schema URLs and one glob set over all their `fileMatch` patterns, built once per
/// load.
#[derive(Debug)]
struct Entries {
    urls: Vec<String>,
    /// For each glob in `set`, the index in `urls` of the entry it came from.
    owner: Vec<usize>,
    set: GlobSet,
}

impl Entries {
    /// The URL of the first entry in catalog order with a pattern that matches `name`.
    fn find(&self, name: &str) -> Option<&str> {
        let first = self
            .set
            .matches(normalize(name))
            .into_iter()
            .map(|glob| self.owner[glob])
            .min()?;
        Some(&self.urls[first])
    }
}

/// A `fileMatch` pattern as minimatch reads it, for `globset`. Without a `/` it matches the file
/// name at any depth. A `**` that is not a whole path component is a plain `*`, which `globset`
/// would refuse.
fn minimatch(pattern: &str) -> String {
    let bytes = pattern.as_bytes();
    let mut out = String::with_capacity(pattern.len() + 3);
    if !pattern.contains('/') {
        out.push_str("**/");
    }
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            let end = i + bytes[i..].iter().take_while(|&&b| b == b'*').count();
            let whole =
                (i == 0 || bytes[i - 1] == b'/') && (end == bytes.len() || bytes[end] == b'/');
            out.push_str(if end - i >= 2 && whole { "**" } else { "*" });
            i = end;
        } else {
            let next = pattern[i..].find('*').map_or(pattern.len(), |n| i + n);
            out.push_str(&pattern[i..next]);
            i = next;
        }
    }
    out
}

/// A message for standard error and the reports, with its stderr label: `note` or `warning`.
pub(crate) type Note = (&'static str, String);

#[derive(Default)]
pub(crate) struct Catalog {
    cache: OnceCell<Result<PathBuf, String>>,
    /// Whether SchemaStore matches by file name, with `--schema-catalog`.
    index: bool,
    /// The `remote-schemas` prefixes, as [`remote_prefix`] gives them, and their cache.
    remote: Vec<RemotePrefix>,
    remote_cache: OnceCell<Result<PathBuf, String>>,
    entries: Option<Entries>,
    notes: Vec<Note>,
    /// Each source reports the first file that matched an unusable URL.
    unusable: HashSet<(&'static str, String)>,
    /// SchemaStore shares one network failure across its index and schema hosts.
    store_down: RefCell<Option<String>>,
    remote_down: FailedOrigins,
    /// Remote schemas requested this run, up to [`MAX_REMOTE_DOWNLOADS`].
    remote_downloads: usize,
}

/// Only network failures are remembered across downloads. A status or policy error is specific
/// to the requested URL.
#[derive(Debug)]
struct Failed {
    message: String,
    network: bool,
}

impl Failed {
    fn network(message: &(impl ToString + ?Sized)) -> Self {
        Self {
            message: message.to_string(),
            network: true,
        }
    }

    fn skipped(message: &str) -> Self {
        Self::network(&messages::fill("catalog.skipped", &[("error", &message)]))
    }

    fn other(message: &(impl ToString + ?Sized)) -> Self {
        Self {
            message: message.to_string(),
            network: false,
        }
    }
}

pub(crate) enum CachedMatch {
    NoMatch,
    Blocked,
    Url(String),
}

impl Catalog {
    /// `chunk` with a downloaded schema for each readable file that has no schema yet: the one
    /// its `$schema` URL names under a `remote-schemas` prefix, else, with the catalog on and no
    /// local `$schema`, the catalog's. Each comes with the parse selection made of its file,
    /// which the check of a file left without a schema reuses.
    pub(crate) fn select<'t>(
        &mut self,
        chunk: &[crate::schema::select::Job],
        texts: &'t [(Result<String, String>, bool)],
        shown: &impl Fn(&std::ffi::OsStr) -> std::ffi::OsString,
        schemas: &Schemas,
    ) -> Result<Vec<(crate::schema::select::Job, Option<Parsed<'t>>)>, String> {
        let mut selected: Vec<_> = chunk.iter().map(|job| (job.clone(), None)).collect();
        for ((((settings, schema), file), parsed), (text, _)) in selected.iter_mut().zip(texts) {
            if schema.is_none()
                && let Ok(text) = text
            {
                let name = shown(file).to_string_lossy().into_owned();
                *parsed = parse_declared(&name, text, settings, !self.remote.is_empty());
                let remote = (parsed.as_ref())
                    .and_then(|(_, own)| own.url.clone())
                    .filter(|url| remote_allowed(&self.remote, url).is_ok());
                let found = if let Some(url) = remote {
                    let loaded = self.remote_schema(&url, schemas);
                    Some((url, loaded, "remote.unusable"))
                } else if self.index && !names_local(text, parsed.as_ref()) {
                    // A catalog index that cannot be loaded stops the run.
                    let found = self
                        .schema(&name, schemas)
                        .map_err(|error| output::printable(&error))?;
                    found.map(|(url, loaded)| (url, loaded, "catalog.unusable"))
                } else {
                    None
                };
                // A schema past the run's pattern limit stops the run, as with any other schema.
                schemas.over().map_err(|error| output::printable(&error))?;
                *schema = match found {
                    Some((url, Err(error), id)) => {
                        // One note for each unusable schema, naming the first file it matched.
                        if self.unusable.insert((id, url.clone())) {
                            self.notes.push((
                                "note",
                                messages::fill(
                                    id,
                                    &[
                                        ("file", &name),
                                        ("url", &shown_url(&url)),
                                        ("error", &error),
                                    ],
                                ),
                            ));
                        }
                        None
                    }
                    found => found.and_then(|(_, loaded, _)| loaded.ok()),
                };
                if schema.is_some() {
                    // A schema check parses the file its own way, so this parse is of no use.
                    *parsed = None;
                }
            }
        }
        Ok(selected)
    }

    /// The schema at `url`, cached or downloaded, under the `remote-schemas` prefixes.
    fn remote_schema(&mut self, url: &str, schemas: &Schemas) -> Loaded {
        let allow = |url: &str| remote_allowed(&self.remote, url);
        allow(url)?;
        schemas.get_download(DownloadSource::Remote, url, |admit| {
            resource(
                cache_dir(&self.remote_cache, "remote")?,
                url,
                SCHEMA_BYTES,
                &allow,
                |url, max| {
                    // A request to an origin that already failed is skipped, not sent.
                    if !self.remote_down.skips(url) {
                        if self.remote_downloads == MAX_REMOTE_DOWNLOADS {
                            return Err(Failed::other(&remote_limit()));
                        }
                        self.remote_downloads += 1;
                    }
                    self.remote_down.fetch(url, max, &allow)
                },
                |text| compile_remote(url, text, admit),
                &mut self.notes,
            )
        })
    }

    pub(crate) fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    /// Downloads by file name if `index`, and of `$schema` URLs under the `remote` prefixes.
    pub(crate) fn new(index: bool, remote: Vec<RemotePrefix>) -> Self {
        Self {
            index,
            remote,
            ..Self::default()
        }
    }

    /// Match against the same index as a check, but only when it needs no refresh.
    pub(crate) fn cached_match(&self, name: &str) -> Option<CachedMatch> {
        let cache = cache_dir(&self.cache, "schemastore").ok()?;
        let (body, time) = cached(cache, CATALOG, CATALOG_BYTES).ok()??;
        if !fresh(time, now()) {
            return None;
        }
        let entries = entries(&body).ok()?;
        Some(match entries.find(name) {
            None => CachedMatch::NoMatch,
            Some(url) if allowed(url).is_ok() => CachedMatch::Url(url.to_owned()),
            Some(_) => CachedMatch::Blocked,
        })
    }

    /// The matched schema's URL and whether it loaded. `Err` is a failure of the catalog index.
    pub(crate) fn schema(
        &mut self,
        name: &str,
        schemas: &Schemas,
    ) -> Result<Option<(String, Loaded)>, String> {
        self.schema_with(name, schemas, &|url, max| fetch(url, max, &allowed))
    }

    fn schema_with(
        &mut self,
        name: &str,
        schemas: &Schemas,
        fetch: &impl Fn(&str, u64) -> Result<String, Failed>,
    ) -> Result<Option<(String, Loaded)>, String> {
        let fetch = &guarded(&self.store_down, fetch);
        if self.entries.is_none() {
            self.entries = Some(resource(
                cache_dir(&self.cache, "schemastore")?,
                CATALOG,
                CATALOG_BYTES,
                &allowed,
                fetch,
                entries,
                &mut self.notes,
            )?);
        }
        // Matching is local: neither the project path nor document text becomes a URL.
        let Some(url) = self.entries.as_ref().and_then(|entries| entries.find(name)) else {
            return Ok(None);
        };
        if let Err(error) = allowed(url) {
            return Ok(Some((url.to_owned(), Err(error))));
        }
        let loaded = schemas.get_download(DownloadSource::Catalog, url, |admit| {
            resource(
                cache_dir(&self.cache, "schemastore")?,
                url,
                SCHEMA_BYTES,
                &allowed,
                fetch,
                |text| {
                    let shown = shown_url(url);
                    Schema::load_text(Path::new(&shown), text, &Settings::default(), false, admit)
                },
                &mut self.notes,
            )
        });
        Ok(Some((url.to_owned(), loaded)))
    }
}

/// After the first SchemaStore network failure, skip further catalog downloads this run.
fn guarded<'a>(
    down: &'a RefCell<Option<String>>,
    fetch: &'a impl Fn(&str, u64) -> Result<String, Failed>,
) -> impl Fn(&str, u64) -> Result<String, Failed> + 'a {
    move |url: &str, max: u64| {
        if let Some(message) = down.borrow().as_deref() {
            return Err(Failed::skipped(message));
        }
        fetch(url, max).inspect_err(|failed| {
            if failed.network {
                down.replace(Some(failed.message.clone()));
            }
        })
    }
}

fn cache_dir<'a>(
    dir: &'a OnceCell<Result<PathBuf, String>>,
    name: &str,
) -> Result<&'a Path, String> {
    dir.get_or_init(|| cache_base().map(|base| base.join(name)))
        .as_deref()
        .map_err(Clone::clone)
}

/// The `jsonvet` folder in the user's cache directory.
fn cache_base() -> Result<PathBuf, String> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            if cfg!(target_os = "windows") {
                std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
            } else {
                std::env::var_os("HOME").map(|home| {
                    PathBuf::from(home).join(if cfg!(target_os = "macos") {
                        "Library/Caches"
                    } else {
                        ".cache"
                    })
                })
            }
        })
        .filter(|path| path.is_absolute())
        .map(|base| base.join("jsonvet"))
        .ok_or_else(|| messages::text("catalog.no-cache").to_owned())
}

#[derive(Clone, Debug)]
pub(crate) struct RemotePrefix {
    key: String,
    /// URI parsing gives a bare host a root path. Only an explicit trailing slash allows descendants.
    descendants: bool,
}

/// An HTTPS URL with no user, query, fragment or dot segment. The host is lowercased.
pub(crate) fn remote_prefix(text: &str) -> Option<RemotePrefix> {
    let uri = text.parse::<ureq::http::Uri>().ok()?;
    if uri.query().is_some() || text.contains('#') {
        return None;
    }
    Some(RemotePrefix {
        key: remote_key(&uri)?,
        descendants: text.ends_with('/'),
    })
}

/// `uri` as `host/path?query` if it is HTTPS with a plain path, else `None`. A dot segment, also
/// percent-encoded, could climb out of a prefix once the server resolves it, so it never matches.
fn remote_key(uri: &ureq::http::Uri) -> Option<String> {
    let authority = uri.authority()?;
    let path = uri.path();
    // Fold dot and `;` escapes for the segment check only. Prefix matching uses the original
    // path. Some servers drop a `;` path parameter (`..;`) or decode twice (`%252e`).
    let segments = path
        .to_ascii_lowercase()
        .replace("%2e", ".")
        .replace("%3b", ";");
    let plain = !authority.as_str().contains('@')
        && !segments.contains('\\')
        && !["%2f", "%5c", "%25", "%00"]
            .iter()
            .any(|escape| segments.contains(escape))
        && segments
            .split('/')
            .all(|part| !matches!(part.split(';').next(), Some("." | "..")));
    (uri.scheme_str() == Some("https") && plain).then(|| {
        let query = uri
            .query()
            .map_or(String::new(), |query| format!("?{query}"));
        // 443 is the HTTPS default, so `example.com:443` and `example.com` are one origin.
        let port = authority
            .port_u16()
            .filter(|&port| port != 443)
            .map_or(String::new(), |port| format!(":{port}"));
        format!(
            "{}{port}{path}{query}",
            authority.host().to_ascii_lowercase()
        )
    })
}

/// Whether `url` is under one of the `remote-schemas` `prefixes`: one that ends in `/` takes
/// every URL below it, any other only itself.
pub(crate) fn remote_allowed(prefixes: &[RemotePrefix], url: &str) -> Result<(), String> {
    let key = url
        .parse::<ureq::http::Uri>()
        .ok()
        .and_then(|uri| remote_key(&uri));
    if key.is_some_and(|key| {
        prefixes.iter().any(|prefix| {
            if prefix.descendants {
                key.starts_with(&prefix.key)
            } else {
                key == prefix.key
            }
        })
    }) {
        Ok(())
    } else {
        Err(messages::fill("remote.origin", &[("url", &shown_url(url))]))
    }
}

/// The cached copy of the schema at `url` under the `remote-schemas` `prefixes`, without a
/// download, and whether it is fresh: what the language server uses while [`download`] runs.
pub(crate) fn cached_remote(
    prefixes: &[RemotePrefix],
    url: &str,
    schemas: &Schemas,
) -> Option<(Loaded, bool)> {
    remote_allowed(prefixes, url).ok()?;
    let (body, time) = cached(&cache_base().ok()?.join("remote"), url, SCHEMA_BYTES).ok()??;
    let loaded = schemas.get_download(DownloadSource::Remote, url, |admit| {
        compile_remote(url, &body, admit)
    });
    Some((loaded, fresh(time, now())))
}

/// Download the schema at `url` under the `remote-schemas` `prefixes` into the cache, if it can
/// be used. This waits on the network, so the language server runs it on a thread of its own.
pub(crate) fn download(prefixes: &[RemotePrefix], url: &str) -> Result<(), String> {
    let allow = |url: &str| remote_allowed(prefixes, url);
    allow(url)?;
    let cache = cache_base()?.join("remote");
    let body = fetch(url, SCHEMA_BYTES, &allow).map_err(|failed| failed.message)?;
    compile_remote(url, &body, |_| Ok(()))?;
    save(&cache, url, &body)
}

/// A document selects the response, just as it selects a local `$schema`. Do not quote it.
fn compile_remote(
    url: &str,
    body: &str,
    admit: impl FnOnce(usize) -> Result<(), String>,
) -> Result<Schema, String> {
    let shown = shown_url(url);
    Schema::load_text(Path::new(&shown), body, &Settings::default(), true, admit)
}

/// `url` as messages and reports show it: without user info, query or fragment, which can hold
/// a token.
pub(crate) fn shown_url(url: &str) -> String {
    // User info first: in a URL that does not parse, it can hold a `?` or `#` of its own.
    let start = url
        .find("//")
        .filter(|&at| at == 0 || url[..at].ends_with(':'))
        .map_or(0, |at| at + 2);
    let end = url[start..].find('/').map_or(url.len(), |at| start + at);
    let host = url[start..end]
        .rfind('@')
        .filter(|_| start > 0)
        .map_or(start, |at| start + at + 1);
    let rest = &url[host..];
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    format!("{}{rest}", &url[..start])
}

pub(crate) fn remote_limit() -> String {
    messages::fill("remote.limit", &[("max", &MAX_REMOTE_DOWNLOADS)])
}

fn entries(text: &str) -> Result<Entries, String> {
    let invalid = || messages::text("catalog.invalid").to_owned();
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let schemas = value
        .get("schemas")
        .and_then(Value::as_array)
        .filter(|entries| entries.len() <= MAX_ENTRIES)
        .ok_or_else(invalid)?;
    let mut count = 0;
    let (mut urls, mut owner) = (Vec::new(), Vec::new());
    let mut set = GlobSetBuilder::new();
    for entry in schemas {
        let url = entry
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?;
        let globs = match entry.get("fileMatch") {
            None => &[][..],
            Some(Value::Array(values)) => values.as_slice(),
            _ => return Err(invalid()),
        };
        count += globs.len();
        if count > MAX_PATTERNS {
            return Err(invalid());
        }
        for glob in globs {
            let glob = glob
                .as_str()
                .filter(|glob| glob.len() <= 1024)
                .ok_or_else(invalid)?;
            // Normalized as the paths are, so `./a.json` and `a//b.json` still match; an empty
            // pattern matches nothing, as in minimatch, rather than every path.
            if glob.is_empty() {
                continue;
            }
            let glob = normalize(glob);
            // NOTE: a pattern globset cannot compile matches nothing, as an unusable entry
            // would otherwise stop every catalog run. `?` and classes match one byte, not one
            // character, as in `glob.rs`.
            if let Ok(glob) = GlobBuilder::new(&minimatch(&glob))
                .literal_separator(true)
                .build()
            {
                set.add(glob);
                owner.push(urls.len());
            }
        }
        urls.push(url.to_owned());
    }
    let set = set.build().map_err(|error| error.to_string())?;
    Ok(Entries { urls, owner, set })
}

/// Only fixed SchemaStore origins are allowed, including every redirect destination.
fn allowed(url: &str) -> Result<(), String> {
    let uri = url.parse::<ureq::http::Uri>().ok();
    let allowed = uri.as_ref().is_some_and(|uri| {
        uri.scheme_str() == Some("https")
            && uri.authority().is_some_and(|authority| {
                matches!(
                    authority.as_str(),
                    "www.schemastore.org" | "json.schemastore.org" | "schemastore.org"
                )
            })
    });
    if allowed {
        Ok(())
    } else {
        Err(messages::fill(
            "catalog.origin",
            &[("url", &shown_url(url))],
        ))
    }
}

/// Classify transport errors so another request to an unavailable origin can skip the wait.
fn failed(error: &ureq::Error) -> Failed {
    use ureq::Error;
    match error {
        Error::Timeout(_) | Error::HostNotFound | Error::ConnectionFailed => Failed::network(error),
        Error::Io(io) if io.kind() != std::io::ErrorKind::InvalidData => Failed::network(error),
        // The reader stops at the limit and fails there; `resource` also checks what any fetcher returns.
        Error::BodyExceedsLimit(_) => Failed::other(messages::text("catalog.too-large")),
        _ => Failed::other(error),
    }
}

/// The body at `url`, at most `max` bytes, with `allowed` checking it and every redirect.
fn fetch(
    url: &str,
    max: u64,
    allowed: &dyn Fn(&str) -> Result<(), String>,
) -> Result<String, Failed> {
    FailedOrigins::default().fetch(url, max, allowed)
}

/// Document-declared downloads share timeouts only within one HTTPS origin, including when a
/// redirect leads to a different host or port.
#[derive(Default)]
struct FailedOrigins(HashMap<(String, u16), String>);

fn origin(uri: &ureq::http::Uri) -> Option<(String, u16)> {
    Some((
        uri.host()?.to_ascii_lowercase(),
        uri.port_u16().unwrap_or(443),
    ))
}

impl FailedOrigins {
    /// Whether a request for `url` would be skipped, as its origin already failed.
    fn skips(&self, url: &str) -> bool {
        url.parse()
            .ok()
            .and_then(|uri| origin(&uri))
            .is_some_and(|origin| self.0.contains_key(&origin))
    }

    fn request<T>(
        &mut self,
        uri: &ureq::http::Uri,
        send: impl FnOnce() -> Result<T, Failed>,
    ) -> Result<T, Failed> {
        let origin =
            origin(uri).ok_or_else(|| Failed::other(messages::text("catalog.redirect")))?;
        if let Some(message) = self.0.get(&origin) {
            return Err(Failed::skipped(message));
        }
        send().inspect_err(|error| {
            if error.network {
                self.0.insert(origin, error.message.clone());
            }
        })
    }

    fn fetch(
        &mut self,
        url: &str,
        max: u64,
        allowed: &dyn Fn(&str) -> Result<(), String>,
    ) -> Result<String, Failed> {
        let start = std::time::Instant::now();
        let mut url = url.to_owned();
        for _ in 0..=3 {
            allowed(&url).map_err(|error| Failed::other(&error))?;
            let uri = url.parse().map_err(|error| Failed::other(&error))?;
            let remaining = Duration::from_secs(30)
                .checked_sub(start.elapsed())
                .ok_or_else(|| Failed::network(messages::text("catalog.timeout")))?;
            match self.request(&uri, || request(&uri, max, remaining))? {
                Body::Schema(body) => return Ok(body),
                Body::Redirect(location) => url = location,
            }
        }
        Err(Failed::other(messages::text("catalog.redirect")))
    }
}

enum Body {
    Schema(String),
    Redirect(String),
}

fn request(uri: &ureq::http::Uri, max: u64, remaining: Duration) -> Result<Body, Failed> {
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(remaining))
        .build()
        .new_agent();
    let mut response = agent.get(uri).call().map_err(|error| failed(&error))?;
    if response.status().is_redirection() {
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| Failed::other(messages::text("catalog.redirect")))?;
        let url = if location.starts_with('/') && !location.starts_with("//") {
            format!(
                "https://{}{location}",
                uri.authority()
                    .map_or("", ureq::http::uri::Authority::as_str)
            )
        } else if location.starts_with("//")
            || location
                .parse::<ureq::http::Uri>()
                .is_ok_and(|uri| uri.scheme().is_some())
        {
            location.to_owned()
        } else {
            // A path-relative reference would name the server's string as if it were a URL.
            return Err(Failed::other(messages::text("catalog.redirect")));
        };
        return Ok(Body::Redirect(url));
    }
    response
        .body_mut()
        .with_config()
        .limit(max)
        .read_to_string()
        .map(Body::Schema)
        .map_err(|error| failed(&error))
}

fn cache_path(cache: &Path, url: &str) -> PathBuf {
    let hash = crate::gitlab::fnv(crate::gitlab::FNV_OFFSET, url.as_bytes());
    cache.join(format!("{hash:032x}.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cached(cache: &Path, url: &str, max: u64) -> Result<Option<(String, u64)>, String> {
    if std::fs::symlink_metadata(cache).is_ok_and(|metadata| metadata.is_symlink()) {
        return Ok(None);
    }
    let path = cache_path(cache, url);
    if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| !metadata.is_symlink()) {
        return Ok(None);
    }
    // JSON string escaping can expand the body sixfold. read_small also refuses non-files.
    let text = read_small(&path, max * 6 + 4096).map_err(|error| error.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let body = value
        .get("body")
        .and_then(Value::as_str)
        .filter(|body| body.len() as u64 <= max);
    let time = value.get("fetched").and_then(Value::as_u64);
    if value.get("url").and_then(Value::as_str) != Some(url) {
        return Ok(None);
    }
    Ok(body.zip(time).map(|(body, time)| (body.to_owned(), time)))
}

fn save(cache: &Path, url: &str, body: &str) -> Result<(), String> {
    std::fs::create_dir_all(cache).map_err(|error| error.to_string())?;
    if std::fs::symlink_metadata(cache).is_ok_and(|metadata| metadata.is_symlink()) {
        return Err(messages::text("catalog.cache-link").to_owned());
    }
    let path = cache_path(cache, url);
    let temp = cache.join(format!(
        ".{}-{}",
        std::process::id(),
        TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        let envelope = serde_json::json!({"url": url, "fetched": now(), "body": body});
        file.write_all(envelope.to_string().as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, &path)
    })();
    let _ = std::fs::remove_file(&temp);
    result.map_err(|error: std::io::Error| error.to_string())?;
    prune(cache, SystemTime::now());
    Ok(())
}

/// Delete cache entries not written for [`PRUNE_AGE`], so URLs a run no longer needs, such as
/// query variants, do not pile up. Errors only leave an entry behind.
fn prune(cache: &Path, now: SystemTime) {
    let Ok(dir) = std::fs::read_dir(cache) else {
        return;
    };
    let old = now - Duration::from_secs(PRUNE_AGE);
    let abandoned = now - Duration::from_secs(60 * 60);
    for entry in dir.flatten() {
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let cutoff = if name
            .strip_suffix(".json")
            .is_some_and(|hash| hash.len() == 32 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            old
        } else if name
            .strip_prefix('.')
            .and_then(|temp| temp.split_once('-'))
            .is_some_and(|(pid, n)| digits(pid) && digits(n))
        {
            // A temporary file a crashed write left behind. A write takes seconds, not an hour.
            abandoned
        } else {
            continue;
        };
        // `DirEntry::metadata` does not follow a symbolic link.
        if entry.metadata().is_ok_and(|metadata| {
            metadata.is_file() && metadata.modified().is_ok_and(|time| time < cutoff)
        }) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn fresh(time: u64, now: u64) -> bool {
    now.checked_sub(time).is_some_and(|age| age < WEEK)
}

fn resource<T>(
    cache: &Path,
    url: &str,
    max: u64,
    allowed: &dyn Fn(&str) -> Result<(), String>,
    fetch: impl FnOnce(&str, u64) -> Result<String, Failed>,
    parse: impl Fn(&str) -> Result<T, String>,
    notes: &mut Vec<Note>,
) -> Result<T, String> {
    allowed(url)?;
    let shown = shown_url(url);
    let old = cached(cache, url, max).ok().flatten();
    if let Some((body, time)) = &old
        && fresh(*time, now())
    {
        // The copy was checked before it was saved, so a fresh one that fails now fails on this
        // run's limits, and a download would bring the same body.
        return parse(body).map_err(|error| {
            messages::fill(
                "catalog.cache-unusable",
                &[("url", &shown), ("error", &error)],
            )
        });
    }
    let fetched = fetch(url, max)
        .map_err(|failed| failed.message)
        .and_then(|body| {
            if body.len() as u64 > max {
                return Err(messages::text("catalog.too-large").to_owned());
            }
            parse(&body).map(|parsed| (parsed, body))
        });
    match fetched {
        Ok((parsed, body)) => {
            // A cache that cannot be written only costs the next run a download.
            if let Err(error) = save(cache, url, &body) {
                notes.push((
                    "warning",
                    messages::fill("catalog.cache-write", &[("url", &shown), ("error", &error)]),
                ));
            }
            Ok(parsed)
        }
        Err(error) => {
            if let Some(parsed) = old.and_then(|(body, _)| parse(&body).ok()) {
                // A copy in use as a fallback is not pruned: only a write moves its time.
                let _ = std::fs::File::options()
                    .write(true)
                    .open(cache_path(cache, url))
                    .and_then(|file| file.set_modified(SystemTime::now()));
                notes.push((
                    "warning",
                    messages::fill("catalog.stale", &[("url", &shown), ("error", &error)]),
                ));
                return Ok(parsed);
            }
            Err(messages::fill(
                "catalog.fetch",
                &[("url", &shown), ("error", &error)],
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, reason = "test setup must fail loudly")]
    use super::*;

    #[test]
    fn catalog_cache_expires_at_one_week_and_rejects_future_timestamps() {
        let now = 2 * WEEK;
        for (fetched, expected) in [
            (now, true),
            (WEEK + 1, true),
            (WEEK, false),
            (now + 1, false),
        ] {
            assert_eq!(fresh(fetched, now), expected, "{fetched}");
        }
    }

    fn resource<T>(
        cache: &Path,
        url: &str,
        max: u64,
        fetch: &impl Fn(&str, u64) -> Result<String, Failed>,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<T, String> {
        super::resource(cache, url, max, &allowed, fetch, parse, &mut Vec::new())
    }

    fn folder() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "jsonvet-catalog-{}-{}",
            std::process::id(),
            TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("temporary cache");
        path
    }

    #[test]
    fn a_cache_file_name_stays_the_same_across_releases() {
        assert_eq!(
            cache_path(Path::new("c"), CATALOG),
            Path::new("c").join("109678978935f5e1df8afed88f1d2f75.json")
        );
    }

    fn expire(cache: &Path, url: &str) {
        let path = cache_path(cache, url);
        let mut value: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("cache"))
                .expect("envelope");
        value["fetched"] = Value::from(now() - WEEK);
        std::fs::write(path, value.to_string()).expect("expire");
    }

    fn offline(_: &str, _: u64) -> Result<String, Failed> {
        Err(Failed::network("offline"))
    }

    #[test]
    fn a_fresh_cached_copy_that_cannot_be_used_is_not_downloaded_again() {
        let cache = folder();
        let url = "https://www.schemastore.org/x.json";
        save(&cache, url, "{}").expect("seed cache");
        let calls = AtomicU64::new(0);
        let fetch = |_: &str, _: u64| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok("{}".to_owned())
        };
        let error = resource(&cache, url, SCHEMA_BYTES, &fetch, |_| {
            Err::<(), _>("too many patterns".to_owned())
        })
        .expect_err("unusable cached copy");
        assert_eq!(
            error,
            format!("the cached copy of {url} cannot be used: too many patterns")
        );
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn after_a_network_failure_stale_copies_are_used_without_waiting() {
        let cache = folder();
        let schema = "https://json.schemastore.org/x.json";
        let catalog = serde_json::json!({"schemas": [{"url": schema, "fileMatch": ["x.json"]}]});
        save(&cache, CATALOG, &catalog.to_string()).expect("cached catalog");
        save(&cache, schema, "{}").expect("cached schema");
        expire(&cache, CATALOG);
        expire(&cache, schema);
        let calls = AtomicU64::new(0);
        let timeout = |_: &str, _: u64| {
            calls.fetch_add(1, Ordering::Relaxed);
            Err(Failed::network("timed out"))
        };
        let mut catalog = Catalog {
            cache: OnceCell::from(Ok(cache.clone())),
            ..Catalog::default()
        };
        let found = catalog
            .schema_with("x.json", &Schemas::default(), &timeout)
            .expect("stale schema");
        assert!(found.is_some_and(|(_, loaded)| loaded.is_ok()));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        let notes = catalog.take_notes();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes.iter().all(|note| note.1.contains("timed out")));
        assert!(
            notes[1]
                .1
                .contains("not tried after an earlier download failed"),
            "{notes:?}"
        );
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn an_error_about_one_url_does_not_stop_other_downloads() {
        let cache = folder();
        let schema = "https://json.schemastore.org/x.json";
        let catalog = serde_json::json!({"schemas": [{"url": schema, "fileMatch": ["x.json"]}]});
        save(&cache, CATALOG, &catalog.to_string()).expect("cached catalog");
        expire(&cache, CATALOG);
        let calls = AtomicU64::new(0);
        let fetch = |url: &str, _: u64| {
            calls.fetch_add(1, Ordering::Relaxed);
            if url == CATALOG {
                Err(Failed::other("404"))
            } else {
                Ok("{}".to_owned())
            }
        };
        let mut catalog = Catalog {
            cache: OnceCell::from(Ok(cache.clone())),
            ..Catalog::default()
        };
        let found = catalog
            .schema_with("x.json", &Schemas::default(), &fetch)
            .expect("fresh schema");
        assert!(found.is_some_and(|(_, loaded)| loaded.is_ok()));
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn an_unusable_schema_names_the_same_ref_on_every_run() {
        let schema = "https://json.schemastore.org/x.json";
        let refs: Vec<String> = ('a'..='h')
            .map(|c| format!(r#""{c}":{{"$ref":"https://x.test/{c}.json"}}"#))
            .collect();
        let body = format!(r#"{{"properties":{{{}}}}}"#, refs.join(","));
        let fetch = |url: &str, _: u64| {
            Ok(if url == CATALOG {
                serde_json::json!({"schemas": [{"url": schema, "fileMatch": ["x.json"]}]})
                    .to_string()
            } else {
                body.clone()
            })
        };
        let errors: std::collections::BTreeSet<String> = (0..30)
            .map(|_| {
                let cache = folder();
                let mut catalog = Catalog {
                    cache: OnceCell::from(Ok(cache.clone())),
                    ..Catalog::default()
                };
                let error = catalog
                    .schema_with("x.json", &Schemas::default(), &fetch)
                    .expect("index")
                    .expect("matched")
                    .1
                    .err()
                    .expect("unusable schema");
                let _ = std::fs::remove_dir_all(cache);
                error
            })
            .collect();
        assert_eq!(errors.len(), 1, "{errors:#?}");
    }

    #[test]
    fn catalog_is_an_explicit_checking_option() {
        assert!(crate::args::parse(["fmt", "--schema-catalog", "x.json"].map(Into::into)).is_err());
    }

    #[test]
    fn entries_without_file_matches_are_accepted_and_ignored() {
        let mut catalog = Catalog {
            entries: Some(
                entries(r#"{"schemas":[{"url":"https://www.schemastore.org/unmatched.json"}]}"#)
                    .expect("catalog entry without fileMatch"),
            ),
            ..Catalog::default()
        };
        assert!(
            catalog
                .schema_with("unmatched.json", &Schemas::default(), &offline)
                .expect("entry without fileMatch selects no schema")
                .is_none()
        );
    }

    #[test]
    fn stale_cache_warnings_are_returned_once() {
        let cache = folder();
        save(&cache, CATALOG, r#"{"schemas":[]}"#).expect("cached catalog");
        expire(&cache, CATALOG);
        let mut catalog = Catalog {
            cache: OnceCell::from(Ok(cache.clone())),
            ..Catalog::default()
        };
        assert!(
            catalog
                .schema_with("unmatched.json", &Schemas::default(), &offline)
                .expect("stale catalog")
                .is_none()
        );
        let notes = catalog.take_notes();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].0, "warning");
        assert!(notes[0].1.contains("using stale cached"));
        assert!(notes[0].1.contains(CATALOG));
        assert!(notes[0].1.contains("offline"));
        assert_eq!(catalog.take_notes(), Vec::<super::Note>::new());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn pattern_limit_counts_every_catalog_entry() {
        let mut catalog = serde_json::json!({"schemas": [
            {"url": CATALOG, "fileMatch": vec!["*.json"; MAX_PATTERNS / 2]},
            {"url": CATALOG, "fileMatch": vec!["*.json"; MAX_PATTERNS / 2]}
        ]});
        assert!(entries(&catalog.to_string()).is_ok());
        catalog["schemas"][1]["fileMatch"]
            .as_array_mut()
            .expect("patterns")
            .push(Value::from("*.json"));
        assert!(entries(&catalog.to_string()).is_err());
    }

    #[test]
    fn cached_downloads_stay_fresh_for_seven_days() {
        let cache = folder();
        for (age, downloads) in [(6 * 86_400, 0), (604_799, 0), (604_800, 1), (8 * 86_400, 1)] {
            let mut observed = false;
            for _ in 0..8 {
                let before = now();
                let calls = AtomicU64::new(0);
                let envelope = serde_json::json!({
                    "url": CATALOG, "fetched": before - age, "body": r#"{"schemas":[]}"#
                });
                std::fs::write(cache_path(&cache, CATALOG), envelope.to_string()).expect("cache");
                resource(
                    &cache,
                    CATALOG,
                    CATALOG_BYTES,
                    &|_, _| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        Ok(r#"{"schemas":[]}"#.to_owned())
                    },
                    entries,
                )
                .expect("usable catalog");
                // Observe exact expiry only when setup and reading share one clock second.
                if now() == before {
                    assert_eq!(calls.load(Ordering::Relaxed), downloads, "cache age {age}");
                    observed = true;
                    break;
                }
            }
            assert!(observed, "clock did not settle for the expiry check");
        }
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn escaped_cache_envelopes_preserve_the_download_size_limit() {
        let cache = folder();
        let body = serde_json::json!({"description": "\"".repeat(8_192)}).to_string();
        save(&cache, CATALOG, &body).expect("escaped cached body");
        let (restored, _) = cached(&cache, CATALOG, body.len() as u64)
            .expect("cache envelope allowance")
            .expect("cached body");
        assert_eq!(restored, body);
        let oversized_envelope = serde_json::json!({
            "url": CATALOG, "fetched": now(), "body": "{}", "padding": " ".repeat(20_000)
        });
        std::fs::write(cache_path(&cache, CATALOG), oversized_envelope.to_string())
            .expect("oversized cache envelope");
        assert!(cached(&cache, CATALOG, 16).is_err());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_download_that_cannot_be_cached_is_still_used() {
        // A regular file where the cache directory goes, so every cache write fails.
        let blocked = folder().join("file");
        std::fs::write(&blocked, "").expect("blocking file");
        let mut notes = Vec::new();
        let schemas = super::resource(
            &blocked,
            CATALOG,
            CATALOG_BYTES,
            &allowed,
            |_, _| Ok(r#"{"schemas":[]}"#.to_owned()),
            entries,
            &mut notes,
        )
        .expect("downloaded catalog");
        assert!(schemas.set.is_empty());
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].0, "warning");
        assert!(notes[0].1.contains("cannot cache"), "{notes:?}");
        assert!(notes[0].1.contains(CATALOG));
        let _ = std::fs::remove_dir_all(blocked.parent().expect("cache"));
    }

    #[test]
    fn cold_warm_stale_and_uncached_failures() {
        let cache = folder();
        let calls = AtomicU64::new(0);
        let download = |_: &str, _: u64| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(r#"{"schemas":[]}"#.to_owned())
        };
        resource(&cache, CATALOG, CATALOG_BYTES, &download, entries).expect("cold");
        resource(&cache, CATALOG, CATALOG_BYTES, &download, entries).expect("warm");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        expire(&cache, CATALOG);
        resource(&cache, CATALOG, CATALOG_BYTES, &offline, entries).expect("stale offline");
        let before = std::fs::read(cache_path(&cache, CATALOG)).expect("cache");
        resource(
            &cache,
            CATALOG,
            CATALOG_BYTES,
            &|_, _| Ok("invalid".to_owned()),
            entries,
        )
        .expect("stale invalid response");
        assert_eq!(
            std::fs::read(cache_path(&cache, CATALOG)).expect("cache"),
            before
        );
        let _ = std::fs::remove_dir_all(&cache);
        assert!(
            resource(&cache, CATALOG, CATALOG_BYTES, &offline, entries)
                .unwrap_err()
                .contains("no usable cached copy")
        );
    }

    #[test]
    fn oversized_invalid_and_wrong_identity_cache_never_pass() {
        let cache = folder();
        assert!(
            resource(&cache, CATALOG, 4, &|_, _| Ok("12345".to_owned()), |s| Ok(
                s.to_owned()
            ))
            .is_err()
        );
        assert!(!cache_path(&cache, CATALOG).exists());
        save(&cache, CATALOG, "invalid").expect("invalid cache");
        assert!(resource(&cache, CATALOG, CATALOG_BYTES, &offline, entries).is_err());
        let wrong = serde_json::json!({"url":"https://www.schemastore.org/wrong", "fetched":now(), "body":r#"{"schemas":[]}"#});
        std::fs::write(cache_path(&cache, CATALOG), wrong.to_string()).expect("wrong identity");
        assert!(resource(&cache, CATALOG, CATALOG_BYTES, &offline, entries).is_err());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn only_exact_https_origins_are_usable() {
        for url in [
            CATALOG,
            "https://json.schemastore.org/package.json",
            "https://schemastore.org/a",
        ] {
            assert!(allowed(url).is_ok(), "{url}");
        }
        for url in [
            "http://www.schemastore.org/a",
            "https://www.schemastore.org.evil.test/a",
            "https://user@www.schemastore.org/a",
            "https://www.schemastore.org:443/a",
            "file:///a",
            "https://127.0.0.1/a",
            "https://github.com/a",
            "//www.schemastore.org/a",
        ] {
            assert!(allowed(url).is_err(), "{url}");
            assert!(
                !fetch(url, SCHEMA_BYTES, &allowed).expect_err(url).network,
                "{url}"
            );
        }
    }

    #[test]
    fn downloads_follow_approved_redirects_and_bound_bytes_and_hops() {
        use ureq::unversioned::transport::set_handler;

        const START: &str = "https://www.schemastore.org/redirect-start";
        const LOOP: &str = "https://www.schemastore.org/redirect-loop";
        for (url, next) in [
            (START, "https://json.schemastore.org/redirect-middle"),
            (
                "https://json.schemastore.org/redirect-middle",
                "/redirect-last",
            ),
            (
                "https://json.schemastore.org/redirect-last",
                "https://schemastore.org/redirect-result",
            ),
        ] {
            set_handler(
                url,
                302,
                &[("location", next), ("content-length", "0")],
                b"",
            );
        }
        set_handler(
            "https://schemastore.org/redirect-result",
            200,
            &[("content-length", "2")],
            b"{}",
        );
        assert_eq!(
            fetch(START, 2, &allowed).expect("three approved redirects"),
            "{}"
        );
        assert!(
            !fetch(START, 1, &allowed)
                .expect_err("over the byte limit")
                .network
        );
        let cache = folder();
        let text = |text: &str| Ok(text.to_owned());
        assert_eq!(
            resource(&cache, START, 2, &|u, m| fetch(u, m, &allowed), text)
                .expect("body at the exact limit"),
            "{}"
        );
        assert!(resource(&cache, START, 1, &|u, m| fetch(u, m, &allowed), text).is_err());
        let _ = std::fs::remove_dir_all(cache);
        set_handler(
            LOOP,
            302,
            &[("location", LOOP), ("content-length", "0")],
            b"",
        );
        assert!(
            !fetch(LOOP, 2, &allowed)
                .expect_err("too many redirects")
                .network
        );
    }

    #[test]
    fn only_errors_every_download_would_meet_stop_the_run() {
        use std::io::{Error as Io, ErrorKind};
        use ureq::Error;
        for error in [
            Error::Timeout(ureq::Timeout::Global),
            Error::HostNotFound,
            Error::ConnectionFailed,
            Error::Io(Io::from(ErrorKind::ConnectionReset)),
        ] {
            assert!(failed(&error).network, "{error}");
        }
        for error in [
            Error::StatusCode(503),
            Error::BodyExceedsLimit(1),
            Error::Io(Io::from(ErrorKind::InvalidData)),
            Error::LargeResponseHeader(1, 1),
            Error::Tls("handshake"),
        ] {
            assert!(!failed(&error).network, "{error}");
        }
        assert_eq!(
            failed(&Error::BodyExceedsLimit(1)).message,
            messages::text("catalog.too-large")
        );
    }

    #[test]
    fn a_bad_status_or_body_is_about_one_url() {
        use ureq::unversioned::transport::set_handler;

        const MISSING: &str = "https://www.schemastore.org/missing.json";
        const BINARY: &str = "https://www.schemastore.org/binary.json";
        set_handler(MISSING, 404, &[("content-length", "0")], b"");
        set_handler(BINARY, 200, &[("content-length", "2")], b"\xff\xfe");
        assert!(!fetch(MISSING, 2, &allowed).expect_err("404").network);
        assert!(!fetch(BINARY, 2, &allowed).expect_err("not UTF-8").network);
    }

    #[test]
    fn network_path_redirects_are_rejected_before_another_request() {
        use ureq::unversioned::transport::set_handler;

        const START: &str = "https://www.schemastore.org/network-path-redirect";
        set_handler(
            START,
            302,
            &[
                ("location", "//json.schemastore.org/schema"),
                ("content-length", "0"),
            ],
            b"",
        );
        let error =
            fetch(START, 2, &allowed).expect_err("a redirect must name an approved HTTPS origin");
        assert!(!error.network);
        assert!(
            error
                .message
                .contains("unsupported catalog URL //json.schemastore.org/schema")
        );
    }

    #[test]
    fn filenames_select_once_and_bad_matched_schemas_are_unusable() {
        let cache = folder();
        let mut catalog = Catalog {
            cache: OnceCell::from(Ok(cache.clone())),
            ..Catalog::default()
        };
        let calls = AtomicU64::new(0);
        let download = |url: &str, _: u64| {
            calls.fetch_add(1, Ordering::Relaxed);
            Ok(if url == CATALOG {
                r#"{"schemas":[{"url":"https://www.schemastore.org/test.json","fileMatch":["test*.json","rows.jsonl"]},{"url":"https://third-party.example/schema","fileMatch":["bad.json"]}]}"#
            } else { r#"{"type":"integer"}"# }.to_owned())
        };
        let schemas = Schemas::default();
        assert!(
            catalog
                .schema_with("some/project/test.json", &schemas, &download)
                .expect("schema")
                .is_some()
        );
        assert!(
            catalog
                .schema_with("other/rows.jsonl", &schemas, &download)
                .expect("schema")
                .is_some()
        );
        assert!(
            catalog
                .schema_with("unknown.json", &schemas, &download)
                .expect("no match")
                .is_none()
        );
        assert!(
            catalog
                .schema_with("bad.json", &schemas, &download)
                .expect("index")
                .is_some_and(|(_, loaded)| loaded.is_err())
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn local_schema_declarations_override_catalog_including_missing_paths() {
        let settings = Settings::default();
        let names_local_schema =
            |name, text| names_local(text, parse_declared(name, text, &settings, false).as_ref());
        assert!(names_local_schema(
            "package.json",
            r#"{"$schema":"missing.json"}"#
        ));
        assert!(!names_local_schema(
            "package.json",
            r#"{"$schema":"https://example.org/schema"}"#
        ));
        // Only the top-level `$schema` counts.
        assert!(!names_local_schema(
            "package.json",
            r#"{"a":{"$schema":"local.json"}}"#
        ));
        assert!(!names_local_schema(
            "rows.jsonl",
            r#"{"$schema":"local.json"}"#
        ));
    }

    #[test]
    fn directory_patterns_match_nested_and_root_paths() {
        let entries = entries(r#"{"schemas":[{"url":"https://www.schemastore.org/a","fileMatch":["**/foo.json",".vscode/settings.json"]}]}"#).expect("catalog");
        for name in ["foo.json", "a/b/foo.json", ".vscode/settings.json"] {
            assert!(entries.find(name).is_some(), "{name}");
        }
        assert!(entries.find("other/settings.json").is_none());
    }

    /// Patterns as SchemaStore writes them are read as minimatch reads them, not as check-json5
    /// 1.4 read them.
    #[test]
    fn empty_patterns_match_nothing_and_patterns_are_normalized() {
        let catalog = r#"{"schemas":[
            {"url":"https://www.schemastore.org/c","fileMatch":["","./dir//one.json"]}
        ]}"#;
        let entries = entries(catalog).expect("catalog");
        assert_eq!(
            entries.find("dir/one.json"),
            Some("https://www.schemastore.org/c")
        );
        assert_eq!(entries.find("x/other.txt"), None);
    }

    #[test]
    fn only_a_whole_component_double_star_crosses_directories() {
        for (pattern, glob) in [
            ("x.json", "**/x.json"),
            ("a/*.json", "a/*.json"),
            ("**/a.json", "**/a.json"),
            ("a/**/b.json", "a/**/b.json"),
            ("a/**", "a/**"),
            ("bucket/**.json", "bucket/*.json"),
            ("a**/b.json", "a*/b.json"),
            ("a/**b/c.json", "a/*b/c.json"),
        ] {
            assert_eq!(super::minimatch(pattern), glob, "{pattern}");
        }
    }

    #[test]
    fn file_match_patterns_follow_minimatch() {
        let catalog = r#"{"schemas":[
            {"url":"https://www.schemastore.org/a","fileMatch":["**/manifests/?/*/*.yaml","src/*.json","{x,y}.json","**/bucket/**.json","Foo.json"]},
            {"url":"https://www.schemastore.org/b","fileMatch":["*.json"]}
        ]}"#;
        let entries = entries(catalog).expect("catalog");
        let url = |name| {
            entries
                .find(name)
                .map(|url| url.rsplit('/').next().expect("url"))
        };
        assert_eq!(url("src/x.json"), Some("a"));
        // `*` stops at `/`, so a deeper file falls through to the name-only entry.
        assert_eq!(url("src/deep/z.json"), Some("b"));
        assert_eq!(url("manifests/a/b/c.yaml"), Some("a"));
        assert_eq!(url("m/manifests/a/b/c.yaml"), Some("a"));
        assert_eq!(url("manifests/a/b/c/d.yaml"), None);
        assert_eq!(url("manifests/ab/b/c.yaml"), None, "`?` is one character");
        assert_eq!(url("x.json"), Some("a"), "braces alternate");
        assert_eq!(url("y.json"), Some("a"));
        assert_eq!(
            url("bucket/two.json"),
            Some("a"),
            "`**.json` reads as `*.json`"
        );
        assert_eq!(url("Foo.json"), Some("a"));
        assert_eq!(url("foo.json"), Some("b"), "case-sensitive");
        assert_eq!(
            url("a/b/c.json"),
            Some("b"),
            "no `/` matches the name at any depth"
        );
    }

    #[test]
    fn catalog_keys_cannot_reuse_a_local_schema() {
        let schemas = Schemas::default();
        let url = "https://www.schemastore.org/test.json";
        schemas
            .get(Path::new(url), false, |admit| {
                Schema::load_text(Path::new(url), "{}", &Settings::default(), false, admit)
            })
            .expect("local key");
        let called = AtomicU64::new(0);
        schemas
            .get_download(DownloadSource::Catalog, url, |admit| {
                called.fetch_add(1, Ordering::Relaxed);
                Schema::load_text(Path::new(url), "true", &Settings::default(), false, admit)
            })
            .expect("catalog key");
        assert_eq!(called.load(Ordering::Relaxed), 1);
        schemas
            .get_download(
                DownloadSource::Catalog,
                "https://www.schemastore.org/./test.json",
                |admit| {
                    called.fetch_add(1, Ordering::Relaxed);
                    Schema::load_text(Path::new(url), "false", &Settings::default(), false, admit)
                },
            )
            .expect("distinct URL path");
        assert_eq!(called.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn concurrent_cache_writers_leave_a_complete_envelope() {
        let cache = folder();
        std::thread::scope(|scope| {
            for body in ["first", "second", "third", "fourth"] {
                let cache = &cache;
                scope.spawn(move || save(cache, CATALOG, body).expect("atomic write"));
            }
        });
        let (body, _) = cached(&cache, CATALOG, 100).expect("cache").expect("entry");
        assert!(["first", "second", "third", "fourth"].contains(&body.as_str()));
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn remote_prefixes_are_plain_https_urls() {
        for (text, prefix) in [
            ("https://Example.COM", Some("example.com/")),
            ("https://example.com/", Some("example.com/")),
            (
                "https://example.com:8443/schemas/",
                Some("example.com:8443/schemas/"),
            ),
            ("https://example.com/s.json", Some("example.com/s.json")),
            (
                "https://example.com/v1%2E0.json",
                Some("example.com/v1%2E0.json"),
            ),
            ("https://example.com/foo%2Fbar", None),
            ("https://example.com/foo%5Cbar", None),
            ("http://example.com/", None),
            ("https://user@example.com/", None),
            ("https://example.com/?v=1", None),
            ("https://example.com/#top", None),
            ("https://example.com/a/../", None),
            ("https://example.com/a/%2E%2E/", None),
            ("https://example.com:443/s/", Some("example.com/s/")),
            ("https://example.com/a%25/", None),
            ("example.com/", None),
            ("", None),
        ] {
            assert_eq!(
                remote_prefix(text).as_ref().map(|p| p.key.as_str()),
                prefix,
                "{text}"
            );
        }
    }

    #[test]
    fn only_an_explicit_trailing_slash_includes_descendants() {
        for (text, child_allowed) in [
            ("https://example.com", false),
            ("https://example.com/", true),
        ] {
            let prefixes = [remote_prefix(text).expect("prefix")];
            for root in ["https://example.com", "https://example.com/"] {
                assert!(remote_allowed(&prefixes, root).is_ok(), "{text}: {root}");
            }
            assert_eq!(
                remote_allowed(&prefixes, "https://example.com/schema.json").is_ok(),
                child_allowed,
                "{text}"
            );
        }
    }

    #[test]
    fn a_remote_url_must_sit_under_a_prefix() {
        let prefixes = [
            "https://example.com/schemas/",
            "https://other.test/one.json",
        ]
        .map(|text| remote_prefix(text).expect("prefix"));
        for (url, allowed) in [
            ("https://example.com/schemas/a.json", true),
            ("https://example.com/schemas/v1%2E0.json", true),
            ("https://example.com/schemas/foo%2fbar.json", false),
            ("https://example.com/schemas/foo%5cbar.json", false),
            ("https://EXAMPLE.com/schemas/a/b.json?v=2", true),
            ("https://other.test/one.json", true),
            ("https://other.test/one.json?v=2", false),
            ("https://other.test/one.json5", false),
            ("https://example.com/schemas", false),
            ("https://example.com/schemas-x/a.json", false),
            ("https://example.com/private.json", false),
            ("https://example.com/schemas/../private.json", false),
            ("https://example.com/schemas/%2e%2e/private.json", false),
            ("https://example.com.evil.test/schemas/a.json", false),
            ("https://example.com@evil.test/schemas/a.json", false),
            ("https://example.com:444/schemas/a.json", false),
            ("https://example.com:443/schemas/a.json", true),
            ("https://example.com/schemas/a;v=1.json", true),
            ("https://example.com/schemas/..;/private.json", false),
            ("https://example.com/schemas/.;x/a.json", false),
            ("https://example.com/schemas/%2e%2e%3b/private.json", false),
            ("https://example.com/schemas/%252e%252e/private.json", false),
            ("https://example.com/schemas/a%00.json", false),
            ("http://example.com/schemas/a.json", false),
            ("schemas/a.json", false),
        ] {
            assert_eq!(remote_allowed(&prefixes, url).is_ok(), allowed, "{url}");
        }
        assert!(remote_allowed(&[], "https://example.com/schemas/a.json").is_err());
    }

    #[test]
    fn remote_and_catalog_load_the_same_url_independently() {
        let url = "https://www.schemastore.org/test.json";
        let cache = folder();
        let remote_cache = cache.join("remote");
        save(&remote_cache, url, "true").expect("remote fixture");
        let index =
            serde_json::json!({"schemas": [{"url": url, "fileMatch": ["doc.json"]}]}).to_string();
        for sources in [
            [DownloadSource::Remote, DownloadSource::Catalog],
            [DownloadSource::Catalog, DownloadSource::Remote],
        ] {
            let schemas = Schemas::default();
            let mut catalog = Catalog {
                cache: OnceCell::from(Ok(cache.join("catalog"))),
                remote_cache: OnceCell::from(Ok(remote_cache.clone())),
                remote: vec![remote_prefix(url).expect("prefix")],
                entries: Some(entries(&index).expect("fixture index")),
                ..Catalog::default()
            };
            let calls = std::cell::Cell::new(0);
            let missing = |_: &str, _: u64| {
                calls.set(calls.get() + 1);
                Err(Failed::other("catalog fixture unavailable"))
            };
            for _ in 0..2 {
                for source in sources {
                    let result = match source {
                        DownloadSource::Remote => catalog.remote_schema(url, &schemas),
                        DownloadSource::Catalog => {
                            catalog
                                .schema_with("doc.json", &schemas, &missing)
                                .expect("fixture index")
                                .expect("matched")
                                .1
                        }
                    };
                    assert_eq!(result.is_ok(), source == DownloadSource::Remote);
                }
            }
            assert_eq!(calls.get(), 1);
        }
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn download_policy_is_checked_before_compiled_results() {
        let url = "https://schemas.example.org/document.json";
        let schemas = Schemas::default();
        for source in [DownloadSource::Remote, DownloadSource::Catalog] {
            let _ = schemas.get_download(source, url, |_| Err("fixture result".into()));
        }
        let mut catalog = Catalog {
            entries: Some(
                entries(
                    &serde_json::json!({"schemas": [{"url": url, "fileMatch": ["doc.json"]}]})
                        .to_string(),
                )
                .expect("fixture index"),
            ),
            ..Catalog::default()
        };
        assert_eq!(
            catalog.remote_schema(url, &schemas).err(),
            remote_allowed(&[], url).err()
        );
        let (_, selected) = catalog
            .schema_with("doc.json", &schemas, &offline)
            .expect("fixture index")
            .expect("matched");
        assert_eq!(selected.err(), allowed(url).err());
    }

    #[test]
    fn remote_timeouts_only_skip_requests_to_the_same_https_origin() {
        let cache = folder();
        let mut catalog = Catalog {
            cache: OnceCell::from(Ok(cache.clone())),
            ..Catalog::default()
        };
        let unavailable = "https://unavailable.example.org/schema.json"
            .parse()
            .expect("URI");
        let failure = catalog
            .remote_down
            .request(&unavailable, || Err::<(), _>(Failed::network("timeout")))
            .expect_err("fixture timeout");
        assert_eq!(failure.message, "timeout");
        for (url, available) in [
            ("https://UNAVAILABLE.example.org:443/other.json", false),
            ("https://unavailable.example.org:8443/other.json", true),
            ("https://available.example.org/other.json", true),
        ] {
            let uri = url.parse().expect("URI");
            let calls = std::cell::Cell::new(0);
            let result = catalog.remote_down.request(&uri, || {
                calls.set(calls.get() + 1);
                Ok(())
            });
            assert_eq!(result.is_ok(), available, "{url}");
            assert_eq!(calls.get(), usize::from(available), "{url}");
        }
        let found = catalog
            .schema_with("doc.json", &Schemas::default(), &|url, _| {
                assert_eq!(url, CATALOG);
                Ok(r#"{"schemas":[]}"#.into())
            })
            .expect("independent catalog index");
        assert!(found.is_none());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_background_download_refuses_a_url_outside_the_allowlist() {
        let url = "https://example.test/unapproved.json";
        assert_eq!(download(&[], url), remote_allowed(&[], url));
    }

    #[test]
    fn a_remote_redirect_must_stay_under_a_prefix() {
        use ureq::unversioned::transport::set_handler;
        let prefixes = [remote_prefix("https://example.com/schemas/").expect("prefix")];
        let allow = |url: &str| remote_allowed(&prefixes, url);
        set_handler(
            "https://example.com/schemas/moved.json",
            301,
            &[("location", "/schemas/new.json"), ("content-length", "0")],
            b"",
        );
        set_handler(
            "https://example.com/schemas/new.json",
            200,
            &[("content-length", "2")],
            b"{}",
        );
        set_handler(
            "https://example.com/schemas/away.json",
            302,
            &[
                ("location", "https://evil.test/schemas/a.json"),
                ("content-length", "0"),
            ],
            b"",
        );
        let url = "https://example.com/schemas/moved.json";
        assert_eq!(
            fetch(url, SCHEMA_BYTES, &allow).expect("redirect inside"),
            "{}"
        );
        let url = "https://example.com/schemas/away.json";
        let error = fetch(url, SCHEMA_BYTES, &allow).expect_err("redirect outside");
        assert!(!error.network);
        assert!(
            error.message.contains("https://evil.test/"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_download_that_fails_or_leaves_the_prefixes_is_an_error() {
        use ureq::unversioned::transport::set_handler;
        let prefixes = [remote_prefix("https://example.com/schemas/").expect("prefix")];
        set_handler(
            "https://example.com/schemas/gone.json",
            404,
            &[("content-length", "0")],
            b"",
        );
        let error = download(&prefixes, "https://example.com/schemas/gone.json")
            .expect_err("a 404 is not cached");
        assert!(error.contains("404"), "{error}");
        let error = download(&prefixes, "https://example.com/private.json")
            .expect_err("outside the prefixes");
        assert!(
            error.contains("not under a remote-schemas prefix"),
            "{error}"
        );
    }

    #[test]
    fn shown_urls_drop_user_info_query_and_fragment() {
        for (url, shown) in [
            (
                "https://example.com/s.json?token=X#f",
                "https://example.com/s.json",
            ),
            (
                "https://user:pw@example.com/s.json",
                "https://example.com/s.json",
            ),
            (
                "https://example.com/a@b.json",
                "https://example.com/a@b.json",
            ),
            ("//user@example.com/s.json", "//example.com/s.json"),
            ("x.json?token=X", "x.json"),
            ("a//user@b", "a//user@b"),
            ("https://user:pa#ss@example.com/x", "https://example.com/x"),
            (
                "https://user:pa?ss@example.com/x?q",
                "https://example.com/x",
            ),
            ("x@y.json?token=X", "x@y.json"),
        ] {
            assert_eq!(shown_url(url), shown, "{url}");
        }
    }

    #[test]
    fn a_run_downloads_at_most_a_fixed_number_of_remote_schemas() {
        use ureq::unversioned::transport::set_handler;
        let cache = folder();
        let mut catalog = Catalog {
            remote_cache: OnceCell::from(Ok(cache.clone())),
            remote: vec![remote_prefix("https://capped.example.com/").expect("prefix")],
            ..Catalog::default()
        };
        let url = |i: usize| format!("https://capped.example.com/s.json?{i}");
        for i in 0..=MAX_REMOTE_DOWNLOADS {
            set_handler(url(i).leak(), 200, &[("content-length", "2")], b"{}");
        }
        let schemas = Schemas::default();
        for i in 0..MAX_REMOTE_DOWNLOADS {
            assert!(catalog.remote_schema(&url(i), &schemas).is_ok(), "{i}");
        }
        let error = catalog
            .remote_schema(&url(MAX_REMOTE_DOWNLOADS), &schemas)
            .err()
            .expect("past the cap");
        assert!(error.contains("at most 32"), "{error}");
        assert_eq!(
            std::fs::read_dir(&cache).expect("cache").count(),
            MAX_REMOTE_DOWNLOADS
        );
        // A fresh cached copy needs no download, so it still loads past the cap.
        assert!(catalog.remote_schema(&url(0), &Schemas::default()).is_ok());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_cache_write_deletes_entries_older_than_four_weeks() {
        let cache = folder();
        save(&cache, "https://example.com/old.json", "{}").expect("old entry");
        save(&cache, "https://example.com/kept.json", "{}").expect("kept entry");
        let age = |days: u64| SystemTime::now() - Duration::from_secs(days * 86_400);
        for (url, days) in [("old", 29), ("kept", 27)] {
            std::fs::File::options()
                .write(true)
                .open(cache_path(
                    &cache,
                    &format!("https://example.com/{url}.json"),
                ))
                .and_then(|file| file.set_modified(age(days)))
                .expect("backdate entry");
        }
        std::fs::write(cache.join("other.txt"), "").expect("foreign file");
        for (temp, minutes) in [(".1-0", 61), (".1-1", 59)] {
            std::fs::File::create(cache.join(temp))
                .and_then(|file| {
                    file.set_modified(SystemTime::now() - Duration::from_secs(minutes * 60))
                })
                .expect("left-over temporary file");
        }
        save(&cache, CATALOG, "{}").expect("new entry");
        let gone = |url: &str| !cache_path(&cache, url).exists();
        assert!(gone("https://example.com/old.json"));
        assert!(!gone("https://example.com/kept.json"));
        assert!(!gone(CATALOG));
        assert!(cache.join("other.txt").exists());
        assert!(!cache.join(".1-0").exists(), "an hour-old temporary file");
        assert!(cache.join(".1-1").exists(), "a write that may still run");
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn requests_skipped_after_an_origin_fails_do_not_count_against_the_cap() {
        let cache = folder();
        let mut catalog = Catalog {
            remote_cache: OnceCell::from(Ok(cache.clone())),
            remote: vec![remote_prefix("https://down.example.com/").expect("prefix")],
            ..Catalog::default()
        };
        let down = "https://down.example.com/s.json".parse().expect("URI");
        let _ = catalog
            .remote_down
            .request(&down, || Err::<(), _>(Failed::network("timeout")));
        let schemas = Schemas::default();
        for i in 0..=MAX_REMOTE_DOWNLOADS {
            let url = format!("https://down.example.com/{i}.json");
            let error = catalog
                .remote_schema(&url, &schemas)
                .err()
                .expect("skipped");
            assert!(error.contains("not tried"), "{error}");
        }
        assert_eq!(catalog.remote_downloads, 0);
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn pruning_deletes_only_its_own_files_past_their_age() {
        let cache = folder();
        let now = SystemTime::now();
        let hash = "0123456789abcdef0123456789abcdef";
        let other = "fedcba9876543210fedcba9876543210";
        let entry = PRUNE_AGE;
        let temp = 60 * 60;
        for (name, age, deleted) in [
            (format!("{hash}.json"), entry + 1, true),
            (format!("{other}.json"), entry, false),
            (format!("{hash}.txt"), entry + 1, false),
            (format!("{}.json", &hash[1..]), entry + 1, false),
            (format!("{}.json", "z".repeat(32)), entry + 1, false),
            (".1-2".to_owned(), temp + 1, true),
            (".3-4".to_owned(), temp, false),
            (".x-1".to_owned(), temp + 1, false),
            (".1-x".to_owned(), temp + 1, false),
            (".-1".to_owned(), temp + 1, false),
        ] {
            std::fs::File::create(cache.join(&name))
                .and_then(|file| file.set_modified(now - Duration::from_secs(age)))
                .expect("fixture file");
            prune(&cache, now);
            assert_eq!(!cache.join(&name).exists(), deleted, "{name}");
        }
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_stale_copy_in_use_is_not_pruned() {
        let cache = folder();
        let url = "https://www.schemastore.org/stale.json";
        save(&cache, url, "{}").expect("stale entry");
        expire(&cache, url);
        let month = SystemTime::now() - Duration::from_secs(29 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(cache_path(&cache, url))
            .and_then(|file| file.set_modified(month))
            .expect("backdate entry");
        resource(&cache, url, SCHEMA_BYTES, &offline, |_| Ok(())).expect("stale fallback");
        save(&cache, CATALOG, "{}").expect("another entry");
        assert!(cache_path(&cache, url).exists());
        let _ = std::fs::remove_dir_all(cache);
    }

    #[test]
    fn a_relative_redirect_is_refused_as_a_redirect() {
        use ureq::unversioned::transport::set_handler;
        let prefixes = [remote_prefix("https://example.com/schemas/").expect("prefix")];
        let allow = |url: &str| remote_allowed(&prefixes, url);
        let url = "https://example.com/schemas/relative.json";
        set_handler(
            url,
            302,
            &[("location", "new.json?token=X"), ("content-length", "0")],
            b"",
        );
        let error = fetch(url, SCHEMA_BYTES, &allow).expect_err("relative redirect");
        assert!(!error.network);
        assert_eq!(error.message, messages::text("catalog.redirect"));
    }

    #[test]
    fn errors_show_a_redirect_without_its_query() {
        use ureq::unversioned::transport::set_handler;
        let prefixes = [remote_prefix("https://example.com/schemas/").expect("prefix")];
        let allow = |url: &str| remote_allowed(&prefixes, url);
        let url = "https://example.com/schemas/leaves.json";
        set_handler(
            url,
            302,
            &[
                ("location", "https://evil.test/a.json?token=X"),
                ("content-length", "0"),
            ],
            b"",
        );
        let error = fetch(url, SCHEMA_BYTES, &allow).expect_err("outside");
        assert!(
            error.message.contains("https://evil.test/a.json "),
            "{}",
            error.message
        );
        assert!(!error.message.contains("token"), "{}", error.message);
        let secret = "https://example.com/schemas/s.json?token=X";
        let error = compile_remote(secret, "{\"type\": 12}", |_| Ok(()))
            .err()
            .expect("unusable schema");
        assert!(!error.contains("token"), "{error}");
    }
}
