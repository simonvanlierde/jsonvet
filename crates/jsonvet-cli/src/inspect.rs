//! Show the policy for one file without loading or validating a schema.

use std::ffi::OsStr;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use ignore::gitignore::Gitignore;
use jsonvet::Dialect;

use crate::args::Args;
use crate::schema::select::{
    ConfiguredSchema, OwnPolicy, configured_schema, own_policy, schema_url,
};
use crate::{
    Resolver, WalkTarget,
    catalog::{CachedMatch, Catalog, remote_allowed},
    lock, messages,
    output::printable,
    print, read, settings, walk,
};

pub(crate) fn run(file: &OsStr, mut args: Args, out: impl Write) -> Result<u8, String> {
    let path = Path::new(file);
    if path.is_dir() {
        return Err(messages::text("error.inspect-file").to_owned());
    }
    let text = read(path).map_err(|error| printable(&format!("{}: {error}", path.display())))?;
    let resolver = Arc::new(Mutex::new(Resolver::new(
        &args.config,
        std::mem::take(&mut args.settings),
    )?));
    let discovered = discover(path, &resolver)?;
    let explicit = policy(path, &text, &args, &mut lock(&resolver))?;
    let report = match discovered {
        Ok(found) => {
            let walked = policy(&found, &text, &args, &mut lock(&resolver))?;
            if walked == explicit {
                messages::fill("inspect.both", &[("policy", &explicit)])
            } else {
                messages::fill(
                    "inspect.different",
                    &[
                        ("path", &shown(&found)),
                        ("walked", &walked),
                        ("explicit", &explicit),
                    ],
                )
            }
        }
        Err(reason) => messages::fill(
            "inspect.excluded",
            &[("reason", &reason), ("policy", &explicit)],
        ),
    };
    print(out, &report)
}

/// The path as the normal walk would spell it, or the reason the walk cannot reach it.
fn discover(
    path: &Path,
    resolver: &Arc<Mutex<Resolver>>,
) -> Result<Result<PathBuf, String>, String> {
    let cwd = std::env::current_dir()
        .map_err(|e| messages::fill("error.working-dir", &[("error", &e)]))?;
    // A symlink before `..` can change which directory the path names.
    let absolute = if path.components().any(|part| part == Component::ParentDir) {
        let parent = path.parent().and_then(|parent| parent.canonicalize().ok());
        parent.zip(path.file_name()).map_or_else(
            || settings::lexical(&cwd.join(path)),
            |(parent, name)| parent.join(name),
        )
    } else {
        settings::lexical(&cwd.join(path))
    };
    let canonical = cwd.canonicalize().ok();
    let relative = absolute.strip_prefix(&cwd).ok().or_else(|| {
        canonical
            .as_ref()
            .and_then(|cwd| absolute.strip_prefix(cwd).ok())
    });
    let Some(relative) = relative else {
        return Ok(Err(messages::text("inspect.outside").to_owned()));
    };
    let target = WalkTarget {
        path: Path::new(".").join(relative),
        skipped: Arc::default(),
    };
    let mut files = Vec::new();
    walk(
        OsStr::new("."),
        canonical,
        &Arc::new(Gitignore::global().0),
        resolver,
        &mut files,
        Some(target.clone()),
    )?;
    Ok(files.into_iter().next().map(PathBuf::from).ok_or_else(|| {
        lock(&target.skipped)
            .take()
            .unwrap_or_else(|| messages::text("inspect.not-regular").to_owned())
    }))
}

fn policy(path: &Path, text: &str, args: &Args, resolver: &mut Resolver) -> Result<String, String> {
    let settings = resolver.for_file(path)?;
    let name = path.to_string_lossy();
    let (dialect, pattern) = settings.dialect_for(&name, text);
    let source = match pattern {
        Some(pattern) if pattern.base.is_some() => messages::text("inspect.config"),
        Some(_) => "--dialect",
        None => messages::text("inspect.automatic"),
    };
    let source = if pattern.is_some_and(|pattern| pattern.dialect.is_none()) {
        messages::fill("inspect.auto", &[("source", &source)])
    } else {
        source.to_owned()
    };
    let config_file = settings
        .source
        .as_deref()
        .map_or_else(|| messages::text("inspect.none").to_owned(), shown);
    let schema = match configured_schema(args.schema.as_deref(), &settings, path.as_os_str()) {
        Some(ConfiguredSchema::Explicit(path)) => source_for(&shown(path), "--schema"),
        Some(ConfiguredSchema::Config(entry)) => {
            source_for(&shown(&entry.schema), messages::text("inspect.config"))
        }
        None => {
            let config = settings.config(&name, dialect);
            let remote = resolver.remote_schemas()?;
            let remote = (!remote.is_empty())
                .then(|| schema_url(&name, text, &settings))
                .flatten()
                .filter(|url| remote_allowed(&remote, url).is_ok());
            let root = |path: &Path| resolver.root(path);
            let own = || own_policy(&name, text, &config, &root);
            let declared = if dialect == Dialect::JsonLines {
                OwnPolicy::Absent
            } else {
                own()
            };
            match (declared, remote) {
                (OwnPolicy::Absent, Some(url)) => {
                    let url = url.split('?').next().unwrap_or_default();
                    source_for(&printable(url), messages::text("inspect.remote"))
                }
                (OwnPolicy::Absent, None) if args.schema_catalog => {
                    match Catalog::new(true, Vec::new())
                        .ok()
                        .and_then(|catalog| catalog.cached_match(&name))
                    {
                        Some(CachedMatch::Url(url)) => {
                            let url = url.split(['?', '#']).next().unwrap_or_default();
                            source_for(&printable(url), messages::text("inspect.catalog"))
                        }
                        Some(result @ (CachedMatch::NoMatch | CachedMatch::Blocked)) => {
                            // A catalog miss sends JSON Lines through the check's local resolver.
                            let local = if dialect == Dialect::JsonLines {
                                own()
                            } else {
                                OwnPolicy::Absent
                            };
                            local_schema(local, args.require_schema_files).unwrap_or_else(|| {
                                if matches!(result, CachedMatch::Blocked) {
                                    no_schema(messages::text("inspect.catalog-blocked"))
                                } else {
                                    no_schema(messages::text("inspect.catalog-no-match"))
                                }
                            })
                        }
                        None => messages::text("inspect.catalog-unknown").to_owned(),
                    }
                }
                (own, _) => local_schema(own, args.require_schema_files).unwrap_or_else(|| {
                    if dialect == Dialect::JsonLines {
                        no_schema(messages::text("inspect.lines"))
                    } else {
                        no_schema(messages::text("inspect.no-local"))
                    }
                }),
            }
        }
    };
    Ok(messages::fill(
        "inspect.policy",
        &[
            ("config", &config_file),
            ("dialect", &dialect),
            ("source", &source),
            ("schema", &schema),
        ],
    ))
}

fn local_schema(own: OwnPolicy, require_schema_files: bool) -> Option<String> {
    Some(match own {
        OwnPolicy::Absent => return None,
        OwnPolicy::InvalidDocument => no_schema(messages::text("inspect.syntax")),
        OwnPolicy::Local(file) => {
            let path = shown(&file.path());
            match file.exists() {
                Ok(true) => source_for(&path, "$schema"),
                Ok(false) => {
                    let reason = if require_schema_files {
                        messages::fill("inspect.missing-required", &[("path", &path)])
                    } else {
                        messages::fill("inspect.missing", &[("path", &path)])
                    };
                    no_schema(&reason)
                }
                Err(error) => no_schema(&printable(&error)),
            }
        }
    })
}

fn shown(path: &Path) -> String {
    printable(&path.strip_prefix(".").unwrap_or(path).display().to_string())
}

fn source_for(path: &str, source: &str) -> String {
    messages::fill("inspect.source", &[("path", &path), ("source", &source)])
}

fn no_schema(reason: &str) -> String {
    messages::fill("inspect.no-schema", &[("reason", &reason)])
}
