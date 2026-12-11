//! `jsonvet lsp`: a language server on standard input and output. It checks each open document
//! as a run checks the file at its path, offers schema completion and hover, and applies the same
//! fixes and formatting as the command line.

mod assistance;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::SystemTime;

use jsonvet::{Config, Fixed, Problem, Severity, Utf16Index};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

use crate::EditorSchema;
use crate::args::ConfigSource;
use crate::schema::select::KeptSchemas;
use crate::settings::{Resolver, Settings};
use crate::{editorconfig, format, frame, messages, rules, sarif, settings};

/// The code action kind of the action that applies every safe fix, which editors can run on save.
const FIX_ALL: &str = "source.fixAll.jsonvet";

/// Run the server until the client says exit: exit status 0 after a shutdown request, else 1,
/// as the protocol asks.
pub(crate) fn run() -> Result<u8, String> {
    let (connection, threads) = Connection::stdio();
    let clean = serve(&connection)?;
    drop(connection);
    threads.join().map_err(|e| e.to_string())?;
    Ok(u8::from(!clean))
}

/// The protocol's handshake on `connection`: the client's `initialize` parameters and whether
/// positions are in UTF-8, or `None` when it says exit or goes first.
fn initialize(connection: &Connection) -> Result<Option<(Value, bool)>, String> {
    let send = |message: Message| connection.sender.send(message).map_err(|e| e.to_string());
    // Exit is legal before initialization; lsp-server's handshake helpers reject it.
    let (id, params) = loop {
        match connection.receiver.recv() {
            Ok(Message::Request(request)) if request.method == "initialize" => {
                break (request.id, request.params);
            }
            Ok(Message::Request(request)) => send(Message::Response(Response::new_err(
                request.id,
                ErrorCode::ServerNotInitialized as i32,
                "expected initialize request".to_owned(),
            )))?,
            Ok(Message::Notification(note)) if note.method == "exit" => return Ok(None),
            Ok(Message::Notification(_)) => {}
            Err(_) => return Ok(None),
            Ok(message) => return Err(format!("expected initialize request, got {message:?}")),
        }
    };
    // UTF-8 positions save a count per position, so take them when the client offers them.
    let utf8 = params
        .pointer("/capabilities/general/positionEncodings")
        .and_then(Value::as_array)
        .is_some_and(|encodings| encodings.iter().any(|e| e == "utf-8"));
    let capabilities = json!({
        "positionEncoding": if utf8 { "utf-8" } else { "utf-16" },
        // Full: every change is checked against the whole text anyway.
        "textDocumentSync": { "openClose": true, "change": 1 },
        "codeActionProvider": { "codeActionKinds": ["quickfix", FIX_ALL], "resolveProvider": true },
        "completionProvider": { "triggerCharacters": ["\"", "'", ":", ","] },
        "hoverProvider": true,
        "documentFormattingProvider": true,
        "documentRangeFormattingProvider": true,
        "workspace": { "workspaceFolders": { "supported": true, "changeNotifications": true } },
    });
    let result = json!({
        "capabilities": capabilities,
        "serverInfo": { "name": "jsonvet", "version": env!("CARGO_PKG_VERSION") },
    });
    if send(Message::Response(Response::new_ok(id, result))).is_err() {
        return Ok(None);
    }
    // A client can send notifications, such as its settings, before `initialized` gets here.
    loop {
        match connection.receiver.recv() {
            Ok(Message::Notification(note)) if note.method == "initialized" => break,
            Ok(Message::Notification(note)) if note.method == "exit" => return Ok(None),
            Ok(Message::Notification(_)) => {}
            Err(_) => return Ok(None),
            Ok(message) => {
                return Err(format!(
                    "expected initialized notification, got {message:?}"
                ));
            }
        }
    }
    Ok(Some((params, utf8)))
}

/// Answer the client on `connection` until it says exit or goes: whether it asked to shut down
/// first.
fn serve(connection: &Connection) -> Result<bool, String> {
    let send = |message: Message| connection.sender.send(message).map_err(|e| e.to_string());
    let Some((params, utf8)) = initialize(connection)? else {
        return Ok(false);
    };
    let user = settings::user_config_path();
    if let Some(watch) = watch(&params, user.as_deref().and_then(Path::parent)) {
        send(Message::Request(watch))?;
    }
    let mut client = Client::from_params(&params, utf8);
    // lsp-server hands over one message at a time. A thread queues them all, so the loop sees
    // the changes already sent and checks only the last text of each document.
    let (queue_in, receiver) = mpsc::channel();
    let input = connection.receiver.clone();
    client.downloads.queue = Some(queue_in.clone());
    std::thread::spawn(move || {
        let _ = input
            .iter()
            .try_for_each(|message| queue_in.send(Event::Client(message)));
        let _ = queue_in.send(Event::InputEnd);
    });
    let mut queue = VecDeque::new();
    let mut documents = HashMap::<String, Document>::new();
    let mut revision = 0;
    let mut shut_down = false;
    let (mut schema_paths, mut watch_revision) = (BTreeSet::new(), 0);
    // The schemas open documents use, which are all the server keeps compiled.
    let mut kept_for = BTreeSet::new();
    while let Some(message) = queue.pop_front().or_else(|| receiver.recv().ok()) {
        queue.extend(receiver.try_iter());
        match message {
            // After shutdown the protocol allows only `exit`: refuse requests, a second shutdown
            // too, and drop the rest.
            Event::Client(Message::Request(request)) if shut_down => {
                send(Message::Response(Response::new_err(
                    request.id,
                    ErrorCode::InvalidRequest as i32,
                    "the server is shutting down".to_owned(),
                )))?;
            }
            Event::Client(Message::Request(request)) if request.method == "shutdown" => {
                shut_down = true;
                client.downloads = Downloads::default();
                send(Message::Response(Response::new_ok(request.id, Value::Null)))?;
            }
            Event::Client(Message::Request(request)) => {
                let (response, log) = match outdated(&request, &queue) {
                    Some(response) => (response, None),
                    None => answer(&request, &documents, &client),
                };
                if let Some(message) = log {
                    send(Message::Notification(Notification::new(
                        "window/logMessage".to_owned(),
                        json!({ "type": 3, "message": message }),
                    )))?;
                }
                send(Message::Response(response))?;
            }
            Event::Client(Message::Notification(note)) if note.method == "exit" => {
                return Ok(shut_down);
            }
            Event::InputEnd => break,
            Event::Client(Message::Notification(_)) | Event::Downloaded { .. } if shut_down => {}
            Event::Downloaded { url, result } => {
                after_download(&url, result, &mut documents, &client).try_for_each(send)?;
            }
            // A settings file, a watched schema or a workspace folder changed: every open document
            // again, and failed downloads may retry, unless another settings change waits.
            Event::Client(Message::Notification(note))
                if note.method == "workspace/didChangeWatchedFiles"
                    || note.method == "workspace/didChangeWorkspaceFolders" =>
            {
                if let Some(event) = note.params.get("event") {
                    move_roots(&mut client.roots, event);
                }
                client.downloads.forget_ended();
                // Requests between superseding changes must not see the old settings' fixes.
                if superseded(&note, &queue) {
                    for document in documents.values_mut() {
                        document.scans = Scans::default();
                    }
                    continue;
                }
                documents
                    .iter_mut()
                    .filter_map(|(uri, document)| recheck(uri, document, &client))
                    .try_for_each(send)?;
            }
            Event::Client(Message::Notification(note)) => {
                let superseded = superseded(&note, &queue);
                let update = update(&note, &mut documents, &mut revision, &client, superseded);
                if let Some(published) = update {
                    send(Message::Notification(published))?;
                }
            }
            Event::Client(Message::Response(response)) => refused(response).map_or(Ok(()), send)?,
        }
        for request in schema_watches(&params, &documents, &mut schema_paths, &mut watch_revision) {
            send(Message::Request(request))?;
        }
        forget_closed_schemas(&documents, &mut kept_for, &client.schemas);
    }
    // The client went without saying exit.
    Ok(false)
}

/// Drop the kept schemas no open document uses, once the schemas they use differ from
/// `kept_for`, the last set kept.
fn forget_closed_schemas(
    documents: &HashMap<String, Document>,
    kept_for: &mut BTreeSet<PathBuf>,
    kept: &KeptSchemas,
) {
    let open: BTreeSet<PathBuf> = documents.values().flat_map(|d| d.schemas.clone()).collect();
    if open != *kept_for {
        kept.retain(&open);
        *kept_for = open;
    }
}

/// A log message for an error answer to one of the server's own requests, the file watch
/// registrations: a refused one leaves config and schema files unwatched.
fn refused(response: Response) -> Option<Message> {
    let error = response.response_result.err()?;
    let message = messages::fill(
        "lsp.refused",
        &[("id", &response.id), ("error", &error.message)],
    );
    Some(Message::Notification(Notification::new(
        "window/logMessage".to_owned(),
        json!({ "type": 1, "message": message }),
    )))
}

/// Update the exact schema watches when open documents change the set of files they read.
fn schema_watches(
    params: &Value,
    documents: &HashMap<String, Document>,
    schema_paths: &mut BTreeSet<PathBuf>,
    revision: &mut u64,
) -> Vec<Request> {
    let mut requests = Vec::new();
    let paths = documents
        .values()
        .flat_map(|d| d.schemas.iter().cloned())
        .collect();
    if *schema_paths != paths && watches(params, "dynamicRegistration") {
        *revision += 1;
        let id = "jsonvet/schema-watch";
        if !schema_paths.is_empty() {
            requests.push(Request::new(
                    RequestId::from(format!("{id}/remove/{revision}")),
                    "client/unregisterCapability".to_owned(),
                    json!({ "unregisterations": [{ "id": id, "method": "workspace/didChangeWatchedFiles" }] }),
                ));
        }
        *schema_paths = paths;
        if !schema_paths.is_empty() {
            let relative = watches(params, "relativePatternSupport");
            let watchers = schema_paths.iter().map(|path| watcher(path, relative));
            let request = format!("{id}/add/{revision}");
            requests.push(register(id, request, &watchers.collect::<Vec<_>>()));
        }
    }
    requests
}

/// `roots` after a `workspace/didChangeWorkspaceFolders` `event`.
fn move_roots(roots: &mut Vec<PathBuf>, event: &Value) {
    let folders = |key| {
        let list = event.get(key).and_then(Value::as_array).into_iter();
        list.flatten()
            .filter_map(|folder| path_of(folder.get("uri")?.as_str()?))
            .collect::<Vec<_>>()
    };
    let removed = folders("removed");
    roots.retain(|root| !removed.contains(root));
    roots.extend(folders("added"));
}

/// The request that has the client watch the files settings come from, so that a change to one
/// checks every open document again, if the client's `initialize` `params` say it takes one: the
/// user's own config file in the folder `user` too, if the client takes a pattern
/// relative to a folder outside the workspace. `.editorconfig` is left out: only formatting reads
/// it, afresh for each request.
fn watch(params: &Value, user: Option<&Path>) -> Option<Request> {
    if !watches(params, "dynamicRegistration") {
        return None;
    }
    let mut watchers = vec![
        json!({ "globPattern": "**/jsonvet.toml" }),
        json!({ "globPattern": "**/pyproject.toml" }),
    ];
    if let Some(dir) = user
        && watches(params, "relativePatternSupport")
    {
        watchers.push(watcher(&dir.join("jsonvet.toml"), true));
    }
    let id = "jsonvet/watch";
    Some(register(id, id.to_owned(), &watchers))
}

/// Whether the client's `initialize` `params` set the file-watching capability `key`.
fn watches(params: &Value, key: &str) -> bool {
    let pointer = format!("/capabilities/workspace/didChangeWatchedFiles/{key}");
    params.pointer(&pointer) == Some(&Value::Bool(true))
}

/// A watcher for the file at `path`. With `relative`, the pattern is relative to the nearest
/// existing folder above it, which also catches that folder's subfolders being created later and
/// reaches outside the workspace; else it is the exact path.
fn watcher(path: &Path, relative: bool) -> Value {
    let base = path.ancestors().skip(1).find(|base| base.is_dir());
    let pattern = match base.filter(|_| relative) {
        Some(base) => {
            let pattern = exact_glob(path.strip_prefix(base).unwrap_or(path));
            json!({ "baseUri": uri_of(base), "pattern": pattern })
        }
        None => json!(exact_glob(path)),
    };
    json!({ "globPattern": pattern })
}

/// The request, with id `request`, that registers `watchers` as the file watch `id`.
fn register(id: &str, request: String, watchers: &[Value]) -> Request {
    Request::new(
        RequestId::from(request),
        "client/registerCapability".to_owned(),
        json!({ "registrations": [{
            "id": id,
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": watchers },
        }]}),
    )
}

/// A literal path as a glob: schema names may contain glob metacharacters.
fn exact_glob(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .chars()
        .fold(String::new(), |mut glob, c| {
            if matches!(c, '*' | '?' | '[' | ']' | '{' | '}') {
                glob.push('[');
                glob.push(c);
                glob.push(']');
            } else {
                glob.push(c);
            }
            glob
        })
}

/// Whether a message waiting in `queue` makes the check `note` asks for moot: a later change or
/// close of the same document, or a later change to the watched files, which checks every
/// document again.
fn superseded(note: &Notification, queue: &VecDeque<Event>) -> bool {
    let uri = |note: &Notification| note.params.pointer("/textDocument/uri").cloned();
    queue.iter().any(|message| {
        let Event::Client(Message::Notification(later)) = message else {
            return false;
        };
        match (note.method.as_str(), later.method.as_str()) {
            (
                "textDocument/didOpen"
                | "textDocument/didChange"
                | "workspace/didChangeWatchedFiles",
                "workspace/didChangeWatchedFiles",
            ) => true,
            (
                "textDocument/didOpen" | "textDocument/didChange",
                "textDocument/didChange" | "textDocument/didClose",
            ) => uri(note) == uri(later),
            _ => false,
        }
    })
}

/// The error for `request` if a message waiting in `queue` makes its answer moot: a cancel of it,
/// or a later change or close of the document it names.
fn outdated(request: &Request, queue: &VecDeque<Event>) -> Option<Response> {
    let id = serde_json::to_value(&request.id).ok()?;
    let uri = request.params.pointer("/textDocument/uri");
    let (code, message) = queue.iter().find_map(|message| {
        let Event::Client(Message::Notification(later)) = message else {
            return None;
        };
        match later.method.as_str() {
            "$/cancelRequest" if later.params.get("id") == Some(&id) => {
                Some((ErrorCode::RequestCanceled, "the request was cancelled"))
            }
            "textDocument/didChange" | "textDocument/didClose"
                if uri.is_some() && later.params.pointer("/textDocument/uri") == uri =>
            {
                Some((
                    ErrorCode::ContentModified,
                    "the document changed or was closed",
                ))
            }
            _ => None,
        }
    })?;
    Some(Response::new_err(
        request.id.clone(),
        code as i32,
        message.to_owned(),
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HoverMarkup {
    Plaintext,
    Markdown,
}

/// The client's capabilities, settings and workspace folders.
struct Client {
    /// The workspace folders, as paths: none when the client named none.
    roots: Vec<PathBuf>,
    /// Positions in UTF-8 bytes, not UTF-16 units.
    utf8: bool,
    hover_markup: HoverMarkup,
    /// Workspace edits that name the version of the document they edit.
    versioned: bool,
    /// Code action data is preserved and the client resolves edits when it needs them.
    resolve: bool,
    /// The most diagnostics to publish per file, or `usize::MAX` for no limit.
    max_problems: usize,
    downloads: Downloads,
    /// Compiled local schemas, kept until their file or a settings file changes.
    schemas: Arc<KeptSchemas>,
}

/// Only the input thread forwards protocol messages. Download results come from the worker.
#[derive(Debug)]
enum Event {
    Client(Message),
    Downloaded {
        url: String,
        result: Result<(), String>,
    },
    InputEnd,
}

/// Background downloads of `remote-schemas` URLs, so a slow host never holds up an answer.
#[derive(Default)]
struct Downloads {
    /// The server's own message queue, which hears when a download ends: none in most tests.
    queue: Option<mpsc::Sender<Event>>,
    worker: OnceCell<DownloadWorker>,
    reported_start_error: Cell<bool>,
    reported_limit: Cell<bool>,
    /// Downloads queued, running or done, less those that failed: a `$schema` typed one key
    /// at a time names many URLs that fail.
    spent: Cell<usize>,
    /// Only accepted URLs count as tried. A full queue can turn a URL away temporarily.
    tried: RefCell<std::collections::HashSet<String>>,
    /// When each tried download ended. A URL is tried again once its result is as old as a
    /// cached copy can get, or after a settings file, local schema or workspace folder change.
    ended: RefCell<HashMap<String, SystemTime>>,
}

impl Downloads {
    fn selected(&self, url: String, fresh: bool) -> RemoteSchema {
        let retry = !fresh && !self.start(&url);
        RemoteSchema { url, retry }
    }

    /// Whether this URL has been accepted, including an earlier request for the same URL.
    fn start(&self, url: &str) -> bool {
        self.start_with(url, |queue| {
            DownloadWorker::new(queue, |url| {
                download_schema(settings::user_config_path().as_deref(), url)
            })
        })
    }

    fn end(&self, url: &str) {
        let now = SystemTime::now();
        self.ended.borrow_mut().insert(url.to_owned(), now);
    }

    /// Let every download that ended be tried again.
    fn forget_ended(&self) {
        let mut tried = self.tried.borrow_mut();
        for (url, _) in self.ended.borrow_mut().drain() {
            tried.remove(&url);
        }
    }

    fn start_with(
        &self,
        url: &str,
        spawn: impl FnOnce(mpsc::Sender<Event>) -> std::io::Result<DownloadWorker>,
    ) -> bool {
        let mut tried = self.tried.borrow_mut();
        let expired = self.ended.borrow().get(url).is_some_and(|end| {
            end.elapsed()
                .is_ok_and(|age| age.as_secs() >= crate::catalog::WEEK)
        });
        if tried.contains(url) && !expired {
            return true;
        }
        if self.spent.get() >= crate::catalog::MAX_REMOTE_DOWNLOADS {
            // Not tried: a download that fails gives its slot back, and the document retries
            // when the next one ends. The log says so once.
            if let Some(queue) = &self.queue
                && !self.reported_limit.replace(true)
            {
                let _ = queue.send(Event::Downloaded {
                    url: url.to_owned(),
                    result: Err(messages::fill(
                        "remote.session-limit",
                        &[("max", &crate::catalog::MAX_REMOTE_DOWNLOADS)],
                    )),
                });
            }
            return false;
        }
        let worker = self.worker.get().or_else(|| {
            let queue = self.queue.as_ref()?;
            match spawn(queue.clone()) {
                Ok(worker) => Some(self.worker.get_or_init(|| worker)),
                Err(error) => {
                    // A later check can retry. Only the first failure reaches the client log.
                    if !self.reported_start_error.replace(true) {
                        let _ = queue.send(Event::Downloaded {
                            url: url.to_owned(),
                            result: Err(error.to_string()),
                        });
                    }
                    None
                }
            }
        });
        if let Some(worker) = worker
            && worker.jobs.try_send(url.to_owned()).is_ok()
        {
            tried.insert(url.to_owned());
            self.ended.borrow_mut().remove(url);
            self.spent.set(self.spent.get() + 1);
            return true;
        }
        false
    }
}

const PENDING_DOWNLOADS: usize = 8;

struct DownloadWorker {
    jobs: mpsc::SyncSender<String>,
    stopped: Arc<AtomicBool>,
}

impl DownloadWorker {
    fn new(
        queue: mpsc::Sender<Event>,
        download: impl Fn(&str) -> Result<(), String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (jobs, pending) = mpsc::sync_channel::<String>(PENDING_DOWNLOADS);
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
        std::thread::Builder::new().spawn(move || {
            while let Ok(url) = pending.recv() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let result = download(&url);
                if queue.send(Event::Downloaded { url, result }).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { jobs, stopped })
    }
}

impl Drop for DownloadWorker {
    fn drop(&mut self) {
        // A channel still delivers buffered jobs after its sender goes away.
        self.stopped.store(true, Ordering::Relaxed);
    }
}

/// A queued URL must still be allowed when its turn comes.
fn download_schema(config: Option<&Path>, url: &str) -> Result<(), String> {
    let settings = config
        .filter(|path| path.is_file())
        .map(|path| settings::load(path, None))
        .transpose()?
        .unwrap_or_default();
    crate::catalog::download(&settings.remote_schemas, url)
}

impl Client {
    /// The client that sent the `initialize` `params`, with positions in UTF-8 bytes if `utf8`.
    fn from_params(params: &Value, utf8: bool) -> Self {
        // Each document's config search stops at the workspace folder holding it, as a run's
        // stops at its working directory.
        let mut roots: Vec<PathBuf> = params
            .get("workspaceFolders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|folder| path_of(folder.get("uri")?.as_str()?))
            .collect();
        if roots.is_empty() {
            roots.extend(
                params
                    .get("rootUri")
                    .and_then(Value::as_str)
                    .and_then(path_of),
            );
        }
        let flag = |pointer| params.pointer(pointer).and_then(Value::as_bool) == Some(true);
        Self {
            roots,
            utf8,
            hover_markup: params
                .pointer("/capabilities/textDocument/hover/contentFormat")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find_map(|value| match value.as_str()? {
                    "plaintext" => Some(HoverMarkup::Plaintext),
                    "markdown" => Some(HoverMarkup::Markdown),
                    _ => None,
                })
                .unwrap_or(HoverMarkup::Plaintext),
            resolve: flag("/capabilities/textDocument/codeAction/dataSupport")
                && params
                    .pointer("/capabilities/textDocument/codeAction/resolveSupport/properties")
                    .and_then(Value::as_array)
                    .is_some_and(|properties| properties.iter().any(|p| p == "edit")),
            versioned: flag("/capabilities/workspace/workspaceEdit/documentChanges"),
            max_problems: params
                .pointer("/initializationOptions/maxProblems")
                .and_then(Value::as_u64)
                .and_then(|limit| usize::try_from(limit).ok())
                .filter(|&limit| limit > 0)
                .unwrap_or(usize::MAX),
            downloads: Downloads::default(),
            schemas: Arc::default(),
        }
    }
}

/// A finished job frees a queue slot, including when its schema could not be downloaded.
fn after_download<'a>(
    url: &'a str,
    result: Result<(), String>,
    documents: &'a mut HashMap<String, Document>,
    client: &'a Client,
) -> impl Iterator<Item = Message> + 'a {
    let refreshed = result.is_ok();
    if !refreshed && client.downloads.tried.borrow().contains(url) {
        client
            .downloads
            .spent
            .set(client.downloads.spent.get().saturating_sub(1));
    }
    let log = result.err().map(|error| {
        let url = crate::catalog::shown_url(url);
        let message = messages::fill("remote.download", &[("url", &url), ("error", &error)]);
        Message::Notification(Notification::new(
            "window/logMessage".to_owned(),
            json!({ "type": 2, "message": message }),
        ))
    });
    client.downloads.end(url);
    log.into_iter()
        .chain(documents.iter_mut().filter_map(move |(uri, document)| {
            let remote = document.scans.remote.as_mut()?;
            if refreshed && remote.url == url {
                return recheck(uri, document, client);
            }
            if remote.retry {
                remote.retry = !client.downloads.start(&remote.url);
            }
            None
        }))
}

/// Refresh the diagnostics and request data for a document whose settings or schema changed.
fn recheck(uri: &str, document: &mut Document, client: &Client) -> Option<Message> {
    let path = path_of(uri)?;
    let (diagnostics, schemas, scans) = diagnostics(uri, &path, &document.text, client);
    document.scans = scans;
    document.schemas = schemas;
    Some(Message::Notification(publish(
        uri,
        document.version.clone(),
        diagnostics,
    )))
}

/// An open document: its text and the client's version of it, if it gave one.
struct Document {
    text: String,
    version: Option<Value>,
    /// Unlike client versions, this does not restart when a file is reopened.
    revision: u64,
    schemas: BTreeSet<PathBuf>,
    scans: Scans,
}

/// Data shared by requests on one document revision. A settings, schema or workspace folder
/// change empties it. Without file watches it stays as built until the document text changes.
/// Diagnostics fill the config and problems; the rest waits for the first request needing it.
#[derive(Default)]
struct Scans {
    /// None where the settings cannot be used.
    config: OnceCell<Option<Config>>,
    fixes: OnceCell<Option<Fixed>>,
    problems: OnceCell<Vec<Problem>>,
    editor: OnceCell<Option<EditorSchema>>,
    remote: Option<RemoteSchema>,
}

struct RemoteSchema {
    url: String,
    /// The worker queue was full when this document asked for a refresh.
    retry: bool,
}

/// Keep `documents` in step with an open, change or close, and return the document's new
/// diagnostics, unless `superseded` says a later change or close makes them moot, or a log
/// message for a change it cannot take.
fn update(
    note: &Notification,
    documents: &mut HashMap<String, Document>,
    revision: &mut u64,
    client: &Client,
    superseded: bool,
) -> Option<Notification> {
    let params = &note.params;
    let uri = params.pointer("/textDocument/uri")?.as_str()?.to_owned();
    let version = params
        .pointer("/textDocument/version")
        .filter(|v| !v.is_null())
        .cloned();
    let diagnostics = match note.method.as_str() {
        "textDocument/didOpen" | "textDocument/didChange" => {
            let text = if note.method == "textDocument/didOpen" {
                params.pointer("/textDocument/text")
            } else {
                // Full sync: the last change holds the whole text.
                let change = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .and_then(|changes| changes.last())?;
                // A fragment taken for the document, or the text before it, would make fixes
                // and formatting edit text the editor no longer has: drop the document, so
                // requests answer nothing until the next whole text. Logged once per document.
                if change.get("range").is_some() {
                    documents.remove(&uri)?;
                    let message = messages::fill("lsp.ranged-change", &[("uri", &uri)]);
                    return Some(Notification::new(
                        "window/logMessage".to_owned(),
                        json!({ "type": 2, "message": message }),
                    ));
                }
                change.get("text")
            }?
            .as_str()?
            .to_owned();
            let path = path_of(&uri)?;
            let (diagnostics, schemas, scans) = if superseded {
                // Keep the last check's schemas, so their watches stay until the next check.
                let schemas = documents.get(&uri).map(|document| document.schemas.clone());
                (Vec::new(), schemas.unwrap_or_default(), Scans::default())
            } else {
                diagnostics(&uri, &path, &text, client)
            };
            *revision = revision.checked_add(1)?;
            let document = Document {
                text,
                version: version.clone(),
                revision: *revision,
                schemas,
                scans,
            };
            documents.insert(uri.clone(), document);
            if superseded {
                return None;
            }
            diagnostics
        }
        "textDocument/didClose" => {
            documents.remove(&uri);
            Vec::new()
        }
        _ => return None,
    };
    Some(publish(&uri, version, diagnostics))
}

/// The notification that publishes `diagnostics` for the document `uri` at `version`.
fn publish(uri: &str, version: Option<Value>, diagnostics: Vec<Value>) -> Notification {
    let mut published = json!({ "uri": uri, "diagnostics": Value::Array(diagnostics) });
    // Left out, not null, where the client gave none, as on a close.
    if let Some(version) = version {
        published["version"] = version;
    }
    Notification::new("textDocument/publishDiagnostics".to_owned(), published)
}

/// The response to a request other than shutdown, and a message to log about it.
fn answer(
    request: &Request,
    documents: &HashMap<String, Document>,
    client: &Client,
) -> (Response, Option<String>) {
    if request.method == "codeAction/resolve" {
        return (resolve_action(request, documents, client), None);
    }
    let mut log = None;
    let utf8 = client.utf8;
    let params = &request.params;
    let document = params
        .pointer("/textDocument/uri")
        .and_then(Value::as_str)
        .and_then(|uri| Some((uri, documents.get(uri)?, path_of(uri)?)));
    let result = match (request.method.as_str(), document) {
        ("textDocument/codeAction", Some((uri, document, path))) => {
            let lines = Lines::new(&document.text, utf8);
            let range = lines.range(params.get("range"));
            let only = params.pointer("/context/only").and_then(Value::as_array);
            let wants = |kind: &str| {
                only.is_none_or(|only| {
                    only.iter().filter_map(Value::as_str).any(|wanted| {
                        kind == wanted
                            || kind
                                .strip_prefix(wanted)
                                .is_some_and(|rest| rest.starts_with('.'))
                    })
                })
            };
            let published = params
                .pointer("/context/diagnostics")
                .and_then(Value::as_array);
            let published = published.map_or(&[][..], Vec::as_slice);
            code_actions(
                (uri, document),
                &path,
                &lines,
                (range, published),
                &wants,
                client,
            )
        }
        (
            method @ ("textDocument/completion" | "textDocument/hover"),
            Some((_, document, path)),
        ) => assistance::answer(
            document,
            &path,
            params,
            client,
            method == "textDocument/hover",
        ),
        ("textDocument/formatting", Some((_, document, path))) => {
            let lines = Lines::new(&document.text, utf8);
            formatting(&path, &lines, None, &client.roots, &mut log)
        }
        ("textDocument/rangeFormatting", Some((_, document, path))) => {
            let lines = Lines::new(&document.text, utf8);
            let range = lines.range(params.get("range"));
            formatting(&path, &lines, Some(range), &client.roots, &mut log)
        }
        // A document the server does not have, or one that is not a file, gets nothing.
        (
            "textDocument/codeAction"
            | "textDocument/completion"
            | "textDocument/hover"
            | "textDocument/formatting"
            | "textDocument/rangeFormatting",
            None,
        ) => Value::Null,
        (method, _) => {
            let error = Response::new_err(
                request.id.clone(),
                ErrorCode::MethodNotFound as i32,
                format!("unknown method {method}"),
            );
            return (error, None);
        }
    };
    (Response::new_ok(request.id.clone(), result), log)
}

/// The diagnostics for `text`, checked as the file at `path` is. A config file or schema that
/// stops a run is one error at the start, as nothing else can be checked.
fn diagnostics(
    uri: &str,
    path: &Path,
    text: &str,
    client: &Client,
) -> (Vec<Value>, BTreeSet<PathBuf>, Scans) {
    let lines = Lines::new(text, client.utf8);
    let schemas = RefCell::new(BTreeSet::new());
    let mut remote = None;
    let checked = resolver(path, &client.roots).and_then(|r| {
        crate::check_file(
            path,
            text,
            r,
            &client.schemas,
            &|path| {
                schemas.borrow_mut().insert(settings::lexical(path));
            },
            |url, fresh| {
                remote = Some(client.downloads.selected(url, fresh));
            },
        )
    });
    let schemas = schemas.into_inner();
    // On an error the config stays unset: fixes need no usable schema, and search for it again.
    let mut scans = Scans {
        editor: OnceCell::from(None),
        remote,
        ..Scans::default()
    };
    let ((report, schema_errors), config, editor) = match checked {
        Ok(checked) => checked,
        Err(error) => {
            return (
                vec![json!({
                    "range": lines.span(0..0),
                    "severity": 1,
                    "source": "jsonvet",
                    "message": error,
                })],
                schemas,
                scans,
            );
        }
    };
    // A schema check reads no deeper than `SCHEMA_MAX_DEPTH`, so its syntax problems can differ
    // from those quick fixes are matched against.
    let syntax = || {
        report
            .problems()
            .iter()
            .any(|p| p.rule() == jsonvet::Rule::Syntax)
    };
    if editor.is_none() || !syntax() {
        scans.problems = OnceCell::from(report.problems().to_vec());
    }
    scans.config = OnceCell::from(Some(config));
    scans.editor = OnceCell::from(editor);
    let mut diagnostics = Vec::new();
    for problem in report.problems().iter().take(client.max_problems) {
        let id = problem.rule().id();
        let mut diagnostic = json!({
            "range": lines.span(problem.offset()..problem.end()),
            "severity": if problem.severity() == Severity::Error { 1 } else { 2 },
            "code": id,
            "codeDescription": { "href": rules::help_uri(id) },
            "source": "jsonvet",
            "message": messages::problem(problem),
        });
        if let Some(related) = problem.related() {
            let (_, label) = messages::RELATED[messages::related(related.kind)];
            let (start, end) = frame::one_char(&report, related.offset);
            diagnostic["relatedInformation"] = json!([{
                "location": { "uri": uri, "range": lines.span(start..end) },
                "message": messages::text(label),
            }]);
        }
        diagnostics.push(diagnostic);
    }
    let remaining = client.max_problems - diagnostics.len();
    for finding in schema_errors.into_iter().take(remaining) {
        let (start, end) = frame::one_char(&report, finding.offset);
        let mut diagnostic = json!({
            "range": lines.span(start..end),
            "severity": if finding.summary { 3 } else { 1 },
            "source": "jsonvet",
            "message": finding.message,
        });
        if !finding.summary {
            diagnostic["code"] = json!(sarif::SCHEMA);
            diagnostic["codeDescription"] = json!({ "href": rules::help_uri(sarif::SCHEMA) });
        }
        diagnostics.push(diagnostic);
    }
    (diagnostics, schemas, scans)
}

/// A resolver for the file at `path` that stops its config search at the workspace folder
/// holding it, the deepest where folders nest, or at a nearer `.git`. A file outside them all
/// stops at its own folder. With no folders, every file is outside them: the editor's working directory, often
/// `/` or the home folder, would let a config file far above apply.
fn resolver(path: &Path, roots: &[PathBuf]) -> Result<Resolver, String> {
    let root = roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())
        .map(PathBuf::as_path)
        .or(path.parent());
    match root {
        Some(root) => Resolver::workspace(root),
        None => Resolver::new(&ConfigSource::Search, Settings::default()),
    }
}

/// The checking config for the file at `path`, as a run picks it.
fn config_for(path: &Path, text: &str, roots: &[PathBuf]) -> Result<Config, String> {
    let mut resolver = resolver(path, roots)?;
    Ok(resolver
        .for_file(path)?
        .config_for(&path.to_string_lossy(), text))
}

/// The checking config of `document` at `path`, and every safe fix in it, each found once per
/// revision. Diagnostics leave the config, so most revisions search for no config here.
fn fixes<'d>(
    document: &'d Document,
    path: &Path,
    client: &Client,
) -> Option<(&'d Config, &'d Fixed)> {
    let text = &document.text;
    let config = (document.scans.config)
        .get_or_init(|| config_for(path, text, &client.roots).ok())
        .as_ref()?;
    let fixed = document.scans.fixes.get_or_init(|| {
        #[cfg(test)]
        SCANS.set(SCANS.get() + 1);
        jsonvet::try_fix(text, config, false, None).ok()
    });
    Some((config, fixed.as_ref()?))
}

/// A quick fix for each safe fix with a problem in `range`, naming the diagnostics among the
/// client's `published` ones that it fixes, and one action for them all.
fn code_actions(
    (uri, document): (&str, &Document),
    path: &Path,
    lines: &Lines<'_>,
    (range, published): (Range<usize>, &[Value]),
    wants: &impl Fn(&str) -> bool,
    client: &Client,
) -> Value {
    // Neither kind wanted: skip the config search and the fixes.
    if !wants("quickfix") && !wants(FIX_ALL) {
        return json!([]);
    }
    let text = lines.text;
    let Some((config, all)) = fixes(document, path, client) else {
        return json!([]);
    };
    let target = (uri, document.version.as_ref().filter(|_| client.versioned));
    let mut actions = Vec::new();
    if wants("quickfix") {
        let problems = document.scans.problems.get_or_init(|| {
            #[cfg(test)]
            CHECKS.set(CHECKS.get() + 1);
            jsonvet::check(text, config).problems().to_vec()
        });
        for fix in &all.fixes {
            let end = targets(fix, problems).map(jsonvet::Problem::end).max();
            // Inclusive at both ends, so a caret that touches the problem counts.
            if fix.offset > range.end || end.unwrap_or(fix.offset) < range.start {
                continue;
            }
            let id = format!("lsp.fix.{}", fix.rule.id());
            let title = match messages::text(&id) {
                "" => messages::fill("lsp.fix", &[("rule", &fix.rule.id())]),
                title => title.to_owned(),
            };
            // A fix's own edits cost little to send, so only fixing all is resolved later.
            // Assigned, not put in `json!`, which would copy the edit through its serializer.
            // Each problem has at most one safe fix, so Auto Fix may apply any of them.
            let mut action = json!({ "title": title, "kind": "quickfix", "isPreferred": true });
            action["diagnostics"] = targets(fix, problems)
                .flat_map(|problem| {
                    let span = lines.span(problem.offset()..problem.end());
                    published.iter().filter(move |diagnostic| {
                        diagnostic["code"] == problem.rule().id() && diagnostic["range"] == span
                    })
                })
                .cloned()
                .collect();
            action["edit"] = workspace_edits(target, lines, fix.edits.iter().cloned());
            actions.push(action);
        }
    }
    if wants(FIX_ALL) {
        let mut action = json!({ "title": messages::text("lsp.fix-all"), "kind": FIX_ALL });
        if client.resolve {
            action["data"] = json!({ "uri": uri, "revision": document.revision });
        } else {
            action["edit"] = workspace_edit(target, lines, &all.text);
        }
        actions.push(action);
    }
    Value::Array(actions)
}

/// The problems among `problems`, sorted by offset, that `fix` targets. They can start after
/// it, as a trailing comma's is the bracket after it.
fn targets<'p>(
    fix: &'p jsonvet::Fix,
    problems: &'p [Problem],
) -> impl Iterator<Item = &'p Problem> {
    fix.problems().iter().flat_map(move |&at| {
        let from = problems.partition_point(|p| p.offset() < at);
        problems[from..]
            .iter()
            .take_while(move |p| p.offset() == at)
            .filter(move |p| p.rule() == fix.rule)
    })
}

/// Resolve fixing all, only for the same open document revision that listed it.
fn resolve_action(
    request: &Request,
    documents: &HashMap<String, Document>,
    client: &Client,
) -> Response {
    let params = &request.params;
    let data = params.get("data").and_then(|data| {
        params.get("title")?.as_str()?;
        let kind = params.get("kind")?.as_str()?;
        let uri = data.get("uri")?.as_str()?;
        let path = path_of(uri)?;
        let revision = data.get("revision")?.as_u64()?;
        (kind == FIX_ALL).then_some((uri, path, revision))
    });
    let Some((uri, path, revision)) = data else {
        return Response::new_err(
            request.id.clone(),
            ErrorCode::InvalidParams as i32,
            "invalid code action data".to_owned(),
        );
    };
    let Some(document) = documents.get(uri).filter(|d| revision == d.revision) else {
        return Response::new_err(
            request.id.clone(),
            ErrorCode::ContentModified as i32,
            "the document changed or was closed".to_owned(),
        );
    };
    let Some((_, fixed)) = fixes(document, &path, client) else {
        return Response::new_err(
            request.id.clone(),
            ErrorCode::RequestFailed as i32,
            "the code action is no longer available".to_owned(),
        );
    };
    let lines = Lines::new(&document.text, client.utf8);
    let target = (uri, document.version.as_ref().filter(|_| client.versioned));
    let mut action = params.clone();
    action["edit"] = workspace_edit(target, &lines, &fixed.text);
    Response::new_ok(request.id.clone(), action)
}

fn workspace_edit((uri, version): (&str, Option<&Value>), lines: &Lines<'_>, fixed: &str) -> Value {
    workspace_edits((uri, version), lines, edits(lines.text, fixed))
}

fn workspace_edits<'n>(
    (uri, version): (&str, Option<&Value>),
    lines: &Lines<'_>,
    edits: impl IntoIterator<Item = (Range<usize>, &'n str)>,
) -> Value {
    let edits: Vec<Value> = edits
        .into_iter()
        .map(|(span, new)| json!({ "range": lines.span(span), "newText": new }))
        .collect();
    match version {
        Some(version) => json!({ "documentChanges": [{
            "textDocument": { "uri": uri, "version": version }, "edits": edits,
        }]}),
        None => json!({ "changes": { uri: edits } }),
    }
}

/// The edits that format the document as `jsonvet fmt` would, or with `range`, only those
/// inside it, so the text outside stays as it is. `null` when the text cannot be formatted,
/// such as for a syntax error. `log` takes why it was not, or which objects kept their order.
fn formatting(
    path: &Path,
    lines: &Lines<'_>,
    range: Option<Range<usize>>,
    roots: &[PathBuf],
    log: &mut Option<String>,
) -> Value {
    let text = lines.text;
    let name = path.display();
    let setup = resolver(path, roots).and_then(|resolver| {
        format::setup(
            path,
            text,
            &Mutex::new(resolver),
            &editorconfig::Cache::default(),
        )
    });
    let (config, mut options) = match setup {
        Ok(setup) => setup,
        Err(message) => {
            *log = Some(format!("{name}: {message}"));
            return Value::Null;
        }
    };
    // Sorting moves members across the whole object, which a range cannot hold.
    options.sort_keys &= range.is_none();
    let formatted = match jsonvet::format_file(path, text, &config, &options) {
        Ok(formatted) => formatted,
        Err(error) => {
            *log = Some(format!("{name}: {}", format::refusal(&error)));
            return Value::Null;
        }
    };
    let notes: Vec<String> = formatted
        .unsorted
        .iter()
        .map(|at| {
            let why = messages::text("fmt.unsorted");
            format!("{name}:{}:{}: {why}", at.line, at.column)
        })
        .collect();
    *log = (!notes.is_empty()).then(|| notes.join("\n"));
    let formatted = formatted.text;
    let mut edits = edits(text, &formatted);
    if let Some(range) = range {
        let same = |edits: &[(Range<usize>, &str)]| {
            jsonvet::format_file(path, &apply(text, edits), &config, &options)
                .is_ok_and(|f| f.text == formatted)
        };
        edits = within(text, edits, &range, same);
    }
    edits
        .into_iter()
        .map(|(span, new)| json!({ "range": lines.span(span), "newText": new }))
        .collect()
}

/// The `edits` to `text` inside `range` that `same` says lead where all of them do. Some alone
/// could change the document, such as one that drops a comma the formatter moves past a comment
/// when the edit that adds it back is outside the range. Then only those that change white space
/// alone, if `same` takes them, else none.
fn within<'n>(
    text: &str,
    mut edits: Vec<(Range<usize>, &'n str)>,
    range: &Range<usize>,
    same: impl Fn(&[(Range<usize>, &'n str)]) -> bool,
) -> Vec<(Range<usize>, &'n str)> {
    // An insertion at the end of the range goes on the next line, which is not selected.
    edits.retain(|(span, _)| {
        range.start <= span.start
            && (span.end < range.end
                || span.end == range.end && (span.start < span.end || span.end == text.len()))
    });
    if !same(&edits) {
        edits.retain(|(span, new)| text[span.clone()].trim().is_empty() && new.trim().is_empty());
        if !same(&edits) {
            edits.clear();
        }
    }
    edits
}

/// `text` with `edits`, which are in order and do not overlap.
fn apply(text: &str, edits: &[(Range<usize>, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (span, new) in edits {
        out.push_str(&text[at..span.start]);
        out.push_str(new);
        at = span.end;
    }
    out.push_str(&text[at..]);
    out
}

/// How far ahead [`edits`] looks for the next token both texts share. The formatter changes
/// white space, and a few tokens: commas, quotes and a comment it moves past a colon.
const LOOKAHEAD: usize = 16;

/// The edits that turn `old` into `new`, in order, none overlapping, each as small as it can
/// be: a byte range of `old` and the text from `new` for it. The texts are split into tokens,
/// each of `{}[],:` and each run of other characters but white space, and the tokens they share
/// are kept, so a change in white space between two tokens is an edit of its own.
fn edits<'n>(old: &'n str, new: &'n str) -> Vec<(Range<usize>, &'n str)> {
    let (olds, news) = (tokens(old), tokens(new));
    let mut edits = Vec::new();
    let (mut i, mut j, mut old_at, mut new_at) = (0, 0, 0, 0);
    loop {
        let token = |tokens: &[Range<usize>], text: &'n str, at: usize| {
            tokens.get(at).map(|range| &text[range.clone()])
        };
        // The nearest pair of equal tokens, by how many tokens are skipped to reach it, where
        // the next two tokens also agree, else where only they do: `,` and `:` are common.
        let nearest = |run: usize| {
            (0..=2 * LOOKAHEAD).find_map(|skipped| {
                (0..=skipped).find_map(|k| {
                    let (x, y) = (i + k, j + skipped - k);
                    let agree = |n| token(&olds, old, x + n) == token(&news, new, y + n);
                    // Past the end of both, the tokens agree as `None`s: stop before that.
                    (x < olds.len() && (0..run).all(agree)).then_some((x, y))
                })
            })
        };
        let next = nearest(3).or_else(|| nearest(1));
        let old_end = next.map_or(old.len(), |(x, _)| olds[x].start);
        let new_end = next.map_or(new.len(), |(_, y)| news[y].start);
        let (gap, with) = (&old[old_at..old_end], &new[new_at..new_end]);
        if gap != with {
            let same = |x: &mut dyn Iterator<Item = (char, char)>| {
                x.take_while(|(c, d)| c == d)
                    .map(|(c, _)| c.len_utf8())
                    .sum::<usize>()
            };
            let head = same(&mut gap.chars().zip(with.chars()));
            let tail = same(&mut gap[head..].chars().rev().zip(with[head..].chars().rev()));
            let (mut start, mut end) = (old_at + head, old_end - tail);
            let (mut from, mut to) = (new_at + head, new_end - tail);
            // No position lies between the CR and LF of a line ending, so take in the CR or the
            // LF, which both texts share there.
            let splits = |at: usize| old[..at].ends_with('\r') && old[at..].starts_with('\n');
            if splits(start) {
                (start, from) = (start - 1, from - 1);
            }
            if splits(end) {
                (end, to) = (end + 1, to + 1);
            }
            edits.push((start..end, &new[from..to]));
        }
        let Some((x, y)) = next else { break };
        (old_at, new_at, i, j) = (olds[x].end, news[y].end, x + 1, y + 1);
    }
    edits
}

/// The byte ranges of the tokens of `text`, as [`edits`] splits it.
fn tokens(text: &str) -> Vec<Range<usize>> {
    #[cfg(test)]
    TOKENIZED_BYTES.set(TOKENIZED_BYTES.get() + text.len());
    let mut tokens: Vec<Range<usize>> = Vec::new();
    let mut joins = false;
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        if c.is_whitespace() {
            joins = false;
        } else if matches!(c, '{' | '}' | '[' | ']' | ',' | ':') {
            tokens.push(at..end);
            joins = false;
        } else if joins && let Some(last) = tokens.last_mut() {
            last.end = end;
        } else {
            tokens.push(at..end);
            joins = true;
        }
    }
    tokens
}

#[cfg(test)]
thread_local! {
    static TOKENIZED_BYTES: Cell<usize> = const { Cell::new(0) };
    static SCANS: Cell<usize> = const { Cell::new(0) };
    static CHECKS: Cell<usize> = const { Cell::new(0) };
}

/// A text's lines as the protocol counts them, ended by LF, CRLF or a lone CR, to turn byte
/// offsets into positions and back: in UTF-8 bytes, or else in UTF-16 units.
struct Lines<'t> {
    text: &'t str,
    starts: Vec<usize>,
    utf8: bool,
    /// Nearby offsets count on from these columns; the index bounds distant lookups.
    known: [Cell<(usize, usize)>; 2],
    index: RefCell<Utf16Index>,
    #[cfg(test)]
    counted: Cell<usize>,
}

impl<'t> Lines<'t> {
    fn new(text: &'t str, utf8: bool) -> Lines<'t> {
        let bytes = text.as_bytes();
        let mut starts = vec![0];
        for at in memchr::memchr2_iter(b'\n', b'\r', bytes) {
            if bytes[at] == b'\n' || bytes.get(at + 1) != Some(&b'\n') {
                starts.push(at + 1);
            }
        }
        // In ASCII, a UTF-16 unit is a byte.
        let utf8 = utf8 || text.is_ascii();
        let known = [Cell::new((0, 0)), Cell::new((0, 0))];
        Lines {
            text,
            starts,
            utf8,
            known,
            index: RefCell::default(),
            #[cfg(test)]
            counted: Cell::new(0),
        }
    }

    fn count(&self, from: usize, to: usize) -> usize {
        #[cfg(test)]
        self.counted.set(self.counted.get() + to.abs_diff(from));
        self.text
            .get(from..to)
            .map_or(0, |s| s.encode_utf16().count())
    }

    /// The UTF-16 units before byte `offset`.
    fn prefix(&self, offset: usize) -> usize {
        self.index.borrow_mut().at(self.text, offset)
    }

    /// The position of byte `offset`, a character boundary.
    fn position(&self, offset: usize) -> Value {
        let offset = offset.min(self.text.len());
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let start = self.starts[line];
        let character = if self.utf8 {
            offset - start
        } else {
            // The known place nearest before `offset` on its line, else the line's start; the
            // other one is kept.
            let near = self
                .known
                .iter()
                .filter(|k| (start..=offset).contains(&k.get().0));
            let (slot, (from, units)) = match near.max_by_key(|k| k.get().0) {
                Some(known) => (known, known.get()),
                None => (
                    self.known
                        .iter()
                        .min_by_key(|k| k.get().0)
                        .unwrap_or(&self.known[0]),
                    (start, 0),
                ),
            };
            let units = if offset - from <= 4096 {
                units + self.count(from, offset)
            } else {
                self.prefix(offset) - self.prefix(start)
            };
            slot.set((offset, units));
            units
        };
        json!({ "line": line, "character": character })
    }

    /// The range of the bytes `span`.
    fn span(&self, span: Range<usize>) -> Value {
        json!({ "start": self.position(span.start), "end": self.position(span.end) })
    }

    /// The byte offset of a position: past the end of its line, the end of the line, and inside
    /// a character, the end of the character.
    fn offset(&self, position: Option<&Value>) -> usize {
        let number = |key| {
            position
                .and_then(|p| p.get(key))
                .and_then(Value::as_u64)
                .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX))
        };
        let line = number("line");
        let Some(&start) = self.starts.get(line) else {
            return self.text.len();
        };
        let end = self.starts.get(line + 1).map_or(self.text.len(), |&next| {
            next - 1 - usize::from(self.text.as_bytes()[..next].ends_with(b"\r\n"))
        });
        let text = &self.text[start..end];
        let (mut wanted, mut at) = (number("character"), 0);
        // A character takes at least as many bytes as UTF-16 units, so the column lies at or
        // past the next `wanted` bytes, or inside the character they end in, which a column
        // inside a character takes whole.
        while wanted > 0 && at < text.len() {
            let mut next = (at + wanted).min(text.len());
            while !text.is_char_boundary(next) {
                next += 1;
            }
            let part = &text[at..next];
            wanted = wanted.saturating_sub(if self.utf8 {
                part.len()
            } else {
                // Every byte but a continuation byte starts a character, and a 4-byte
                // character takes two units.
                part.bytes().filter(|&b| b & 0xC0 != 0x80).count()
                    + part.bytes().filter(|&b| b >= 0xF0).count()
            });
            at = next;
        }
        start + at
    }

    /// The byte range of a range.
    fn range(&self, range: Option<&Value>) -> Range<usize> {
        let start = self.offset(range.and_then(|r| r.get("start")));
        let end = self.offset(range.and_then(|r| r.get("end")));
        start..end.max(start)
    }
}

/// The `file:` URI of the absolute path `path`, as [`path_of`] reads it back.
fn uri_of(path: &Path) -> String {
    uri_in(&path.to_string_lossy(), cfg!(windows))
}

/// The `file:` URI of the absolute path `path`, read as Windows writes it if `windows`.
fn uri_in(path: &str, windows: bool) -> String {
    let path = path.replace('\\', "/");
    let mut uri = "file://".to_owned();
    // `c:/x` is `/c:/x`, and the Windows share `//host/x` is `host/x`.
    let path = match path.strip_prefix("//") {
        Some(share) if windows => share,
        _ => {
            if !path.starts_with('/') {
                uri.push('/');
            }
            &path
        }
    };
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

/// The path a `file:` URI names, or `None` for any other.
fn path_of(uri: &str) -> Option<PathBuf> {
    path_in(uri, cfg!(windows)).map(PathBuf::from)
}

/// The path a `file:` URI names, as Windows writes it if `windows`, or `None` for any other.
fn path_in(uri: &str, windows: bool) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let at = rest.find('/')?;
    let (host, path) = rest.split_at(at);
    // Another host is a network share, which only Windows paths can name.
    let share = !host.is_empty() && host != "localhost";
    if share && !windows {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut iter = path.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let digit = |b: Option<u8>| char::from(b?).to_digit(16);
            let (high, low) = (digit(iter.next())?, digit(iter.next())?);
            bytes.push(u8::try_from(high * 16 + low).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if share {
        return Some(format!("\\\\{host}{}", path.replace('/', "\\")));
    }
    if windows {
        // `/c:/x` is `c:\x`.
        let path = path.strip_prefix('/').unwrap_or(&path);
        return Some(path.replace('/', "\\"));
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::{
        Event, FIX_ALL, Lines, apply, edits, outdated, path_in, path_of, serve, uri_in, uri_of,
        watch, within,
    };
    use lsp_server::{Connection, Message, Notification, Request, RequestId};
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    #[test]
    fn eager_code_actions_do_not_diff_the_document_for_each_fix() {
        let dir = folder("eager-actions-scaling");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n",
        )
        .expect("strict dialect");
        let path = dir.join("a.json");
        let uri = uri(&path);
        let client = super::Client {
            roots: vec![dir.clone()],
            utf8: false,
            versioned: false,
            hover_markup: super::HoverMarkup::Plaintext,
            resolve: false,
            max_problems: usize::MAX,
            downloads: super::Downloads::default(),
            schemas: Arc::default(),
        };
        for n in [100, 1_000] {
            let text = format!("[{}]", vec!["[0,]"; n].join(","));
            let document = super::Document {
                text,
                version: None,
                revision: 1,
                schemas: BTreeSet::new(),
                scans: super::Scans::default(),
            };
            let lines = Lines::new(&document.text, false);
            super::TOKENIZED_BYTES.set(0);
            let actions = super::code_actions(
                (&uri, &document),
                &path,
                &lines,
                (0..document.text.len(), &[]),
                &|_| true,
                &client,
            );
            assert_eq!(actions.as_array().map(Vec::len), Some(n + 1));
            eprintln!(
                "{n} eager fixes: {} bytes tokenized",
                super::TOKENIZED_BYTES.get()
            );
            let bound = 3 * document.text.len();
            assert!(
                super::TOKENIZED_BYTES.get() <= bound,
                "n={n}: {} > {bound}",
                super::TOKENIZED_BYTES.get()
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn code_actions_scan_a_revision_once_until_the_settings_change() {
        let dir = folder("scans-per-revision");
        let path = dir.join("a.jsonl");
        let file = uri(&path);
        let text = "\u{feff}{}\n";
        let client = super::Client {
            roots: vec![dir.clone()],
            utf8: false,
            versioned: false,
            hover_markup: super::HoverMarkup::Plaintext,
            resolve: true,
            max_problems: usize::MAX,
            downloads: super::Downloads::default(),
            schemas: Arc::default(),
        };
        let document = super::Document {
            text: text.to_owned(),
            version: None,
            revision: 1,
            schemas: BTreeSet::new(),
            scans: super::Scans::default(),
        };
        let lines = Lines::new(text, false);
        super::SCANS.set(0);
        for only in [[FIX_ALL; 2], ["quickfix"; 2], ["quickfix", FIX_ALL]] {
            let wants = |kind: &str| only.contains(&kind);
            let actions = super::code_actions(
                (&file, &document),
                &path,
                &lines,
                (0..1, &[]),
                &wants,
                &client,
            );
            assert_ne!(actions, json!([]));
        }
        assert_eq!(super::SCANS.get(), 1);
        // The server drops what it found when a settings file changes.
        let (mut client, _) = Client::start(&json!({}));
        client.open(&file, text);
        let fixes = |client: &mut Client| {
            let actions = client.request(
                "textDocument/codeAction",
                json!({ "textDocument": { "uri": file }, "range": range((0, 0), (0, 1)) }),
            );
            actions.as_array().expect("actions").len()
        };
        assert_eq!(fixes(&mut client), 2);
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { byte-order-mark = \"ignore\" }\n",
        )
        .expect("config");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&dir.join("jsonvet.toml")), "type": 2 }] }),
        );
        client.diagnostics();
        assert_eq!(fixes(&mut client), 0);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A client for calling the server's functions on this thread.
    fn local_client(dir: &Path) -> super::Client {
        super::Client {
            roots: vec![dir.to_owned()],
            utf8: false,
            versioned: false,
            hover_markup: super::HoverMarkup::Plaintext,
            resolve: true,
            max_problems: usize::MAX,
            downloads: super::Downloads::default(),
            schemas: Arc::default(),
        }
    }

    #[test]
    fn code_actions_reuse_the_config_and_problems_of_the_diagnostics() {
        let dir = folder("actions-after-diagnostics");
        let path = dir.join("a.jsonl");
        let file = uri(&path);
        let text = "\u{feff}{}\n";
        let client = local_client(&dir);
        let (_, _, scans) = super::diagnostics(&file, &path, text, &client);
        assert!(scans.problems.get().is_some_and(|p| !p.is_empty()));
        // Settings that cannot be used, written with no watch event: the revision keeps its own.
        std::fs::write(dir.join("jsonvet.toml"), "rules = 1\n").expect("config");
        let document = super::Document {
            text: text.to_owned(),
            version: None,
            revision: 1,
            schemas: BTreeSet::new(),
            scans,
        };
        let lines = Lines::new(text, false);
        let actions = super::code_actions(
            (&file, &document),
            &path,
            &lines,
            (0..1, &[]),
            &|_| true,
            &client,
        );
        assert_eq!(actions.as_array().map(Vec::len), Some(2));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_kept_schema_is_read_once_until_its_file_changes() {
        use crate::schema::select::KEPT_MISSES;
        let dir = folder("kept-schema");
        let schema = dir.join("s.json");
        std::fs::write(&schema, r#"{"properties":{"port":{"type":"integer"}}}"#).expect("schema");
        let path = dir.join("a.json");
        let file = uri(&path);
        let client = local_client(&dir);
        let errors = |port: &str| {
            let text = format!(r#"{{"$schema":"s.json","port":{port}}}"#);
            super::diagnostics(&file, &path, &text, &client).0.len()
        };
        KEPT_MISSES.set(0);
        for port in ["\"a\"", "\"b\"", "\"c\""] {
            assert_eq!(errors(port), 1);
        }
        assert_eq!(KEPT_MISSES.get(), 1);
        // Edited with no watch event: its length differs, so it is read again.
        std::fs::write(&schema, r#"{"properties":{"port":{"type":"string"}}}"#).expect("schema");
        assert_eq!(errors("\"d\""), 0);
        assert_eq!(KEPT_MISSES.get(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_settings_change_compiles_kept_schemas_again() {
        let dir = folder("kept-schema-settings");
        std::fs::write(dir.join("s.json"), r#"{type:"string"}"#).expect("schema");
        let (client, _) = Client::start(&json!({}));
        let file = uri(&dir.join("a.json"));
        let message = |diagnostics: &Value| diagnostics["diagnostics"][0]["message"].clone();
        let opened = client.open(&file, r#"{"$schema":"s.json"}"#);
        assert!(
            message(&opened).to_string().contains("is not of type"),
            "{opened}"
        );
        // In strict JSON the schema's unquoted key is an error.
        let config = dir.join("jsonvet.toml");
        let strict = "dialects = [{ files = \"s.json\", dialect = \"json\" }]\n";
        std::fs::write(&config, strict).expect("config");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&config), "type": 2 }] }),
        );
        let checked = client.diagnostics();
        assert!(
            message(&checked).to_string().contains("cannot be used"),
            "{checked}"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_document_whose_schema_cannot_be_used_keeps_its_fixes() {
        let dir = folder("unusable-schema-fixes");
        std::fs::write(dir.join("s.json"), "{").expect("schema");
        let config = "dialects = [{ files = \"a.json\", dialect = \"json\" }]\n\
            schemas = [{ files = \"a.json\", schema = \"s.json\" }]\n";
        std::fs::write(dir.join("jsonvet.toml"), config).expect("config");
        let (mut client, _) = Client::start(&json!({"textDocument":{"codeAction":{
            "dataSupport":true, "resolveSupport":{"properties":["edit"]},
        }}}));
        let file = uri(&dir.join("a.json"));
        let opened = client.open(&file, "[1,]");
        assert!(opened["diagnostics"][0].get("code").is_none(), "{opened}");
        let actions = client.request(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": file }, "range": range((0, 0), (0, 4)) }),
        );
        let kinds: Vec<_> = actions
            .as_array()
            .expect("actions")
            .iter()
            .map(|a| a["kind"].clone())
            .collect();
        assert_eq!(kinds, [json!("quickfix"), json!(FIX_ALL)]);
        let resolved = client.request("codeAction/resolve", actions[1].clone());
        assert!(resolved.get("edit").is_some(), "{resolved}");
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn code_actions_reuse_the_problems_of_the_diagnostics() {
        let dir = folder("actions-reuse-problems");
        let path = dir.join("a.jsonl");
        let file = uri(&path);
        let text = "\u{feff}{}\n";
        let client = local_client(&dir);
        let (_, _, scans) = super::diagnostics(&file, &path, text, &client);
        let document = super::Document {
            text: text.to_owned(),
            version: None,
            revision: 1,
            schemas: BTreeSet::new(),
            scans,
        };
        let lines = Lines::new(text, false);
        super::CHECKS.set(0);
        let actions = super::code_actions(
            (&file, &document),
            &path,
            &lines,
            (0..1, &[]),
            &|_| true,
            &client,
        );
        assert_eq!(actions.as_array().map(Vec::len), Some(2));
        assert_eq!(super::CHECKS.get(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_kept_schema_is_compiled_again_when_its_settings_change_unwatched() {
        let dir = folder("kept-schema-unwatched-settings");
        std::fs::write(dir.join("s.json"), r#"{type:"string"}"#).expect("schema");
        let path = dir.join("a.json");
        let file = uri(&path);
        let client = local_client(&dir);
        let message = || {
            let (diagnostics, ..) =
                super::diagnostics(&file, &path, r#"{"$schema":"s.json"}"#, &client);
            diagnostics[0]["message"].to_string()
        };
        assert!(message().contains("is not of type"));
        // In strict JSON the schema's unquoted key is an error. No watch event comes.
        let strict = "dialects = [{ files = \"s.json\", dialect = \"json\" }]\n";
        std::fs::write(dir.join("jsonvet.toml"), strict).expect("config");
        assert!(message().contains("cannot be used"), "{}", message());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_kept_schema_is_read_again_after_a_copy_that_keeps_its_time() {
        let dir = folder("kept-schema-same-time");
        let schema = dir.join("s.json");
        std::fs::write(&schema, r#"{"type":"string"}"#).expect("schema");
        let modified = std::fs::metadata(&schema)
            .and_then(|m| m.modified())
            .expect("time");
        let path = dir.join("a.json");
        let file = uri(&path);
        let client = local_client(&dir);
        let errors = || {
            super::diagnostics(&file, &path, r#"{"$schema":"s.json"}"#, &client)
                .0
                .len()
        };
        assert_eq!(errors(), 1);
        // The same length and modification time, as `rsync -t` leaves them: written beside the
        // schema and renamed over it, so the inode differs even when the change time does not,
        // as it may not within one clock tick of the first write.
        let copy = dir.join("s.json.tmp");
        std::fs::write(&copy, r#"{"type":"object"}"#).expect("schema");
        let file = std::fs::File::options()
            .write(true)
            .open(&copy)
            .expect("open");
        file.set_modified(modified).expect("time set");
        drop(file);
        std::fs::rename(&copy, &schema).expect("renamed");
        assert_eq!(errors(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn kept_schemas_go_with_the_last_document_using_them() {
        use crate::schema::select::{KEPT_MISSES, KeptSchemas, Schemas};
        let dir = folder("kept-schema-eviction");
        for name in ["s.json", "t.json"] {
            std::fs::write(dir.join(name), "true").expect("schema");
        }
        let kept = Arc::new(KeptSchemas::default());
        let settings = crate::settings::Settings::default();
        let load = |name: &str| {
            let path = dir.join(name);
            Schemas::for_editor(&kept)
                .get_under(&path, true, &settings, |admit| {
                    crate::schema::Schema::load(&path, &settings, true, admit)
                })
                .expect("schema");
        };
        KEPT_MISSES.set(0);
        load("s.json");
        load("t.json");
        // Spelled another way than the kept path.
        std::fs::create_dir_all(dir.join("x")).expect("folder");
        kept.retain(&BTreeSet::from([dir.join("x").join("..").join("s.json")]));
        load("s.json");
        assert_eq!(KEPT_MISSES.get(), 2);
        load("t.json");
        assert_eq!(KEPT_MISSES.get(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn problems_from_a_schema_check_are_reused_unless_it_stopped_at_a_syntax_error() {
        let dir = folder("schema-check-problems");
        std::fs::write(dir.join("s.json"), "true").expect("schema");
        let path = dir.join("a.json");
        let file = uri(&path);
        let client = local_client(&dir);
        let reused = |text: &str| {
            let (_, _, scans) = super::diagnostics(&file, &path, text, &client);
            assert!(scans.editor.get().is_some_and(Option::is_some), "a schema");
            scans.problems.get().is_some()
        };
        assert!(reused(r#"{"$schema":"s.json","a":1,"a":2}"#));
        assert!(!reused(r#"{"$schema":"s.json","a":}"#));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_check_is_not_run_again_for_hover() {
        use crate::schema::select::KEPT_MISSES;
        let dir = folder("failed-check-hover");
        std::fs::write(dir.join("s.json"), "{").expect("schema");
        let config = "schemas = [{ files = \"a.json\", schema = \"s.json\" }]\n";
        std::fs::write(dir.join("jsonvet.toml"), config).expect("config");
        let path = dir.join("a.json");
        let file = uri(&path);
        let client = local_client(&dir);
        let text = "{}";
        KEPT_MISSES.set(0);
        let (_, _, scans) = super::diagnostics(&file, &path, text, &client);
        assert_eq!(KEPT_MISSES.get(), 1);
        let document = super::Document {
            text: text.to_owned(),
            version: None,
            revision: 1,
            schemas: BTreeSet::new(),
            scans,
        };
        let params = json!({ "position": { "line": 0, "character": 1 } });
        let hover = super::assistance::answer(&document, &path, &params, &client, true);
        assert_eq!(hover, Value::Null);
        assert_eq!(KEPT_MISSES.get(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn closing_the_last_document_using_a_schema_forgets_it() {
        use crate::schema::select::{KEPT_MISSES, KeptSchemas, Schemas};
        let dir = folder("forget-closed-schemas");
        let schema = dir.join("s.json");
        std::fs::write(&schema, "true").expect("schema");
        let kept = KeptSchemas::default();
        let kept = Arc::new(kept);
        let settings = crate::settings::Settings::default();
        let load = || {
            Schemas::for_editor(&kept)
                .get_under(&schema, true, &settings, |admit| {
                    crate::schema::Schema::load(&schema, &settings, true, admit)
                })
                .expect("schema");
        };
        let mut documents = std::collections::HashMap::new();
        let document = |schemas| super::Document {
            text: "{}".to_owned(),
            version: None,
            revision: 1,
            schemas,
            scans: super::Scans::default(),
        };
        let mut kept_for = BTreeSet::new();
        KEPT_MISSES.set(0);
        load();
        // The open documents' schemas are as they were: nothing is dropped.
        super::forget_closed_schemas(&documents, &mut kept_for, &kept);
        load();
        assert_eq!(KEPT_MISSES.get(), 1, "unchanged");
        documents.insert("a".to_owned(), document(BTreeSet::from([schema.clone()])));
        super::forget_closed_schemas(&documents, &mut kept_for, &kept);
        load();
        assert_eq!(KEPT_MISSES.get(), 1, "still open");
        documents.insert("a".to_owned(), document(BTreeSet::new()));
        super::forget_closed_schemas(&documents, &mut kept_for, &kept);
        load();
        assert_eq!(KEPT_MISSES.get(), 2, "forgotten");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn eager_edits_match_individual_core_fixes() {
        let dir = folder("eager-action-edits");
        std::fs::write(dir.join("jsonvet.toml"), "dialects = [{ files = \"*.json\", dialect = \"json\" }, { files = \"*.jsonl\", dialect = \"jsonl\" }]\n").expect("dialects");
        for (name, text) in [
            ("a.json", "\u{feff}[[1,],\r\n[2,]\n]"),
            ("a.jsonl", "\u{feff}{\"é😀\":1}\r\n{\"a\":2}"),
            (
                "a.json5",
                "{a:1,\n// jsonvet-ignore duplicate-key\na:2,\r\nb:0}\n",
            ),
        ] {
            let path = dir.join(name);
            let uri = uri(&path);
            let config =
                super::config_for(&path, text, std::slice::from_ref(&dir)).expect("config");
            let expected = jsonvet::try_fix(text, &config, false, None).expect("fixes");
            for utf8 in [false, true] {
                for versioned in [false, true] {
                    let client = super::Client {
                        roots: vec![dir.clone()],
                        utf8,
                        versioned,
                        hover_markup: super::HoverMarkup::Plaintext,
                        resolve: false,
                        max_problems: usize::MAX,
                        downloads: super::Downloads::default(),
                        schemas: Arc::default(),
                    };
                    let document = super::Document {
                        text: text.to_owned(),
                        version: Some(json!(7)),
                        revision: 1,
                        schemas: BTreeSet::new(),
                        scans: super::Scans::default(),
                    };
                    let lines = Lines::new(text, utf8);
                    let actions = super::code_actions(
                        (&uri, &document),
                        &path,
                        &lines,
                        (0..text.len(), &[]),
                        &|kind| kind == "quickfix",
                        &client,
                    );
                    let actions = actions.as_array().expect("actions");
                    assert_eq!(actions.len(), expected.fixes.len());
                    for (action, fix) in actions.iter().zip(&expected.fixes) {
                        let edits = if versioned {
                            &action["edit"]["documentChanges"][0]["edits"]
                        } else {
                            &action["edit"]["changes"][&uri]
                        };
                        let edits = parse_edits_in(text, edits, utf8);
                        let expected = jsonvet::try_fix(text, &config, false, Some(&[fix.offset]))
                            .expect("one fix");
                        assert_eq!(
                            apply_owned(text, &edits),
                            expected.text,
                            "{name} {:?}",
                            fix.rule
                        );
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn alternating_related_positions_stay_exact() {
        // How much they count is bounded in the core crate's `Utf16Index` tests.
        let text = "é😀a".repeat(10_000);
        let lines = Lines::new(&text, false);
        for _ in 0..1_000 {
            for offset in [text.len(), 7 * 2_000, 7 * 9_000] {
                assert_eq!(
                    lines.position(offset),
                    json!({"line": 0, "character": offset / 7 * 4})
                );
            }
        }
    }

    /// A folder of its own for `test`, with an empty `jsonvet.toml`, so the user's own config
    /// file never applies.
    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("jsonvet-lsp-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        std::fs::write(dir.join("jsonvet.toml"), "").expect("written");
        dir
    }

    fn uri(path: &Path) -> String {
        let path = path.to_string_lossy().replace('\\', "/");
        let path = path.trim_start_matches('/');
        format!("file:///{}", path.replace(' ', "%20"))
    }

    /// A client on one end of an in-memory connection, with the server on a thread at the other.
    struct Client {
        connection: Connection,
        server: std::thread::JoinHandle<Result<bool, String>>,
        next: i32,
        /// The notifications a request's response came after.
        skipped: Vec<String>,
    }

    /// The next message from the server, failing rather than hanging when a broken server sends
    /// none.
    fn receive(connection: &Connection) -> Message {
        connection
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a message within 10 s")
    }

    /// The server's result once its connection closes, so a server that missed `exit` ends.
    fn finish(
        connection: Connection,
        server: std::thread::JoinHandle<Result<bool, String>>,
    ) -> Result<bool, String> {
        drop(connection);
        server.join().expect("no panic")
    }

    impl Client {
        fn start(capabilities: &Value) -> (Client, Value) {
            Client::start_with(json!({ "capabilities": capabilities }))
        }

        /// A client that sends `params` with its initialize request.
        fn start_with(params: Value) -> (Client, Value) {
            let (client, server) = Connection::memory();
            let server = std::thread::spawn(move || serve(&server));
            let mut client = Client {
                connection: client,
                server,
                next: 0,
                skipped: Vec::new(),
            };
            let result = client.request("initialize", params);
            client.notify("initialized", json!({}));
            (client, result)
        }

        fn request(&mut self, method: &str, params: Value) -> Value {
            self.try_request(method, params).expect("no error")
        }

        /// The result of a request, or the code of the error it got.
        fn try_request(&mut self, method: &str, params: Value) -> Result<Value, i32> {
            self.next += 1;
            let id = RequestId::from(self.next);
            let request = Request::new(id.clone(), method.to_owned(), params);
            self.connection
                .sender
                .send(Message::Request(request))
                .expect("sent");
            loop {
                match receive(&self.connection) {
                    Message::Response(response) if response.id == id => {
                        return response.response_result.map_err(|e| e.code);
                    }
                    Message::Notification(note) => self.skipped.push(note.method),
                    _ => {}
                }
            }
        }

        fn notify(&self, method: &str, params: Value) {
            let note = Notification::new(method.to_owned(), params);
            self.connection
                .sender
                .send(Message::Notification(note))
                .expect("sent");
        }

        /// The next diagnostics the server publishes.
        fn diagnostics(&self) -> Value {
            loop {
                if let Message::Notification(note) = receive(&self.connection)
                    && note.method == "textDocument/publishDiagnostics"
                {
                    return note.params;
                }
            }
        }

        fn open(&self, uri: &str, text: &str) -> Value {
            self.notify(
                "textDocument/didOpen",
                json!({ "textDocument": {
                    "uri": uri, "languageId": "json", "version": 1, "text": text,
                }}),
            );
            self.diagnostics()
        }

        fn stop(mut self) {
            assert_eq!(self.request("shutdown", Value::Null), Value::Null);
            self.notify("exit", Value::Null);
            assert_eq!(finish(self.connection, self.server), Ok(true));
        }
    }

    fn range(start: (u32, u32), end: (u32, u32)) -> Value {
        json!({
            "start": { "line": start.0, "character": start.1 },
            "end": { "line": end.0, "character": end.1 },
        })
    }

    #[test]
    fn local_schema_assistance_works_while_json5_is_incomplete() {
        let dir = folder("schema-assistance");
        let file = uri(&dir.join("a.json5"));
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties":{"theme":{"title":"Theme","description":"Colour scheme","enum":["dark","light"]}}}"#,
        )
        .expect("written");
        let (mut client, result) = Client::start(&json!({}));
        assert_eq!(result["capabilities"]["hoverProvider"], true);
        let text = "{$schema: 's.json', theme: 'da";
        client.open(&file, text);
        let ask = |client: &mut Client, method: &str, character: usize| {
            client.request(
                method,
                json!({"textDocument": {"uri": file}, "position": {"line": 0, "character": character}}),
            )
        };
        let items = ask(&mut client, "textDocument/completion", text.len());
        assert_eq!(items[0]["label"], r#""dark""#);
        assert_eq!(items[0]["textEdit"]["newText"], r#""dark""#);
        assert_eq!(items[0]["textEdit"]["range"], range((0, 27), (0, 30)));
        let hover = ask(&mut client, "textDocument/hover", 21);
        assert_eq!(hover["contents"]["value"], "Theme\n\nColour scheme");
        assert_eq!(hover["range"], range((0, 20), (0, 25)));
        client.stop();
        std::fs::remove_dir_all(dir).expect("removed");
    }

    #[test]
    fn schema_completion_preserves_surrounding_text_and_uses_the_mapped_schema() {
        let dir = folder("schema-completion");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = '*.jsonc', schema = 's.json' }]\n",
        )
        .expect("config");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties":{"theme":{},"taken":{},"accent":{}}}"#,
        )
        .expect("schema");
        std::fs::write(dir.join("other.json"), r#"{"properties":{"unused":{}}}"#).expect("schema");
        for utf8 in [false, true] {
            let capabilities = if utf8 {
                json!({"general": {"positionEncodings": ["utf-8"]}})
            } else {
                json!({})
            };
            let (mut client, result) = Client::start(&capabilities);
            assert_eq!(
                result["capabilities"]["completionProvider"]["triggerCharacters"],
                json!(["\"", "'", ":", ","])
            );
            for (index, (marked, expected)) in [
                (
                    r#"{"$schema":"other.json","😀":0,"\u0074h|":false,"taken":0}"#,
                    Some(r#"{"$schema":"other.json","😀":0,"theme":false,"taken":0}"#),
                ),
                (r#"{ "the|}"#, Some(r#"{ "theme": }"#)),
                (r#"{ "the|: 0}"#, Some(r#"{ "theme": 0}"#)),
                (
                    r#"{ "taken": 0, "theme": 1, |: false}"#,
                    Some(r#"{ "taken": 0, "theme": 1, "accent": false}"#),
                ),
                (r#"{ "taken": 0, "tak|": false}"#, None),
                (r#"{ "tak|", "taken": 0 }"#, None),
                (r#"{ /* "the|" */ }"#, None),
                (r#"{ // "the|"  "#, None),
            ]
            .into_iter()
            .enumerate()
            {
                let (before, after) = marked.split_once('|').expect("cursor");
                let text = format!("{before}{after}");
                let file = uri(&dir.join(format!("case-{index}.jsonc")));
                client.open(&file, &text);
                let lines = Lines::new(&text, utf8);
                let items = client.request(
                    "textDocument/completion",
                    json!({
                        "textDocument": {"uri": file}, "position": lines.position(before.len())
                    }),
                );
                if let Some(expected) = expected {
                    assert_eq!(items.as_array().map(Vec::len), Some(1), "{marked}: {items}");
                    let edit = &items[0]["textEdit"];
                    let span = lines.range(edit.get("range"));
                    assert!(span.start <= before.len() && before.len() <= span.end);
                    let mut edited = text;
                    edited.replace_range(span, edit["newText"].as_str().expect("edit"));
                    assert_eq!(edited, expected, "{marked}");
                } else {
                    assert!(items.is_null() || items == json!([]), "{marked}: {items}");
                }
            }
            client.stop();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    const NESTED_ASSISTANCE_SCHEMA: &str = r##"{
        "$defs":{"setting":{"$anchor":"setting","title":"Setting","description":"An option",
            "enum":["say \"hello\"","dark",false,4,null,{"a":1}]}},
        "properties":{
            "targets":{"additionalProperties":{"items":{"allOf":[
                {"properties":{"theme":{"$ref":"#setting"}}}
            ]}}}
        }
    }"##;

    #[test]
    fn schema_assistance_recovers_and_follows_local_refs_into_nested_maps() {
        let dir = folder("schema-completion-nested");
        let schema = dir.join("s.json");
        std::fs::write(&schema, NESTED_ASSISTANCE_SCHEMA).expect("schema");
        let (mut client, _) = Client::start(&json!({}));
        for (index, (marked, method, expected)) in [
            (
                "{$schema:'s.json', 'tar|: 'dark'}",
                "completion",
                Value::Null,
            ),
            (
                "{$schema:'s.json', targets:{dev:[{theme:'d|, 'other':0}]}}",
                "completion",
                Value::Null,
            ),
            ("{tar|, $schema:'s.json'}", "completion", json!(["targets"])),
            ("{ |, $schema:'s.json'}", "completion", json!(["targets"])),
            (
                "{targets:{dev:[{absent: , th|:false}]}, $schema:'s.json'}",
                "completion",
                json!(["theme"]),
            ),
            (
                "{targets:{dev:[{the|me:false}]}, $schema:'s.json'}",
                "hover",
                json!("Setting\n\nAn option"),
            ),
            (
                "{$schema:'s.json', targets:{dev:[{theme:'say \"he|'}]}}",
                "completion",
                json!([r#""say \"hello\"""#]),
            ),
            (
                "{$schema:'s.json', targets:{dev:[{theme: |}]}}",
                "completion",
                json!([
                    r#""say \"hello\"""#,
                    r#""dark""#,
                    "false",
                    "4",
                    "null",
                    r#"{"a":1}"#
                ]),
            ),
            (
                "{$schema:'s.json', targets:{dev:[{theme:'d|\\\nark'}]}}",
                "completion",
                Value::Null,
            ),
            (
                "{$schema:'https://example.invalid/s.json', targets:{dev:[{th|:false}]}}",
                "completion",
                Value::Null,
            ),
            (
                "{$schema:'../outside.json', targets:{dev:[{th|:false}]}}",
                "completion",
                Value::Null,
            ),
            (
                "{nested:{$schema:'s.json'}, tar|}",
                "completion",
                Value::Null,
            ),
            (
                "{$schema:'https://example.invalid/s.json', $schema:'s.json', tar|}",
                "completion",
                Value::Null,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (before, after) = marked.split_once('|').expect("cursor");
            let text = format!("{before}{after}");
            let file = uri(&dir.join(format!("case-{index}.json5")));
            client.open(&file, &text);
            let result = client.request(
                &format!("textDocument/{method}"),
                json!({
                    "textDocument": {"uri": file},
                    "position": Lines::new(&text, false).position(before.len())
                }),
            );
            let actual = if method == "hover" {
                result["contents"]["value"].clone()
            } else if let Some(items) = result.as_array() {
                json!(items.iter().map(|item| &item["label"]).collect::<Vec<_>>())
            } else {
                result
            };
            assert_eq!(actual, expected, "{marked}");
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_completion_uses_the_array_index_for_tuple_schemas() {
        let dir = folder("schema-tuple");
        let (mut client, _) = Client::start(&json!({}));
        for (dialect, slots) in [
            (
                "https://json-schema.org/draft/2020-12/schema",
                json!({"prefixItems":[{"enum":["first"]},{"enum":["second"]}], "items":{"enum":[3]}}),
            ),
            (
                "http://json-schema.org/draft-07/schema#",
                json!({"items":[{"enum":["first"]},{"enum":["second"]}], "additionalItems":{"enum":[3]}}),
            ),
        ] {
            let schema = json!({"$schema": dialect, "properties":{"array": slots}});
            std::fs::write(dir.join("s.json"), schema.to_string()).expect("schema");
            for (index, (prefix, expected)) in [
                ("[", r#""first""#),
                (r#"["first","#, r#""second""#),
                (r#"["first","second","#, "3"),
            ]
            .into_iter()
            .enumerate()
            {
                let draft = if dialect.ends_with('#') { "old" } else { "new" };
                let file = uri(&dir.join(format!("{draft}-{index}.jsonc")));
                let prefix = format!(r#"{{"$schema":"s.json","array":{prefix}"#);
                let text = format!("{prefix}]}}");
                client.open(&file, &text);
                let items = client.request("textDocument/completion", json!({
                    "textDocument": {"uri": file}, "position": {"line": 0, "character": prefix.len()}
                }));
                assert_eq!(items[0]["label"], expected, "{dialect}: {text}");
            }
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_assistance_refreshes_when_the_schema_changes_on_disk() {
        let dir = folder("schema-completion-refresh");
        let schema = dir.join("s.json");
        let file = uri(&dir.join("a.jsonc"));
        let (mut client, _) = Client::start(&json!({}));
        let ask = |client: &mut Client| {
            client.request(
                "textDocument/completion",
                json!({
                    "textDocument": {"uri": file}, "position": {"line": 0, "character": 23}
                }),
            )
        };
        std::fs::write(&schema, r#"{"properties":{"old":{}}}"#).expect("schema");
        client.open(&file, r#"{"$schema":"s.json",   }"#);
        assert_eq!(ask(&mut client)[0]["label"], "old");
        std::fs::write(&schema, r#"{"properties":{"new":{}}}"#).expect("schema edited");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({
                "changes": [{"uri": uri(&schema), "type": 2}]
            }),
        );
        client.diagnostics();
        assert_eq!(ask(&mut client)[0]["label"], "new");
        client.notify(
            "textDocument/didClose",
            json!({"textDocument": {"uri": file}}),
        );
        client.diagnostics();
        assert_eq!(ask(&mut client), Value::Null);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn incomplete_document_reuses_its_selection_and_loads_it_once() {
        let dir = folder("schema-completion-lazy");
        let schema = dir.join("s.json");
        let config = dir.join("jsonvet.toml");
        let file = uri(&dir.join("a.json"));
        let text = r#"{"$schema":"s.json","mode": }"#;
        let (mut client, _) = Client::start(&json!({}));
        std::fs::write(&schema, "not yet a schema").expect("schema");
        let diagnostics = client.open(&file, text);
        assert_eq!(
            diagnostics["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .len(),
            1
        );
        assert_eq!(diagnostics["diagnostics"][0]["code"], "syntax");

        std::fs::write(
            &config,
            "schemas = [{ files = '*.json', schema = 'other.json' }]\n",
        )
        .expect("config changed but not reported yet");
        std::fs::write(
            dir.join("other.json"),
            r#"{"properties":{"mode":{"enum":["other"]}}}"#,
        )
        .expect("configured schema");
        std::fs::write(
            &schema,
            r#"{"properties":{"mode":{"enum":["first"],"title":"First"}}}"#,
        )
        .expect("schema becomes usable before the first request");
        let ask =
            |client: &mut Client, method: &str, at: usize| {
                client.request(method, json!({
                "textDocument": {"uri": file}, "position": Lines::new(text, false).position(at),
            }))
            };
        assert_eq!(
            ask(&mut client, "textDocument/completion", text.len() - 1)[0]["label"],
            r#""first""#
        );
        std::fs::write(
            &schema,
            r#"{"properties":{"mode":{"enum":["second"],"title":"Second"}}}"#,
        )
        .expect("schema edit not reported yet");
        let key = text.find("mode").expect("key");
        assert_eq!(
            ask(&mut client, "textDocument/hover", key)["contents"]["value"],
            "First"
        );

        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({
                "changes": [{"uri": uri(&config), "type": 1}],
            }),
        );
        client.diagnostics();
        assert_eq!(
            ask(&mut client, "textDocument/completion", text.len() - 1)[0]["label"],
            r#""other""#
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_deferred_schema_must_still_be_inside_the_workspace_when_it_loads() {
        let dir = folder("schema-deferred-confinement");
        let workspace = dir.join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        let schema = workspace.join("s.json");
        let outside = dir.join("other.json");
        std::fs::write(&schema, "{}").expect("schema");
        std::fs::write(&outside, r#"{"properties":{"mode":{"enum":["other"]}}}"#)
            .expect("outside schema");
        let (mut client, _) = Client::start_with(json!({
            "rootUri": uri_of(&workspace),
            "capabilities": {}
        }));
        let file = uri(&workspace.join("a.json"));
        let text = r#"{"$schema":"s.json","mode": }"#;
        client.open(&file, text);
        std::fs::remove_file(&schema).expect("remove original schema");
        std::os::unix::fs::symlink(&outside, &schema).expect("retarget schema path");
        let result = client.request(
            "textDocument/completion",
            json!({
                "textDocument": {"uri": file}, "position": {"line": 0, "character": text.len() - 1},
            }),
        );
        assert_eq!(result, Value::Null);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_queries_agree_on_ref_siblings_by_draft() {
        let dir = folder("schema-ref-siblings");
        let (mut client, _) = Client::start(&json!({}));
        for (draft, expected_title, expected_values) in [
            (
                "http://json-schema.org/draft-07/schema#",
                "Referenced",
                json!(["\"a\"", "\"b\""]),
            ),
            (
                "https://json-schema.org/draft/2020-12/schema",
                "Sibling\n\n---\n\nReferenced",
                json!(["\"b\""]),
            ),
        ] {
            let schema = json!({
                "$schema": draft,
                "definitions": {"options": {"title": "Referenced", "enum": ["a", "b"]}},
                "properties": {"mode": {"$ref": "#/definitions/options", "title": "Sibling", "enum": ["b"]}}
            });
            std::fs::write(dir.join("s.json"), schema.to_string()).expect("schema");
            let file = uri(&dir.join(if draft.ends_with('#') {
                "old.json"
            } else {
                "new.json"
            }));
            let text = r#"{"$schema":"s.json","mode": }"#;
            client.open(&file, text);
            let ask = |client: &mut Client, method: &str, character: usize| {
                client.request(method, json!({
                    "textDocument": {"uri": file}, "position": {"line": 0, "character": character},
                }))
            };
            let hover = ask(
                &mut client,
                "textDocument/hover",
                text.find("mode").expect("key"),
            );
            assert_eq!(hover["contents"]["value"], expected_title, "{draft}");
            let completions = ask(&mut client, "textDocument/completion", text.len() - 1);
            let items = completions.as_array().expect("completions");
            assert_eq!(
                json!(items.iter().map(|item| &item["label"]).collect::<Vec<_>>()),
                expected_values,
                "{draft}"
            );
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_review_keeps_edits_local_and_matches_bare_enum_values() {
        let dir = folder("review-edits");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties":{"theme":{"enum":["dark","urn:one","urn:two"]},"field:kind":{},"note":{}}}"#,
        )
        .expect("schema");
        let (mut client, _) = Client::start(&json!({}));
        for (i, (marked, edit, trailing)) in [
            ("'th|: ':dark'}", None, ""),
            ("'th|: [':dark']}", None, ""),
            ("theme:'d|, ',other':0}", None, ""),
            ("'th|': ':dark'}", Some("\"theme\""), ": ':dark'}"),
            ("theme:'d|', ',other':0}", Some("\"dark\""), ", ',other':0}"),
            ("theme: da|}", Some("\"dark\""), "}"),
            ("theme: 'urn|:one'}", Some("\"urn:one\""), "}"),
            ("'fi|eld:kind': 1}", Some("\"field:kind\""), ": 1}"),
            (
                "'fi|eld:old': 1, note:}",
                Some("\"field:kind\""),
                ": 1, note:}",
            ),
            ("theme:'urn|:ol', note:}", Some("\"urn:one\""), ", note:}"),
            (
                r#""th|":0,"note":"theme":1}"#,
                Some("\"theme\""),
                r#":0,"note":"theme":1}"#,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (before, after) = marked.split_once('|').expect("cursor");
            let before = format!("{{$schema:'s.json', {before}");
            let text = format!("{before}{after}");
            let file = uri(&dir.join(format!("case-{i}.json5")));
            client.open(&file, &text);
            let result = client.request("textDocument/completion", json!({
                "textDocument": {"uri": file}, "position": {"line": 0, "character": before.len()}
            }));
            assert_eq!(
                result[0]["textEdit"]["newText"].as_str(),
                edit,
                "{marked}: {result}"
            );
            if marked.starts_with("theme:") && edit.is_some() {
                assert_eq!(result[0]["kind"], 12);
            }
            if let Some(expected) = edit {
                let span = Lines::new(&text, false).range(result[0]["textEdit"].get("range"));
                assert_eq!(&text[span.end..], trailing, "{marked}: {expected}");
            }
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_completion_inserts_a_key_before_an_existing_member() {
        let dir = folder("schema-key-insertion");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties":{"theme":{},"size":{}}}"#,
        )
        .expect("schema");
        let (mut client, _) = Client::start(&json!({}));
        for (extension, key, newline) in [
            ("json", "\"th|\"", "\n"),
            ("jsonc", "\"th|\"", "\r\n"),
            ("jwcc", "\"th|\"", "\n"),
            ("json5", "th|", "\n"),
        ] {
            let (before, after) = key.split_once('|').expect("cursor");
            let opening = format!("{{\"$schema\":\"s.json\",{newline}  ");
            let rest = format!("{newline}  \"size\": 1{newline}}}");
            let mut text = format!("{opening}{before}{after}{rest}");
            let file = uri(&dir.join(format!("a.{extension}")));
            client.open(&file, &text);
            let lines = Lines::new(&text, false);
            let result = client.request(
                "textDocument/completion",
                json!({
                    "textDocument": {"uri": file},
                    "position": lines.position(opening.len() + before.len())
                }),
            );
            assert_eq!(result[0]["label"], "theme", "{extension}: {result}");
            let edit = &result[0]["textEdit"];
            let span = lines.range(edit.get("range"));
            text.replace_range(span, edit["newText"].as_str().expect("edit"));
            assert_eq!(text, format!("{opening}\"theme\": {rest}"));
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_completion_does_not_treat_false_alternatives_as_unconstrained() {
        let dir = folder("schema-false-alternative");
        let mut client = Client::start(&json!({})).0;
        for keyword in ["anyOf", "oneOf"] {
            std::fs::write(
                dir.join("s.json"),
                json!({"properties":{"mode":{"allOf":[
                    {"enum":["a","b"]},
                    {(keyword):[false,{"enum":["b"]}]}
                ]}}})
                .to_string(),
            )
            .expect("schema");
            let text = r#"{"$schema":"s.json","mode": }"#;
            let file = uri(&dir.join(format!("{keyword}.json")));
            client.open(&file, text);
            let items = client.request(
                "textDocument/completion",
                json!({
                    "textDocument": {"uri": file},
                    "position": Lines::new(text, false).position(text.len() - 1)
                }),
            );
            let labels: Vec<_> = items
                .as_array()
                .expect("items")
                .iter()
                .map(|item| &item["label"])
                .collect();
            assert_eq!(labels, [&json!("\"b\"")], "{keyword}");
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn object_enum_completion_ranks_values_by_known_siblings_without_hiding_any() {
        let dir = folder("schema-object-enum");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = '*.json5', schema = 's.json' }]\n",
        )
        .expect("config");
        std::fs::write(
            dir.join("s.json"),
            r#"{
                "allOf": [{"enum": [
                    {"tier": 16, "mode": "remote", "v": 1},
                    {"tier": 1, "mode": "local", "v": 1},
                    {"tier": 1, "mode": "other", "v": 1}
                ]}],
                "properties": {"mode": {"enum": ["local", "remote", "other"]}}
            }"#,
        )
        .expect("schema");
        let (mut client, _) = Client::start(&json!({}));
        // `*` marks the preselected value, `-` a value the other members rule out.
        let pad = format!("pad: ['{}']", "x".repeat(17_000));
        let all = &["local", "remote", "other"][..];
        let tier_1 = &["local*", "other", "remote-"][..];
        for (index, (marked, expected)) in [
            ("{mode: |}".to_owned(), all),
            (
                "{tier: 0x10, mode: |}".to_owned(),
                &["remote*", "local-", "other-"],
            ),
            ("{mode: |, tier: 1}".to_owned(), tier_1),
            ("{tier: 1, mode: |'remote'}".to_owned(), tier_1),
            ("{tier: 1.0, mode: |}".to_owned(), tier_1),
            ("{mode: |, tier: }".to_owned(), all),
            ("{tier: 9, mode: |}".to_owned(), all),
            ("{v: 1, mode: |}".to_owned(), all),
            ("{tier: 1, tier: 16, mode: |}".to_owned(), all),
            // A typed prefix still reaches a value the siblings rule out.
            ("{tier: 1, mode: 'rem|'}".to_owned(), &["remote-"]),
            // Only direct scalar members count, and lossy text is no evidence.
            ("{x: {tier: 1}, mode: |}".to_owned(), all),
            (r"{tier: 1, v: '\uD800', mode: |}".to_owned(), tier_1),
            (r"{tier: 1, '\uD800': 2, mode: |}".to_owned(), tier_1),
            // Text a syntax error or the context window hides can only reorder, never hide.
            ("{tier: 1, x: , tier: 16, mode: |}".to_owned(), tier_1),
            (format!("{{mode: |, tier: 1, {pad}}}"), all),
            (format!("{{tier: 1, {pad}, mode: |}}"), all),
        ]
        .into_iter()
        .enumerate()
        {
            let (before, after) = marked.split_once('|').expect("cursor");
            let file = uri(&dir.join(format!("case-{index}.json5")));
            client.open(&file, &format!("{before}{after}"));
            let result = client.request("textDocument/completion", json!({
                "textDocument": {"uri": file}, "position": {"line": 0, "character": before.len()},
            }));
            let items = result.as_array().expect("completions");
            let values: Vec<_> = items
                .iter()
                .map(|item| {
                    let label = item["label"].as_str().expect("label").trim_matches('"');
                    let mark = match (&item["preselect"], &item["detail"]) {
                        (Value::Bool(true), Value::Null) => "*",
                        (Value::Null, Value::String(_)) => "-",
                        (Value::Null, Value::Null) => "",
                        _ => panic!("{item}"),
                    };
                    format!("{label}{mark}")
                })
                .collect();
            assert_eq!(values, expected, "{marked:.60}: {result:.300}");
            let order: Vec<_> = items.iter().map(|item| item["sortText"].as_str()).collect();
            assert!(
                order.windows(2).all(|pair| pair[0] < pair[1]),
                "{marked:.60}"
            );
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn object_enum_ranking_stops_at_the_work_budget_and_keeps_every_value() {
        let dir = folder("schema-object-enum-budget");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = '*.json5', schema = 's.json' }]\n",
        )
        .expect("config");
        // 1,000 entries checked against 1,000 siblings exceed the 1,000,000 work units.
        let keys: serde_json::Map<_, _> = (0..1000).map(|i| (format!("k{i}"), json!(0))).collect();
        let mut fitting = keys.clone();
        fitting.insert("mode".into(), json!("a"));
        let mut entries = vec![Value::Object(fitting)];
        entries.extend((1..1000).map(|_| json!({"mode": "b"})));
        std::fs::write(dir.join("s.json"), json!({"enum": entries}).to_string()).expect("schema");
        let members: Vec<_> = keys.keys().map(|key| format!("{key}: 0")).collect();
        let before = format!("{{{}, mode: ", members.join(", "));
        let (mut client, _) = Client::start(&json!({}));
        let file = uri(&dir.join("a.json5"));
        client.open(&file, &format!("{before}}}"));
        let result = client.request(
            "textDocument/completion",
            json!({
                "textDocument": {"uri": file}, "position": {"line": 0, "character": before.len()},
            }),
        );
        let items = result.as_array().expect("completions");
        let labels: Vec<_> = items.iter().map(|item| &item["label"]).collect();
        assert_eq!(labels, [&json!("\"a\""), &json!("\"b\"")]);
        assert!(
            items.iter().all(|item| item.get("preselect").is_none()),
            "{result}"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn enum_completion_works_outside_any_object() {
        let dir = folder("schema-root-enum");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = '*.json5', schema = 's.json' }]\n",
        )
        .expect("config");
        std::fs::write(
            dir.join("s.json"),
            r#"{"anyOf": [{"enum": ["x", "y"]}, {"items": {"enum": [1, 2]}}]}"#,
        )
        .expect("schema");
        let (mut client, _) = Client::start(&json!({}));
        for (index, (marked, expected)) in [("|", &["\"x\"", "\"y\""][..]), ("[1, |]", &["1", "2"])]
            .into_iter()
            .enumerate()
        {
            let (before, after) = marked.split_once('|').expect("cursor");
            let file = uri(&dir.join(format!("case-{index}.json5")));
            client.open(&file, &format!("{before}{after}"));
            let result = client.request("textDocument/completion", json!({
                "textDocument": {"uri": file}, "position": {"line": 0, "character": before.len()},
            }));
            let labels: Vec<_> = result
                .as_array()
                .expect("completions")
                .iter()
                .map(|item| item["label"].as_str().expect("label"))
                .collect();
            assert_eq!(labels, expected, "{marked}: {result}");
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_review_combines_enum_constraints_and_negotiates_coherent_hover() {
        let dir = folder("review-combinators");
        std::fs::write(
            dir.join("s.json"),
            r#"{
            "allOf":[{"properties":{"mode":{"enum":[1,"shared","alpha"]}}}],
            "properties":{"mode":{"anyOf":[
                {"title":"*Alpha*","enum":[1.0,"shared","beta"]},
                {"description":"Only in the other branch","enum":["gamma"]}
            ]}}
        }"#,
        )
        .expect("schema");
        let text = "{$schema:'s.json', mode: }";
        let file = uri(&dir.join("a.json5"));
        for (formats, kind, expected) in [
            (
                json!(["markdown"]),
                "markdown",
                "\\*Alpha\\*\n\n---\n\nOnly in the other branch",
            ),
            (
                json!(["plaintext", "markdown"]),
                "plaintext",
                "*Alpha*\n\n---\n\nOnly in the other branch",
            ),
        ] {
            let (mut client, _) = Client::start(&json!({
                "textDocument": {"hover": {"contentFormat": formats}}
            }));
            client.open(&file, text);
            let ask = |client: &mut Client, method: &str, at: usize| {
                client.request(
                    method,
                    json!({
                        "textDocument": {"uri": file}, "position": {"line": 0, "character": at}
                    }),
                )
            };
            let items = ask(&mut client, "textDocument/completion", text.len() - 1);
            let labels: Vec<_> = items
                .as_array()
                .expect("items")
                .iter()
                .map(|v| &v["label"])
                .collect();
            assert!(
                labels == [&json!("1"), &json!("\"shared\"")]
                    || labels == [&json!("1.0"), &json!("\"shared\"")],
                "{labels:?}"
            );
            let hover = ask(
                &mut client,
                "textDocument/hover",
                text.find("mode").expect("key") + 1,
            );
            assert_eq!(hover["contents"], json!({"kind": kind, "value": expected}));
            client.stop();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn diagnostics_come_on_open_and_change_and_go_on_close() {
        let dir = folder("diagnostics");
        let file = uri(&dir.join("a.json"));
        let (client, result) = Client::start(&json!({}));
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        let published = client.open(&file, "{\"a\": 1, \"a\": 2}");
        assert_eq!(published["uri"], file.as_str());
        let diagnostic = &published["diagnostics"][0];
        assert_eq!(diagnostic["code"], "duplicate-key");
        assert_eq!(diagnostic["severity"], 1);
        assert_eq!(diagnostic["message"], "duplicate key $.a");
        assert_eq!(diagnostic["range"], range((0, 9), (0, 12)));
        let related = &diagnostic["relatedInformation"][0];
        assert_eq!(related["location"]["range"], range((0, 1), (0, 2)));
        assert_eq!(related["message"], "first copy");
        let published = client.open(&uri(&dir.join("b.json")), "[1, 2\n");
        let related = &published["diagnostics"][0]["relatedInformation"][0];
        assert_eq!(related["location"]["range"], range((0, 0), (0, 1)));
        assert_eq!(related["message"], "opened here");
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 2 },
                "contentChanges": [{ "text": "{\"a\": 1}" }],
            }),
        );
        let published = client.diagnostics();
        assert_eq!(published["version"], 2);
        assert_eq!(published["diagnostics"], json!([]));
        client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": file } }),
        );
        assert_eq!(client.diagnostics()["diagnostics"], json!([]));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recovered_syntax_diagnostics_use_utf16_ranges() {
        let dir = folder("recovered-syntax");
        let (client, result) = Client::start(&json!({}));
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        let published = client.open(&uri(&dir.join("a.json")), r#"["😀", ?, 7, ?]"#);
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 2);
        for (diagnostic, column) in diagnostics.iter().zip([7, 13]) {
            assert_eq!(diagnostic["code"], "syntax");
            assert_eq!(diagnostic["range"], range((0, column), (0, column + 1)));
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_unsaved_jsonc_modeline_applies_to_diagnostics_fixes_and_formatting() {
        let dir = folder("jsonc-modeline");
        let file = uri(&dir.join("a.json"));
        let (mut client, _) = Client::start(&json!({}));
        let text = "// -*- jsonc -*-\n[1,]";
        let published = client.open(&file, text);
        assert_eq!(published["diagnostics"][0]["code"], "syntax");
        let actions = client.request(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": file }, "range": range((1, 2), (1, 3)),
                "context": { "only": ["quickfix"] } }),
        );
        assert_eq!(actions.as_array().map(Vec::len), Some(1));
        assert_eq!(
            client.request(
                "textDocument/formatting",
                json!({ "textDocument": { "uri": file }, "options": {} }),
            ),
            Value::Null
        );
        client.notify(
            "textDocument/didChange",
            json!({ "textDocument": { "uri": file, "version": 2 },
                "contentChanges": [{ "text": "[1,]" }] }),
        );
        assert_eq!(client.diagnostics()["diagnostics"], json!([]));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_diagnostic_is_published() {
        let dir = folder("all-diagnostics");
        let (client, _) = Client::start(&json!({}));
        let text = "{\"a\":1,\"a\":2}\n".repeat(5_001);
        let published = client.open(&uri(&dir.join("a.jsonl")), &text);
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 5_001);
        assert!(diagnostics.iter().all(|d| d["code"] == "duplicate-key"));
        std::fs::write(
            dir.join("s.json"),
            r##"{"$defs":{"root":{"type":"string"}},"$ref":"#/$defs/root"}"##,
        )
        .expect("schema");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = \"*.jsonl\", schema = \"s.json\" }]\n",
        )
        .expect("config");
        let published = client.open(&uri(&dir.join("with-schema.jsonl")), &text);
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 10_002);
        assert_eq!(
            diagnostics.last().expect("last diagnostic")["code"],
            "schema"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quick_fixes_come_with_their_edits_and_fixing_all_is_resolved_on_demand() {
        let dir = folder("lazy-actions");
        for versioned in [false, true] {
            let (mut client, result) = Client::start(&json!({
                "textDocument": { "codeAction": {
                    "dataSupport": true, "resolveSupport": { "properties": ["edit"] },
                }},
                "workspace": { "workspaceEdit": { "documentChanges": versioned } },
            }));
            assert_eq!(
                result["capabilities"]["codeActionProvider"]["resolveProvider"],
                true
            );
            for count in [1, 1_000] {
                let text = format!("[{}0]", "[0,],".repeat(count));
                let file = uri(&dir.join("a.jsonc"));
                client.open(&file, &text);
                let actions = client.request(
                    "textDocument/codeAction",
                    json!({
                        "textDocument": { "uri": file },
                        "range": range((0, 0), (0, u32::try_from(text.len()).expect("small text"))),
                    }),
                );
                let actions = actions.as_array().expect("actions");
                assert_eq!(actions.len(), count + 1);
                assert!(actions[..count].iter().all(|a| a.get("data").is_none()));
                assert!(actions[count].get("edit").is_none());
                let edits_of = |action: &Value| {
                    let edits = if versioned {
                        let edit = &action["edit"]["documentChanges"][0];
                        assert_eq!(edit["textDocument"], json!({ "uri": file, "version": 1 }));
                        &edit["edits"]
                    } else {
                        &action["edit"]["changes"][&file]
                    };
                    apply_owned(&text, &parse_edits(&text, edits))
                };
                for index in [0, count - 1] {
                    let at = 3 + 5 * index;
                    let expected = format!("{}{}", &text[..at], &text[at + 1..]);
                    assert_eq!(edits_of(&actions[index]), expected);
                }
                let resolved = client.request("codeAction/resolve", actions[count].clone());
                assert_eq!(resolved["title"], actions[count]["title"]);
                assert_eq!(resolved["kind"], actions[count]["kind"]);
                assert_eq!(resolved["data"], actions[count]["data"]);
                assert_eq!(edits_of(&resolved), text.replace(",]", "]"));
                let mut all = actions[count].clone();
                all["data"]["offset"] = Value::Null;
                let resolved = client.request("codeAction/resolve", all);
                assert!(resolved.get("edit").is_some());
            }
            client.stop();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clients_without_edit_resolution_get_every_edit_immediately() {
        let dir = folder("eager-actions");
        for capabilities in [
            json!({}),
            json!({"textDocument":{"codeAction":{"dataSupport":true}}}),
            json!({"textDocument":{"codeAction":{"resolveSupport":{"properties":["edit"]}}}}),
            json!({"textDocument":{"codeAction":{"dataSupport":true,"resolveSupport":{"properties":["command"]}}}}),
        ] {
            let (mut client, _) = Client::start(&capabilities);
            let file = uri(&dir.join("a.jsonc"));
            let text = format!("[{}0]", "[0,],".repeat(21));
            client.open(&file, &text);
            let actions = client.request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": file }, "range": range((0, 0), (0, 106)),
                }),
            );
            let actions = actions.as_array().expect("actions");
            assert_eq!(actions.len(), 22);
            assert!(
                actions
                    .iter()
                    .all(|a| a.get("edit").is_some() && a.get("data").is_none())
            );
            client.stop();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolved_quick_fixes_have_the_eager_edits() {
        // One mixed-line-endings fix rewrites every minority line ending: several edits, past
        // an astral character, with a lone CR.
        let dir = folder("resolve-like-eager");
        let file = uri(&dir.join("a.jsonc"));
        let text = "[\n\"😀\",\r\n1,\r2,\r\n3,]";
        let resolving = json!({"textDocument":{"codeAction":{
            "dataSupport":true, "resolveSupport":{"properties":["edit"]},
        }}});
        let mut edits = Vec::new();
        for capabilities in [json!({}), resolving] {
            let (mut client, _) = Client::start(&capabilities);
            client.open(&file, text);
            let actions = client.request(
                "textDocument/codeAction",
                json!({ "textDocument": { "uri": file }, "range": range((0, 0), (4, 3)) }),
            );
            let actions = actions.as_array().expect("actions").clone();
            let quick: Vec<Value> = actions
                .into_iter()
                .filter(|a| a["kind"] == "quickfix")
                .map(|a| match a.get("edit") {
                    Some(edit) => edit.clone(),
                    None => client.request("codeAction/resolve", a)["edit"].clone(),
                })
                .collect();
            edits.push(quick);
            client.stop();
        }
        assert_eq!(edits[0].len(), 2, "{:?}", edits[0]);
        assert!(
            edits[0]
                .iter()
                .any(|e| e["changes"][&file].as_array().is_some_and(|e| e.len() > 1))
        );
        assert_eq!(edits[0], edits[1]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolving_actions_rejects_malformed_stale_and_closed_documents() {
        let dir = folder("resolve-validation");
        let (mut client, _) = Client::start(&json!({"textDocument":{"codeAction":{
            "dataSupport":true, "resolveSupport":{"properties":["edit"]},
        }}}));
        let file = uri(&dir.join("a.jsonl"));
        client.open(&file, "\u{feff}{}\n");
        let actions = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": file }, "range": range((0, 0), (0, 3)),
            }),
        );
        let action = actions
            .as_array()
            .and_then(|a| a.last())
            .expect("fix all")
            .clone();
        assert_eq!(action["kind"], FIX_ALL);
        for malformed in [
            Value::Null,
            // Quick fixes come with their edits, so none is resolved.
            json!({"title":"Fix", "kind":"quickfix", "data":{"uri":file,"revision":action["data"]["revision"],"offset":0}}),
            json!({"title":"Fix", "kind":"quickfix", "data":{"uri":file,"revision":action["data"]["revision"]}}),
            json!({"title":"Fix", "kind":"source.fixAll.jsonvet", "data":{"uri":"https://example.org/a.jsonl","revision":action["data"]["revision"]}}),
            json!({"title":"Fix", "kind":"source.fixAll.jsonvet", "data":{"uri":file,"revision":true}}),
        ] {
            assert_eq!(
                client.try_request("codeAction/resolve", malformed),
                Err(-32602)
            );
        }
        // The revision's fixes stay until a watched settings file changes.
        let config_changed = |client: &mut Client| {
            client.notify(
                "workspace/didChangeWatchedFiles",
                json!({ "changes": [{ "uri": uri(&dir.join("jsonvet.toml")), "type": 2 }] }),
            );
            client.diagnostics();
        };
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { byte-order-mark = \"ignore\" }\n",
        )
        .expect("updated config");
        assert!(
            client
                .try_request("codeAction/resolve", action.clone())
                .is_ok()
        );
        config_changed(&mut client);
        assert_eq!(
            client.try_request("codeAction/resolve", action.clone()),
            Err(-32803)
        );
        std::fs::write(dir.join("jsonvet.toml"), "rules = 1\n").expect("invalid config");
        config_changed(&mut client);
        assert_eq!(
            client.try_request("codeAction/resolve", action.clone()),
            Err(-32803)
        );
        std::fs::write(dir.join("jsonvet.toml"), "").expect("restored config");
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {"uri":file,"version":2}, "contentChanges":[{"text":"\u{feff}{}\n"}],
            }),
        );
        client.diagnostics();
        assert_eq!(
            client.try_request("codeAction/resolve", action.clone()),
            Err(-32801)
        );
        client.notify(
            "textDocument/didClose",
            json!({"textDocument":{"uri":file}}),
        );
        client.diagnostics();
        assert_eq!(
            client.try_request("codeAction/resolve", action.clone()),
            Err(-32801)
        );
        client.open(&file, "\u{feff}{}\n");
        assert_eq!(
            client.try_request("codeAction/resolve", action),
            Err(-32801)
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_summaries_are_not_error_diagnostics() {
        let dir = folder("schema-summary");
        std::fs::write(dir.join("s.json"), r#"{"items":{"type":"string"}}"#).expect("schema");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = \"a.json\", schema = \"s.json\" }]\n",
        )
        .expect("config");
        let (client, _) = Client::start(&json!({}));
        let text = format!("[{}0]", "0,".repeat(100));
        let published = client.open(&uri(&dir.join("a.json")), &text);
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 101);
        assert!(diagnostics[..100].iter().all(|d| d["severity"] == 1));
        assert_eq!(diagnostics[100]["severity"], 3);
        assert_eq!(
            diagnostics[100]["message"],
            crate::messages::text("schema.more")
        );
        assert!(diagnostics[100].get("code").is_none());
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_diagnostic_limit_counts_rule_and_schema_findings_together() {
        let dir = folder("diagnostic-limit-schema");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties":{"a":{"type":"string"},"b":{"type":"string"}}}"#,
        )
        .expect("schema");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = \"a.json\", schema = \"s.json\" }]\n",
        )
        .expect("config");
        let file = uri(&dir.join("a.json"));
        let (client, _) =
            Client::start_with(json!({ "initializationOptions": { "maxProblems": 2 } }));
        let published = client.open(&file, r#"{"a":1,"a":2,"b":3}"#);
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0]["code"], "duplicate-key");
        assert_eq!(diagnostics[1]["code"], "schema");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&dir.join("s.json")), "type": 2 }] }),
        );
        assert_eq!(client.diagnostics(), published);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_diagnostic_limit_keeps_quick_fixes_for_unpublished_findings() {
        let dir = folder("diagnostic-limit-fixes");
        let file = uri(&dir.join("a.jsonl"));
        let (mut client, _) =
            Client::start_with(json!({ "initializationOptions": { "maxProblems": 1 } }));
        let published = client.open(&file, "\u{feff}{\"a\":1}");
        let diagnostics = published["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["code"], "byte-order-mark");
        let actions = client.request(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": file }, "range": range((0, 0), (0, 8)),
                "context": { "only": ["quickfix", FIX_ALL] } }),
        );
        assert!(actions.as_array().expect("actions").iter().any(|action| {
            action["title"] == "Add the final newline"
                && action["edit"]["changes"][file.as_str()][0]["newText"] == "\n"
        }));
        assert!(actions.as_array().expect("actions").iter().any(|action| {
            action["kind"] == FIX_ALL
                && action["edit"]["changes"][file.as_str()]
                    .as_array()
                    .is_some_and(|edits| edits.len() == 2)
        }));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn zero_and_invalid_diagnostic_limits_are_unlimited() {
        let dir = folder("invalid-diagnostic-limit");
        let file = uri(&dir.join("a.jsonl"));
        for max in [json!(0), json!(-1), json!(1.5), json!("1"), Value::Null] {
            let (client, _) =
                Client::start_with(json!({ "initializationOptions": { "maxProblems": max } }));
            let published = client.open(&file, "\u{feff}{}");
            assert_eq!(published["diagnostics"].as_array().map(Vec::len), Some(2));
            client.stop();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_request_the_client_refuses_is_logged() {
        let (client, _) = Client::start(&json!({}));
        let refused = lsp_server::Response::new_err(
            RequestId::from("watch".to_owned()),
            lsp_server::ErrorCode::InvalidParams as i32,
            "no file watching".to_owned(),
        );
        client
            .connection
            .sender
            .send(Message::Response(refused))
            .expect("sent");
        let logged = loop {
            if let Message::Notification(note) = receive(&client.connection)
                && note.method == "window/logMessage"
            {
                break note.params;
            }
        };
        assert_eq!(logged["type"], 1);
        let message = logged["message"].as_str().expect("message");
        assert!(
            message.contains("watch") && message.contains("no file watching"),
            "{message}"
        );
        client.stop();
    }

    #[test]
    fn requests_before_initialization_get_server_not_initialized() {
        let (server, client) = Connection::memory();
        client
            .sender
            .send(Message::Notification(Notification::new(
                "early".to_owned(),
                Value::Null,
            )))
            .expect("early notification");
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(1),
                "textDocument/formatting".to_owned(),
                json!({}),
            )))
            .expect("early request");
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(2),
                "initialize".to_owned(),
                json!({}),
            )))
            .expect("initialize");
        client
            .sender
            .send(Message::Notification(Notification::new(
                "initialized".to_owned(),
                json!({}),
            )))
            .expect("initialized");
        client
            .sender
            .send(Message::Notification(Notification::new(
                "exit".to_owned(),
                Value::Null,
            )))
            .expect("exit");
        assert!(!serve(&server).expect("initialized"));
        let Message::Response(response) = receive(&client) else {
            panic!("response")
        };
        assert_eq!(response.id, RequestId::from(1));
        assert_eq!(
            response.response_result.expect_err("not initialized").code,
            -32002
        );
        let Message::Response(response) = receive(&client) else {
            panic!("response")
        };
        assert_eq!(response.id, RequestId::from(2));
        assert_eq!(
            response.response_result.expect("initialized")["serverInfo"]["name"],
            "jsonvet"
        );
    }

    #[test]
    fn disconnect_before_the_initialize_response_is_an_unclean_exit() {
        let (server, client) = Connection::memory();
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(1),
                "initialize".to_owned(),
                json!({}),
            )))
            .expect("initialize");
        drop(client);
        assert!(!serve(&server).expect("disconnected client"));
    }

    #[test]
    fn disconnect_before_initialization_is_an_unclean_exit() {
        for after_response in [false, true] {
            let (server, client) = Connection::memory();
            let serving = std::thread::spawn(move || serve(&server));
            if after_response {
                client
                    .sender
                    .send(Message::Request(Request::new(
                        RequestId::from(1),
                        "initialize".to_owned(),
                        json!({}),
                    )))
                    .expect("initialize");
                assert!(matches!(receive(&client), Message::Response(_)));
            }
            drop(client);
            assert!(
                !serving
                    .join()
                    .expect("server")
                    .expect("disconnected client")
            );
        }
    }

    #[test]
    fn exit_during_initialization_is_an_unclean_exit() {
        for after_response in [false, true] {
            let (server, client) = Connection::memory();
            let serving = std::thread::spawn(move || serve(&server));
            if after_response {
                client
                    .sender
                    .send(Message::Request(Request::new(
                        RequestId::from(1),
                        "initialize".to_owned(),
                        json!({}),
                    )))
                    .expect("initialize");
                assert!(matches!(receive(&client), Message::Response(_)));
            }
            client
                .sender
                .send(Message::Notification(Notification::new(
                    "exit".to_owned(),
                    Value::Null,
                )))
                .expect("exit");
            assert!(!serving.join().expect("server").expect("exit notification"));
        }
    }

    #[test]
    fn invalid_initialization_messages_remain_protocol_errors() {
        for (after_response, request) in [(false, false), (true, false), (true, true)] {
            let (server, client) = Connection::memory();
            let serving = std::thread::spawn(move || serve(&server));
            if after_response {
                client
                    .sender
                    .send(Message::Request(Request::new(
                        RequestId::from(1),
                        "initialize".to_owned(),
                        json!({}),
                    )))
                    .expect("initialize");
                assert!(matches!(receive(&client), Message::Response(_)));
            }
            let message = if request {
                Message::Request(Request::new(
                    RequestId::from(2),
                    "textDocument/formatting".to_owned(),
                    json!({}),
                ))
            } else {
                Message::Response(lsp_server::Response::new_ok(
                    RequestId::from(2),
                    Value::Null,
                ))
            };
            client.sender.send(message).expect("unexpected message");
            assert!(
                serving
                    .join()
                    .expect("server")
                    .expect_err("protocol error")
                    .contains(if after_response {
                        "expected initialized notification"
                    } else {
                        "expected initialize request"
                    })
            );
        }
    }

    #[test]
    fn per_file_rules_apply_to_diagnostics_and_fixes() {
        let dir = folder("per-file-rules");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { byte-order-mark = \"error\" }\n\
             per-file-rules = [\n\
               { files = \"warning.json5\", byte-order-mark = \"warning\" },\n\
               { files = \"ignored.json5\", byte-order-mark = \"ignore\" },\n\
             ]\n",
        )
        .expect("written");
        let (mut client, _) = Client::start(&json!({}));
        for (name, severity) in [("error", 1), ("warning", 2), ("ignored", 0)] {
            let file = uri(&dir.join(format!("{name}.json5")));
            let published = client.open(&file, "\u{feff}{}");
            if severity == 0 {
                assert_eq!(published["diagnostics"], json!([]));
            } else {
                assert_eq!(published["diagnostics"][0]["code"], "byte-order-mark");
                assert_eq!(published["diagnostics"][0]["severity"], severity);
            }
            let actions = client.request(
                "textDocument/codeAction",
                json!({ "textDocument": { "uri": file }, "range": range((0, 0), (0, 8)) }),
            );
            assert_eq!(
                actions.as_array().expect("actions").is_empty(),
                severity == 0
            );
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_dialect_and_rules_come_from_the_config_file() {
        let dir = folder("config");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n\
             rules = { duplicate-key = \"warning\" }\n",
        )
        .expect("written");
        let (client, _) = Client::start(&json!({}));
        let published = client.open(&uri(&dir.join("a.json")), "{\"a\": 1, \"a\": 2,}");
        let codes: Vec<_> = published["diagnostics"]
            .as_array()
            .expect("an array")
            .iter()
            .map(|d| (d["code"].clone(), d["severity"].clone()))
            .collect();
        assert_eq!(
            codes,
            [
                (json!("duplicate-key"), json!(2)),
                (json!("syntax"), json!(1))
            ]
        );
        // A config file that cannot be used is one error at the start.
        std::fs::write(dir.join("jsonvet.toml"), "rules = 1\n").expect("written");
        let published = client.open(&uri(&dir.join("b.json")), "{}");
        let diagnostic = &published["diagnostics"][0];
        assert_eq!(diagnostic["range"], range((0, 0), (0, 0)));
        assert!(
            diagnostic["message"]
                .as_str()
                .is_some_and(|m| m.contains("`rules` must be a table")),
            "{diagnostic}"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_local_schema_is_checked() {
        let dir = folder("schema");
        std::fs::write(
            dir.join("s.json"),
            r#"{"properties": {"a": {"type": "string"}}}"#,
        )
        .expect("written");
        let (client, _) = Client::start(&json!({}));
        let published = client.open(
            &uri(&dir.join("a.json")),
            "{\"$schema\": \"./s.json\",\n \"a\": 1}\n",
        );
        let diagnostic = &published["diagnostics"][0];
        assert_eq!(diagnostic["code"], "schema");
        assert_eq!(diagnostic["range"], range((1, 6), (1, 7)));
        // As in a run, a JSON Lines file's `$schema` names no schema: each line is a document.
        let published = client.open(
            &uri(&dir.join("b.jsonl")),
            "{\"$schema\": \"./s.json\", \"a\": 1}\n",
        );
        assert_eq!(published["diagnostics"], json!([]));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn positions_count_utf16_units_or_utf8_bytes_and_every_line_ending() {
        // `😀` is two UTF-16 units and four bytes; CRLF and a lone CR each end one line.
        let dir = folder("positions");
        let text = "{\r\n\"😀\": 1,\r\"😀\": 2}";
        let file = uri(&dir.join("a.json"));
        let only = json!({ "general": { "positionEncodings": ["utf-16"] } });
        let (client, result) = Client::start(&only);
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        client.stop();
        let (client, result) = Client::start(&json!({}));
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-16");
        let published = client.open(&file, text);
        let diagnostics = &published["diagnostics"];
        assert_eq!(diagnostics[0]["code"], "mixed-line-endings");
        assert_eq!(diagnostics[0]["range"], range((1, 8), (2, 0)));
        assert_eq!(diagnostics[1]["range"], range((2, 0), (2, 4)));
        client.stop();
        let capabilities = json!({ "general": { "positionEncodings": ["utf-16", "utf-8"] } });
        let (client, result) = Client::start(&capabilities);
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-8");
        let published = client.open(&file, text);
        let diagnostics = &published["diagnostics"];
        assert_eq!(diagnostics[0]["range"], range((1, 10), (2, 0)));
        assert_eq!(diagnostics[1]["range"], range((2, 0), (2, 6)));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn columns_counted_on_from_a_known_place_match_a_count_from_the_line_start() {
        let long = format!("{}\r\n{}", "é😀a".repeat(3_000), "a😀é".repeat(3_000));
        for text in ["é😀a\né😀a😀é\r😀a", long.as_str()] {
            let lines = Lines::new(text, false);
            let offsets: Vec<usize> = text
                .char_indices()
                .map(|(at, _)| at)
                .step_by(if text.len() > 100 { 13 } else { 1 })
                .collect();
            // Forward, back and forward again, as problems and the places they name come.
            for &offset in offsets.iter().chain(offsets.iter().rev()).chain(&offsets) {
                let start = text[..offset].rfind(['\n', '\r']).map_or(0, |at| at + 1);
                let units = text[start..offset].encode_utf16().count();
                assert_eq!(lines.position(offset)["character"], units, "at {offset}");
            }
        }
    }

    #[test]
    fn a_nearby_position_counts_only_the_gap_from_its_cached_position() {
        let text = "é😀a".repeat(10_000);
        let lines = Lines::new(&text, false);
        let before = 7 * 9_000;
        assert_eq!(lines.position(before)["character"], 4 * 9_000);
        let counted = lines.counted.get();
        assert_eq!(lines.position(before + 7)["character"], 4 * 9_001);
        assert_eq!(lines.counted.get() - counted, 7);
    }

    #[test]
    fn positions_on_short_lines_do_not_count_unrelated_earlier_lines() {
        let tail = "a😀é";
        let text = format!("{}\n{tail}", "é".repeat(524_288));
        let lines = Lines::new(&text, false);
        assert_eq!(
            lines.position(text.len()),
            json!({ "line": 1, "character": 4 })
        );
        assert!(
            lines.counted.get() <= tail.len(),
            "{} bytes counted for a {}-byte line",
            lines.counted.get(),
            tail.len()
        );
    }

    #[test]
    fn distant_multiline_positions_match_utf16_counts_from_each_line_start() {
        let first = "é😀\r\n";
        let text = format!("{first}{}", "a😀é".repeat(3_000));
        let lines = Lines::new(&text, false);
        let second = first.len();
        let offsets = [
            text.len(),
            2,
            second + 7 * 900,
            0,
            second + 7 * 2_500,
            second,
            second + 14,
        ];
        for offset in offsets.into_iter().chain(offsets.into_iter().rev()) {
            let prefix = &text[..offset];
            let start = prefix.rfind(['\r', '\n']).map_or(0, |at| at + 1);
            let line = prefix
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .matches('\n')
                .count();
            assert_eq!(
                lines.position(offset),
                json!({
                    "line": line, "character": text[start..offset].encode_utf16().count()
                }),
                "at {offset}"
            );
        }
    }

    #[test]
    fn positions_turn_back_into_offsets() {
        let text = "a😀b\r\nc\rd";
        let lines = Lines::new(text, false);
        let at = |line: u32, character: u32| {
            lines.offset(Some(&json!({ "line": line, "character": character })))
        };
        assert_eq!(at(0, 3), 5);
        // Inside `😀`: the end of it.
        assert_eq!(at(0, 2), 5);
        // Past the end of a line: its end, before the line ending.
        assert_eq!(at(0, 99), 6);
        assert_eq!((at(1, 0), at(2, 0), at(3, 0)), (8, 10, text.len()));
        let lines = Lines::new(text, true);
        assert_eq!(lines.offset(Some(&json!({ "line": 0, "character": 5 }))), 5);
    }

    #[test]
    fn offsets_match_a_character_walk_on_any_line() {
        // The column's character walked one at a time from the line's start.
        let walk = |text: &str, start: usize, wanted: usize, utf8: bool| {
            let mut units = 0;
            for (at, c) in text[start..].char_indices() {
                if units >= wanted || c == '\n' || c == '\r' {
                    return start + at;
                }
                units += if utf8 { c.len_utf8() } else { c.len_utf16() };
            }
            text.len()
        };
        let long = format!("{}é{}😀中", "x".repeat(70_000), "😀a".repeat(5_000));
        for text in [
            "{\"a\": 1}\n[2]",
            "aé中😀b\r\n😀😀\rx\n\n中",
            "\r\n\r\r",
            &format!("[\"{long}\"]\r\n{long}"),
        ] {
            for utf8 in [false, true] {
                let lines = Lines::new(text, utf8);
                for (line, &start) in lines.starts.iter().enumerate() {
                    let width = text[start..]
                        .find(['\r', '\n'])
                        .unwrap_or(text.len() - start);
                    let step = 1 + width / 500;
                    let columns = (0..width + 3).step_by(step);
                    for character in columns.chain(width.saturating_sub(5)..width + 3) {
                        let position = json!({ "line": line, "character": character });
                        let at = lines.offset(Some(&position));
                        assert_eq!(at, walk(text, start, character, utf8), "{position}");
                        // A column on a character boundary comes back unchanged.
                        let units = |c: char| if utf8 { c.len_utf8() } else { c.len_utf16() };
                        if text[start..at].chars().map(units).sum::<usize>() == character {
                            assert_eq!(lines.position(at), position);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn code_actions_offer_each_safe_fix_and_all_of_them() {
        let dir = folder("actions");
        let file = uri(&dir.join("a.jsonl"));
        let (mut client, _) = Client::start(&json!({}));
        // A byte order mark, and a missing final newline.
        let text = "\u{feff}{\"a\": 1}\n{\"a\": 2}";
        let published = client.open(&file, text)["diagnostics"].clone();
        let mut sent = published.as_array().expect("diagnostics").clone();
        // Neither names the problem the final newline fix fixes.
        sent.push(json!({ "range": range((1, 0), (1, 1)), "code": "missing-final-newline" }));
        sent.push(json!({ "range": range((1, 8), (1, 8)), "code": "syntax" }));
        let actions = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": file },
                "range": range((1, 0), (1, 8)),
                "context": { "diagnostics": sent },
            }),
        );
        let titles: Vec<_> = actions
            .as_array()
            .expect("an array")
            .iter()
            .map(|a| a["title"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(
            titles,
            [
                "Add the final newline",
                "Fix every problem that has a safe fix"
            ]
        );
        assert_eq!(
            actions[0]["edit"]["changes"][file.as_str()],
            json!([{ "range": range((1, 8), (1, 8)), "newText": "\n" }])
        );
        // Auto Fix applies only a preferred quick fix; each problem has at most one safe fix.
        assert_eq!(actions[0]["isPreferred"], true);
        let newline = published.as_array().and_then(|all| {
            all.iter()
                .find(|d| d["code"] == "missing-final-newline")
                .cloned()
        });
        assert_eq!(
            actions[0]["diagnostics"],
            json!([newline.expect("published")])
        );
        assert_eq!(actions[1].get("isPreferred"), None);
        assert_eq!(
            actions[1]["edit"]["changes"][file.as_str()],
            json!([
                { "range": range((0, 0), (0, 1)), "newText": "" },
                { "range": range((1, 8), (1, 8)), "newText": "\n" },
            ])
        );
        // On save, editors ask for the fix-all kind alone.
        let actions = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": file },
                "range": range((0, 0), (0, 0)),
                "context": { "diagnostics": [], "only": ["source.fixAll"] },
            }),
        );
        assert_eq!(actions.as_array().map(Vec::len), Some(1));
        assert_eq!(actions[0]["kind"], "source.fixAll.jsonvet");
        let actions = client.request(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": file }, "range": range((0, 1), (0, 1)),
                "context": { "only": ["quickfix"] } }),
        );
        assert_eq!(actions.as_array().expect("actions").len(), 1);
        assert_eq!(actions[0]["title"], "Remove the byte order mark");
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cli_and_editor_agree_on_safe_fixes() {
        let dir = folder("edit-safety");
        let path = dir.join("a.jsonl");
        let file = uri(&path);
        let text = "{\"a\": 1, \"a\": 2,}\n";
        let fixed = "{\"a\": 1, \"a\": 2}\n";
        let (mut client, _) = Client::start(&json!({}));
        let actions = |client: &mut Client, diagnostics: &Value| {
            client.request(
                "textDocument/codeAction",
                json!({
                    "textDocument": { "uri": file },
                    "range": range((0, 0), (3, 0)),
                    "context": { "diagnostics": diagnostics },
                }),
            )
        };
        let cli = |flags: &[&str]| {
            crate::run_with(
                flags
                    .iter()
                    .map(std::ffi::OsString::from)
                    .chain([path.clone().into()]),
                false,
                crate::Terminal::default(),
                Vec::new(),
            )
        };
        std::fs::write(&path, text).expect("fixture written");
        let published = client.open(&file, text);
        let result = actions(&mut client, &published["diagnostics"]);
        let result = result.as_array().expect("actions");
        assert_eq!(result.len(), 2, "one quick fix and fix all: {result:?}");
        assert_eq!(result[0]["kind"], "quickfix");
        assert_eq!(result[1]["kind"], FIX_ALL);
        assert_eq!(std::fs::read_to_string(&path).expect("file"), text);
        assert_eq!(cli(&["--fix"]), Ok(1), "the duplicate key remains");
        let written = std::fs::read_to_string(&path).expect("fixed file");
        assert_eq!(written, fixed);
        for action in result {
            let edits = parse_edits(text, &action["edit"]["changes"][&file]);
            assert_eq!(apply_owned(text, &edits), written);
        }
        assert_eq!(cli(&["--fix", "--unsafe-fixes"]), Ok(0));
        assert_eq!(
            std::fs::read_to_string(&path).expect("file"),
            "{\"a\": 2}\n"
        );

        // Checking reports all three records, but the bad record prevents fixing either comma.
        let text = "[1,]\n?\n[2,]\n";
        std::fs::write(&path, text).expect("fixture written");
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 2 },
                "contentChanges": [{ "text": text }],
            }),
        );
        let published = client.diagnostics();
        let diagnostics = &published["diagnostics"];
        let items = diagnostics.as_array().expect("diagnostics");
        let expected = [
            range((0, 3), (0, 4)),
            range((1, 0), (1, 1)),
            range((2, 3), (2, 4)),
        ];
        assert_eq!(items.len(), expected.len());
        for (item, expected) in items.iter().zip(expected) {
            assert_eq!(item["code"], "syntax");
            assert_eq!(item["range"], expected);
        }
        assert_eq!(actions(&mut client, diagnostics), json!([]));
        assert_eq!(std::fs::read_to_string(&path).expect("file"), text);
        assert_eq!(cli(&["--fix"]), Ok(1));
        assert_eq!(std::fs::read_to_string(&path).expect("file"), text);
        assert_eq!(cli(&["--fix", "--unsafe-fixes"]), Ok(1));
        assert_eq!(std::fs::read_to_string(&path).expect("file"), text);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cli_and_editor_keep_the_order_of_an_object_with_a_suppression_and_say_why() {
        let dir = folder("sort-edit-safety");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "[rules]\ninvalid-number = \"warning\"\n[format]\nsort-keys = true\n",
        )
        .expect("settings written");
        let path = dir.join("a.json5");
        let file = uri(&path);
        let text = "{\n// jsonvet-ignore invalid-number\nb: 1e999,\na: 2e999, c: {e: 1, d: 2}\n}";
        let formatted = "{\n  // jsonvet-ignore invalid-number\n  b: 1e999,\n  a: 2e999,\n  c: { d: 2, e: 1 }\n}\n";
        std::fs::write(&path, text).expect("fixture written");
        let (mut client, _) = Client::start(&json!({}));
        let note = format!(
            "{}:1:1: keys left in their order: sorting this object would change which problems \
             an inline suppression hides",
            path.display()
        );
        let format = |client: &mut Client, text: &str| {
            client.open(&file, text);
            client.next += 1;
            let id = RequestId::from(client.next);
            let params = json!({ "textDocument": { "uri": file }, "options": {} });
            client
                .connection
                .sender
                .send(Message::Request(Request::new(
                    id.clone(),
                    "textDocument/formatting".to_owned(),
                    params,
                )))
                .expect("sent");
            let mut logged = Vec::new();
            loop {
                match receive(&client.connection) {
                    Message::Response(response) if response.id == id => {
                        return (response.response_result.expect("a result"), logged);
                    }
                    Message::Notification(note) if note.method == "window/logMessage" => {
                        logged.push(note.params["message"].as_str().expect("text").to_owned());
                    }
                    _ => {}
                }
            }
        };
        let (edits, logged) = format(&mut client, text);
        assert_eq!(apply_owned(text, &parse_edits(text, &edits)), formatted);
        assert_eq!(logged, [note.as_str()]);
        // A text it cannot format at all gets null, and the log says why.
        let (edits, logged) = format(&mut client, "{\"a\": }");
        assert_eq!(edits, Value::Null);
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(
            logged[0].starts_with(&format!("{}: ", path.display())),
            "{logged:?}"
        );
        assert_eq!(
            crate::run_with(
                ["fmt".into(), path.clone().into()],
                false,
                crate::Terminal::default(),
                Vec::new()
            ),
            Ok(0)
        );
        assert_eq!(std::fs::read_to_string(&path).expect("file"), formatted);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn formatting_gives_what_fmt_gives() {
        let dir = folder("formatting");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "[format]\nindent = 2\n[[per-file-format]]\nfiles = \"a.json\"\nindent = 4\n",
        )
        .expect("written");
        let file = uri(&dir.join("a.json"));
        let (mut client, _) = Client::start(&json!({}));
        let text = "{\"a\":[1,2],\n\"b\":{\"c\":true}}";
        client.open(&file, text);
        let result = client.request(
            "textDocument/formatting",
            json!({
                "textDocument": { "uri": file },
                "options": { "tabSize": 2, "insertSpaces": true },
            }),
        );
        let edits = parse_edits(text, &result);
        let options = jsonvet::FormatOptions {
            indent: jsonvet::Indent::Spaces(4),
            ..jsonvet::FormatOptions::default()
        };
        let config = jsonvet::Config::new(jsonvet::Dialect::Json5);
        let expected = jsonvet::format(text, &config, &options).expect("formatted");
        assert_eq!(apply_owned(text, &edits), expected);
        let other = uri(&dir.join("b.json"));
        client.open(&other, text);
        let result = client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": other }, "options": {} }),
        );
        assert_eq!(
            apply_owned(text, &parse_edits(text, &result)),
            jsonvet::format(text, &config, &jsonvet::FormatOptions::default()).expect("formatted")
        );
        // A syntax error: nothing to do.
        client.open(&file, "{");
        let result = client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": file }, "options": {} }),
        );
        assert_eq!(result, Value::Null);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `result`'s text edits, as byte ranges of `text`, for UTF-16 positions.
    fn parse_edits(text: &str, result: &Value) -> Vec<(std::ops::Range<usize>, String)> {
        parse_edits_in(text, result, false)
    }

    /// `result`'s text edits, as byte ranges of `text`, for UTF-8 positions with `utf8`.
    fn parse_edits_in(
        text: &str,
        result: &Value,
        utf8: bool,
    ) -> Vec<(std::ops::Range<usize>, String)> {
        let lines = Lines::new(text, utf8);
        result
            .as_array()
            .expect("an array")
            .iter()
            .map(|edit| {
                let span = lines.range(edit.get("range"));
                (
                    span,
                    edit["newText"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    fn apply_owned(text: &str, edits: &[(std::ops::Range<usize>, String)]) -> String {
        let edits: Vec<_> = edits.iter().map(|(s, n)| (s.clone(), n.as_str())).collect();
        apply(text, &edits)
    }

    #[test]
    fn range_formatting_leaves_the_rest_byte_for_byte() {
        let dir = folder("range");
        let file = uri(&dir.join("a.json"));
        let (mut client, _) = Client::start(&json!({}));
        let text = "{\n\"a\":   [1,2],\n  \"b\" :{\"c\":\n      true},\n\"d\":    3}\n";
        client.open(&file, text);
        let result = client.request(
            "textDocument/rangeFormatting",
            json!({
                "textDocument": { "uri": file },
                "range": range((2, 0), (4, 0)),
                "options": {},
            }),
        );
        let edits = parse_edits(text, &result);
        assert_ne!(edits.len(), 0);
        let formatted = apply_owned(text, &edits);
        // Lines 1, 2 and 5 are as they were.
        let start = text.find("  \"b\"").expect("line 3");
        let end = text.find("\"d\"").expect("line 5");
        assert_eq!(&formatted[..start], &text[..start]);
        assert!(formatted.ends_with(&text[end..]));
        assert_eq!(
            &formatted[start..formatted.len() - (text.len() - end)],
            "  \"b\": { \"c\": true },\n"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn whole_file_formatting_sorts_keys_and_range_formatting_does_not() {
        let dir = folder("sort-keys");
        std::fs::write(dir.join("jsonvet.toml"), "[format]\nsort-keys = true\n").expect("written");
        let file = uri(&dir.join("a.jsonc"));
        let (mut client, _) = Client::start(&json!({}));
        let text = "{\n\"b\":   1,\n\"a\":  2\n}\n";
        client.open(&file, text);
        let mut format = |method, range: Option<Value>| {
            let mut params = json!({ "textDocument": { "uri": file }, "options": {} });
            if let Some(range) = range {
                params["range"] = range;
            }
            let result = client.request(method, params);
            apply_owned(text, &parse_edits(text, &result))
        };
        assert_eq!(
            format("textDocument/formatting", None),
            "{\n  \"a\": 2,\n  \"b\": 1\n}\n"
        );
        assert_eq!(
            format("textDocument/rangeFormatting", Some(range((0, 0), (4, 0)))),
            "{\n  \"b\": 1,\n  \"a\": 2\n}\n"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_range_keeps_only_edits_that_leave_the_document_whole() {
        // The formatter moves the first comma before the comment: one edit adds it there and
        // one drops it after. A range with only the second keeps the white space edit alone.
        let dir = folder("whole");
        let file = uri(&dir.join("a.jsonc"));
        let (mut client, _) = Client::start(&json!({}));
        let text = "[1 // c\n, 2,\n    3]\n";
        client.open(&file, text);
        let mut format = |range| {
            let params = json!({ "textDocument": { "uri": file }, "range": range, "options": {} });
            let result = client.request("textDocument/rangeFormatting", params);
            apply_owned(text, &parse_edits(text, &result))
        };
        assert_eq!(format(range((1, 0), (3, 0))), "[1 // c\n, 2,\n  3\n]\n");
        assert_eq!(
            format(range((0, 0), (3, 0))),
            "[\n  1, // c\n  2,\n  3\n]\n"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_range_drops_an_edit_that_breaks_the_document_alone() {
        // The comma moves before the comment: the second edit alone drops it.
        let text = "[1 // c\n, 2,\n    3]\n";
        let edits = vec![(2..2, ","), (8..9, " "), (14..16, "")];
        let config = jsonvet::Config::new(jsonvet::Dialect::Jsonc);
        let options = jsonvet::FormatOptions::default();
        let formatted = jsonvet::format(text, &config, &options).expect("formatted");
        let same = |edits: &[(std::ops::Range<usize>, &str)]| {
            jsonvet::format(&apply(text, edits), &config, &options).is_ok_and(|f| f == formatted)
        };
        assert_eq!(
            within(text, edits.clone(), &(8..text.len()), same),
            [(14..16, "")]
        );
        assert_eq!(within(text, edits.clone(), &(0..text.len()), same), edits);
        // Nothing left that leads there: nothing.
        assert_eq!(within(text, edits, &(8..10), same), []);
    }

    #[test]
    fn a_range_keeps_a_deletion_that_ends_where_it_does() {
        let text = "[1,  2]\n";
        let edits = vec![(4..5, "")];
        assert_eq!(within(text, edits.clone(), &(0..5), |_| true), edits);
        // An insertion there goes on what follows the range, so it is left out.
        assert_eq!(within(text, vec![(5..5, " ")], &(0..5), |_| true), []);
    }

    #[test]
    fn edits_find_a_shared_token_up_to_twice_the_lookahead_away() {
        // `z` is 20 tokens in: anchored on it, the space added after it stays an edit of its own.
        let old = "a0 a1 a2 a3 a4 a5 a6 a7 a8 a9 a10 a11 a12 a13 a14 a15 a16 a17 a18 a19 z b";
        let at = old.find('z').expect("z");
        assert_eq!(edits(old, "z  b"), [(0..at, ""), (at + 2..at + 2, " ")]);
    }

    #[test]
    fn edits_step_past_each_shared_token_once() {
        // Every token is the same, so taking one twice would anchor on it again.
        assert_eq!(edits("1 1 1 1 1", "1 1  1 1 1"), [(4..4, " ")]);
    }

    #[test]
    fn edits_are_small_and_rebuild_the_new_text() {
        let cases = [
            ("{\"a\":1}", "{ \"a\": 1 }\n"),
            ("[1,2,]", "[1, 2]\n"),
            ("{'a': 1}", "{a: 1}\n"),
            ("", "x"),
            ("x", ""),
            ("é  ü", "é ü"),
        ];
        for (old, new) in cases {
            assert_eq!(apply(old, &edits(old, new)), new, "{old:?} to {new:?}");
        }
        assert_eq!(edits("[1,2]", "[1, 2]"), [(3..3, " ")]);
        assert_eq!(edits("é  ü", "é ü"), [(3..4, "")]);
        // A lone CR is a line ending of its own; only a CRLF is kept whole.
        assert_eq!(edits("[1,\r2]", "[1,\r 2]"), [(4..4, " ")]);
        assert_eq!(edits("[1,\r\n2]", "[1,\r\r\n2]"), [(3..5, "\r\r\n")]);
    }

    #[test]
    fn file_uris_become_paths() {
        let windows = |uri| path_in(uri, true);
        assert_eq!(
            windows("file:///c%3A/a%20b/x.json").as_deref(),
            Some("c:\\a b\\x.json")
        );
        // VS Code names the share `\\server\share` so.
        assert_eq!(
            windows("file://server/share/a%20b.json").as_deref(),
            Some("\\\\server\\share\\a b.json")
        );
        assert_eq!(
            windows("file://localhost/c:/x.json").as_deref(),
            Some("c:\\x.json")
        );
        let unix = |uri| path_in(uri, false);
        assert_eq!(
            unix("file:///a%20b/%C3%A9.json").as_deref(),
            Some("/a b/é.json")
        );
        assert_eq!(unix("file://localhost/x.json").as_deref(), Some("/x.json"));
        // A share is not a local path.
        assert_eq!(unix("file://server/share/x.json"), None);
        assert_eq!(path_of("untitled:Untitled-1"), None);
        assert_eq!(path_of("file:///%zz"), None);
        // A sign is no hex digit, though `from_str_radix` takes one.
        assert_eq!(path_of("file:///a%+f.json"), None);
        let local = path_of("file:///x.json").expect("a path");
        assert_eq!(path_of("file:///x.json?a=1#b"), Some(local.clone()));
        assert_eq!(path_of("file:///x.json#b"), Some(local));
    }

    #[test]
    fn paths_become_file_uris_that_read_back() {
        let path = std::env::temp_dir().join("a b#%?é~.json");
        let uri = uri_of(&path);
        assert!(
            uri.starts_with("file:///") && !uri.starts_with("file:////"),
            "{uri}"
        );
        assert!(uri.ends_with("/a%20b%23%25%3F%C3%A9~.json"), "{uri}");
        assert_eq!(path_of(&uri), Some(path));
        let share = "\\\\server\\share\\a b.json";
        let uri = uri_in(share, true);
        assert_eq!(uri, "file://server/share/a%20b.json");
        assert_eq!(path_in(&uri, true).as_deref(), Some(share));
        let drive = "c:\\x.json";
        assert_eq!(uri_in(drive, true), "file:///c%3A/x.json");
        assert_eq!(path_in(&uri_in(drive, true), true).as_deref(), Some(drive));
        // Elsewhere a leading `//` is part of an ordinary path.
        let uri = uri_in("//server/x.json", false);
        assert_eq!(uri, "file:////server/x.json");
        assert_eq!(path_in(&uri, false).as_deref(), Some("//server/x.json"));
    }

    #[test]
    fn only_a_cancel_of_the_request_or_a_change_to_its_document_outdates_it() {
        use std::collections::VecDeque;
        let note = |method: &str, params: Value| {
            Event::Client(Message::Notification(Notification::new(
                method.to_owned(),
                params,
            )))
        };
        let cancel = |id: i32| note("$/cancelRequest", json!({ "id": id }));
        let change = |uri: &str| {
            note(
                "textDocument/didChange",
                json!({ "textDocument": { "uri": uri } }),
            )
        };
        let close = note("textDocument/didClose", json!({}));
        let code = |request: &Request, queue: Vec<Event>| {
            let response = outdated(request, &VecDeque::from(queue))?;
            response.response_result.err().map(|error| error.code)
        };
        let on = |uri: &str| {
            let params = json!({ "textDocument": { "uri": uri } });
            Request::new(RequestId::from(7), "textDocument/hover".to_owned(), params)
        };
        let a = on("file:///a.json");
        assert_eq!(code(&a, vec![cancel(7)]), Some(-32800));
        assert_eq!(code(&a, vec![change("file:///a.json")]), Some(-32801));
        assert_eq!(code(&a, vec![cancel(8), change("file:///b.json")]), None);
        // A request that names no document is outdated only by its cancel.
        let resolve = Request::new(
            RequestId::from(7),
            "codeAction/resolve".to_owned(),
            json!({}),
        );
        assert_eq!(code(&resolve, vec![change("file:///a.json"), close]), None);
        assert_eq!(code(&resolve, vec![cancel(7)]), Some(-32800));
    }

    #[test]
    fn an_unknown_request_is_an_error_and_exit_without_shutdown_fails() {
        let (client, _) = Client::start(&json!({}));
        let request = Request::new(RequestId::from(7), "jsonvet/unknown".to_owned(), json!({}));
        client
            .connection
            .sender
            .send(Message::Request(request))
            .expect("sent");
        let Message::Response(response) = receive(&client.connection) else {
            panic!("not a response");
        };
        assert_eq!(response.response_result.map_err(|e| e.code), Err(-32601));
        client.notify("exit", Value::Null);
        // Exit ends the server before its connection closes.
        let started = std::time::Instant::now();
        while !client.server.is_finished() {
            assert!(started.elapsed().as_secs() < 10, "the server did not exit");
            std::thread::yield_now();
        }
        assert_eq!(finish(client.connection, client.server), Ok(false));
    }

    #[test]
    fn requests_after_shutdown_are_refused_and_exit_then_succeeds() {
        let (mut client, _) = Client::start(&json!({}));
        assert_eq!(client.request("shutdown", Value::Null), Value::Null);
        assert_eq!(client.try_request("shutdown", Value::Null), Err(-32600));
        client.notify("$/cancelRequest", json!({ "id": 1 }));
        client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": "file:///a.json" } }),
        );
        let params = json!({ "textDocument": { "uri": "file:///a.json" }, "options": {} });
        assert_eq!(
            client.try_request("textDocument/formatting", params),
            Err(-32600)
        );
        // Nothing is published for the close after shutdown.
        assert_eq!(client.skipped, Vec::<String>::new());
        client.notify("exit", Value::Null);
        assert_eq!(finish(client.connection, client.server), Ok(true));
    }

    #[test]
    fn the_end_of_input_without_exit_fails_with_or_without_shutdown() {
        for shutdown in [false, true] {
            let (mut client, _) = Client::start(&json!({}));
            if shutdown {
                assert_eq!(client.request("shutdown", Value::Null), Value::Null);
            }
            let Client {
                connection, server, ..
            } = client;
            let (send, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = send.send(finish(connection, server));
            });
            assert_eq!(
                ended.recv_timeout(std::time::Duration::from_secs(5)),
                Ok(Ok(false)),
                "shutdown = {shutdown}"
            );
        }
    }

    #[test]
    fn a_quick_fix_is_offered_anywhere_on_its_problem() {
        let dir = folder("overlap");
        let (mut client, _) = Client::start(&json!({}));
        let mut titles = |name: &str, text: &str, range: Value| {
            let file = uri(&dir.join(name));
            client.open(&file, text);
            let params = json!({
                "textDocument": { "uri": file },
                "range": range,
                "context": { "diagnostics": [], "only": ["quickfix"] },
            });
            let actions = client.request("textDocument/codeAction", params);
            actions
                .as_array()
                .expect("an array")
                .iter()
                .map(|a| a["title"].as_str().unwrap_or_default().to_owned())
                .collect::<Vec<_>>()
        };
        // The diagnostic is on `]`, the comma the fix drops is before it.
        assert_eq!(
            titles("a.jsonc", "[1,2,]\n", range((0, 5), (0, 6))),
            ["Remove the trailing comma"]
        );
        // A caret just after the byte order mark.
        assert_eq!(
            titles("b.jsonl", "\u{feff}[1]\n", range((0, 1), (0, 1))),
            ["Remove the byte order mark"]
        );
        // At the end of the bracket, past the line ending before it that also has a fix.
        assert_eq!(
            titles("d.jsonc", "[1,\r\n2,\n]\n", range((2, 1), (2, 1))),
            ["Remove the trailing comma"]
        );
        // Not on the next line.
        assert_eq!(
            titles("c.jsonc", "[1,2,]\n\n", range((1, 0), (1, 0))),
            Vec::<String>::new()
        );
        // Each of two trailing commas is fixed from its own bracket only.
        let file = uri(&dir.join("e.jsonc"));
        client.open(&file, "{\"a\": [1,], \"b\": 2,}\n");
        for (caret, comma) in [(9, 8), (19, 18)] {
            let params = json!({
                "textDocument": { "uri": file },
                "range": range((0, caret), (0, caret)),
                "context": { "diagnostics": [], "only": ["quickfix"] },
            });
            let actions = client.request("textDocument/codeAction", params);
            assert_eq!(
                actions[0]["edit"]["changes"][file.as_str()],
                json!([{ "range": range((0, comma), (0, comma + 1)), "newText": "" }]),
                "caret at {caret}"
            );
            assert_eq!(
                actions.as_array().map(Vec::len),
                Some(1),
                "caret at {caret}"
            );
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_fix_names_the_version_it_edits_when_the_client_takes_one() {
        let dir = folder("versions");
        let file = uri(&dir.join("a.jsonc"));
        let capabilities = json!({ "workspace": { "workspaceEdit": { "documentChanges": true } } });
        let (mut client, _) = Client::start(&capabilities);
        client.open(&file, "[1,]\n");
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 3 },
                "contentChanges": [{ "text": "[1,2,]\n" }],
            }),
        );
        client.diagnostics();
        let params = json!({
            "textDocument": { "uri": file },
            "range": range((0, 0), (0, 6)),
            "context": { "diagnostics": [] },
        });
        let actions = client.request("textDocument/codeAction", params);
        let edit = &actions[0]["edit"];
        assert_eq!(edit.get("changes"), None);
        let change = &edit["documentChanges"][0];
        assert_eq!(change["textDocument"], json!({ "uri": file, "version": 3 }));
        assert_eq!(change["edits"][0]["newText"], "");
        // Closing publishes no version: the document has none any more.
        client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": file } }),
        );
        assert_eq!(client.diagnostics().get("version"), None);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn notifications_before_initialized_are_dropped() {
        let (server, client) = Connection::memory();
        let serving = std::thread::spawn(move || serve(&server));
        let send = |message| client.sender.send(message).expect("sent");
        send(Message::Request(Request::new(
            RequestId::from(1),
            "initialize".to_owned(),
            json!({ "capabilities": {} }),
        )));
        assert!(matches!(receive(&client), Message::Response(_)));
        // VS Code sends its configuration before `initialized` can reach the server.
        send(Message::Notification(Notification::new(
            "workspace/didChangeConfiguration".to_owned(),
            json!({ "settings": {} }),
        )));
        send(Message::Notification(Notification::new(
            "initialized".to_owned(),
            json!({}),
        )));
        send(Message::Request(Request::new(
            RequestId::from(2),
            "shutdown".to_owned(),
            Value::Null,
        )));
        let Message::Response(response) = receive(&client) else {
            panic!("a response");
        };
        assert_eq!(response.id, RequestId::from(2));
        send(Message::Notification(Notification::new(
            "exit".to_owned(),
            Value::Null,
        )));
        assert_eq!(serving.join().expect("no panic"), Ok(true));
    }

    #[test]
    fn a_config_change_checks_every_open_document_again() {
        let dir = folder("watched");
        let (client, _) = Client::start(&json!({
            "workspace": { "didChangeWatchedFiles": { "dynamicRegistration": true } },
        }));
        let Message::Request(register) = receive(&client.connection) else {
            panic!("a registration request");
        };
        assert_eq!(register.method, "client/registerCapability");
        let registration = &register.params["registrations"][0];
        assert_eq!(registration["method"], "workspace/didChangeWatchedFiles");
        let watchers = &registration["registerOptions"]["watchers"];
        assert_eq!(watchers[0]["globPattern"], "**/jsonvet.toml");
        assert_eq!(watchers[1]["globPattern"], "**/pyproject.toml");
        client
            .connection
            .sender
            .send(Message::Response(lsp_server::Response::new_ok(
                register.id,
                Value::Null,
            )))
            .expect("sent");
        let files = [uri(&dir.join("a.json")), uri(&dir.join("b.json"))];
        for file in &files {
            let published = client.open(file, "{\"a\": 1, \"a\": 2}");
            assert_eq!(published["diagnostics"][0]["severity"], 1);
        }
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { duplicate-key = \"warning\" }\n",
        )
        .expect("written");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri(&dir.join("jsonvet.toml")), "type": 2 }] }),
        );
        let mut published: Vec<_> = (0..files.len())
            .map(|_| {
                let params = client.diagnostics();
                (
                    params["uri"].as_str().unwrap_or_default().to_owned(),
                    params["version"].clone(),
                    params["diagnostics"][0]["severity"].clone(),
                )
            })
            .collect();
        published.sort_by(|a, b| a.0.cmp(&b.0));
        let expected: Vec<_> = files
            .iter()
            .map(|file| (file.clone(), json!(1), json!(2)))
            .collect();
        assert_eq!(published, expected);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_document_schemas_stay_watched_until_they_are_created_again() {
        for initially_missing in [false, true] {
            let dir = folder(if initially_missing {
                "schema-initially-missing"
            } else {
                "schema-recreated"
            });
            let name = if initially_missing {
                "nested/s.json"
            } else {
                "s.json"
            };
            let schema = dir.join(name);
            if !initially_missing {
                std::fs::write(&schema, "false").expect("schema");
            }
            let (client, _) = Client::start(&json!({ "workspace": {
                "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": true }
            }}));
            assert!(matches!(receive(&client.connection), Message::Request(_)));
            let file = uri(&dir.join("a.json"));
            let published = client.open(&file, &json!({ "$schema": name }).to_string());
            assert_eq!(
                published["diagnostics"]
                    .as_array()
                    .expect("diagnostics")
                    .is_empty(),
                initially_missing
            );
            let Message::Request(watch) = receive(&client.connection) else {
                panic!("schema watch");
            };
            assert_eq!(watch.method, "client/registerCapability");
            assert_eq!(
                watch.params["registrations"][0]["registerOptions"]["watchers"][0]["globPattern"],
                json!({ "baseUri": uri_of(&dir), "pattern": name })
            );
            if !initially_missing {
                std::fs::remove_file(&schema).expect("schema deleted");
                client.notify(
                    "workspace/didChangeWatchedFiles",
                    json!({ "changes": [{ "uri": uri(&schema), "type": 3 }] }),
                );
                assert_eq!(client.diagnostics()["diagnostics"], json!([]));
                // A response after deletion proves the schema watch was not unregistered.
                client
                    .connection
                    .sender
                    .send(Message::Request(Request::new(
                        900.into(),
                        "textDocument/formatting".to_owned(),
                        json!({"textDocument":{"uri":file}}),
                    )))
                    .expect("request");
                assert!(
                    matches!(receive(&client.connection), Message::Response(_)),
                    "missing schemas must stay watched"
                );
            }
            std::fs::create_dir_all(schema.parent().expect("parent")).expect("schema directory");
            std::fs::write(&schema, "false").expect("schema created");
            client.notify(
                "workspace/didChangeWatchedFiles",
                json!({ "changes": [{ "uri": uri(&schema), "type": 1 }] }),
            );
            assert_eq!(client.diagnostics()["diagnostics"][0]["code"], "schema");
            client.stop();
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn missing_schema_dependencies_do_not_escape_the_document_boundary() {
        let dir = folder("missing-schema-confinement");
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let file = workspace.join("a.json");
        let observed = std::cell::RefCell::new(Vec::new());
        let check = |text: &str| {
            let resolver =
                super::resolver(&file, std::slice::from_ref(&workspace)).expect("settings");
            let ((_, errors), _, _) = crate::check_file(
                &file,
                text,
                resolver,
                &Arc::default(),
                &|path| {
                    observed.borrow_mut().push(path.to_owned());
                },
                |_, _| {},
            )
            .expect("checked");
            assert!(!errors.is_empty(), "the outside schema is refused");
            assert!(
                observed.borrow().is_empty(),
                "outside paths must not be watched"
            );
        };
        check(r#"{"$schema":"../missing.json"}"#);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../missing.json", workspace.join("linked.json"))
                .expect("dangling symlink");
            check(r#"{"$schema":"linked.json"}"#);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn schema_watches_require_client_support() {
        let mut paths = std::collections::BTreeSet::from([Path::new("s.json").to_owned()]);
        let mut revision = 7;
        assert!(
            super::schema_watches(
                &json!({}),
                &std::collections::HashMap::new(),
                &mut paths,
                &mut revision
            )
            .is_empty()
        );
        assert_eq!(paths.len(), 1);
        assert_eq!(revision, 7);
    }

    #[test]
    fn schema_watches_can_name_files_outside_the_workspace() {
        let dir = folder("relative-schema-watch");
        let mut documents = std::collections::HashMap::new();
        documents.insert(
            "file:///a.json".to_owned(),
            super::Document {
                text: "{}".to_owned(),
                version: None,
                revision: 1,
                schemas: std::collections::BTreeSet::from([dir.join("s[1].json")]),
                scans: super::Scans::default(),
            },
        );
        let requests = super::schema_watches(
            &json!({ "capabilities": { "workspace": {
                "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": true }
            }}}),
            &documents,
            &mut std::collections::BTreeSet::new(),
            &mut 0,
        );
        assert_eq!(
            requests[0].params["registrations"][0]["registerOptions"]["watchers"],
            json!([{ "globPattern": { "baseUri": uri_of(&dir), "pattern": "s[[]1[]].json" } }])
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_superseded_change_keeps_the_schemas_its_watches_follow() {
        let schemas = std::collections::BTreeSet::from([PathBuf::from("/s.json")]);
        let mut documents = std::collections::HashMap::new();
        documents.insert(
            "file:///a.json".to_owned(),
            super::Document {
                text: "{}".to_owned(),
                version: None,
                revision: 1,
                schemas: schemas.clone(),
                scans: super::Scans::default(),
            },
        );
        let change = Notification::new(
            "textDocument/didChange".to_owned(),
            json!({
                "textDocument": { "uri": "file:///a.json", "version": 2 },
                "contentChanges": [{ "text": "{\"a\": 1}" }],
            }),
        );
        let server = super::Client {
            roots: Vec::new(),
            utf8: false,
            hover_markup: super::HoverMarkup::Plaintext,
            resolve: false,
            max_problems: usize::MAX,
            versioned: false,
            downloads: super::Downloads::default(),
            schemas: Arc::default(),
        };
        let published = super::update(&change, &mut documents, &mut 1, &server, true);
        assert!(published.is_none());
        let document = &documents["file:///a.json"];
        assert_eq!(document.text, "{\"a\": 1}");
        assert_eq!(document.schemas, schemas);
    }

    #[test]
    fn schema_watch_globs_keep_metacharacters_literal() {
        assert_eq!(
            super::exact_glob(Path::new("schemas/[draft]*?{x}.json")),
            "schemas/[[]draft[]][*][?][{]x[}].json"
        );
    }

    #[test]
    fn local_schema_edits_refresh_open_documents_and_watchers_follow_them() {
        let dir = folder("schema-watch");
        std::fs::write(
            dir.join("s.json"),
            r##"{"$defs":{"root":{"type":"string"}},"$ref":"#/$defs/root"}"##,
        )
        .expect("schema");
        std::fs::write(dir.join("other.json"), "true").expect("schema");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "schemas = [{ files = \"configured.json\", schema = \"s.json\" }]\n",
        )
        .expect("config");
        let (client, _) = Client::start(&json!({ "workspace": {
            "didChangeWatchedFiles": { "dynamicRegistration": true }
        }}));
        assert!(matches!(receive(&client.connection), Message::Request(_)));
        let configured = uri(&dir.join("configured.json"));
        assert_eq!(
            client.open(&configured, "{}")["diagnostics"][0]["code"],
            "schema"
        );
        let Message::Request(register) = receive(&client.connection) else {
            panic!("schema watch");
        };
        assert_eq!(register.method, "client/registerCapability");
        let first_registration = register.id.clone();
        let watchers = &register.params["registrations"][0]["registerOptions"]["watchers"];
        assert_eq!(watchers.as_array().expect("watchers").len(), 1);
        assert_eq!(
            watchers[0]["globPattern"],
            dir.join("s.json").to_string_lossy().replace('\\', "/")
        );
        let own = uri(&dir.join("own.json"));
        assert_eq!(
            client.open(&own, r#"{"$schema":"s.json"}"#)["diagnostics"][0]["code"],
            "schema"
        );
        std::fs::write(dir.join("s.json"), "true").expect("schema edited");
        client.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{
                "uri": uri(&dir.join("s.json")), "type": 2
            }]}),
        );
        for _ in 0..2 {
            assert_eq!(client.diagnostics()["diagnostics"], json!([]));
        }
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": own, "version": 2 },
                "contentChanges": [{ "text": r#"{"$schema":"other.json"}"# }]
            }),
        );
        assert_eq!(client.diagnostics()["diagnostics"], json!([]));
        let Message::Request(unregister) = receive(&client.connection) else {
            panic!("unregister");
        };
        assert_eq!(unregister.method, "client/unregisterCapability");
        let Message::Request(register) = receive(&client.connection) else {
            panic!("schema watches");
        };
        assert_ne!(register.id, first_registration);
        assert_ne!(register.id, unregister.id);
        assert_eq!(
            register.params["registrations"][0]["registerOptions"]["watchers"]
                .as_array()
                .expect("watchers")
                .len(),
            2
        );
        client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": own } }),
        );
        client.diagnostics();
        assert!(matches!(receive(&client.connection), Message::Request(_)));
        let Message::Request(register) = receive(&client.connection) else {
            panic!("schema watch");
        };
        assert_eq!(
            register.params["registrations"][0]["registerOptions"]["watchers"]
                .as_array()
                .expect("watchers")
                .len(),
            1
        );
        client.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": configured } }),
        );
        client.diagnostics();
        let Message::Request(unregister) = receive(&client.connection) else {
            panic!("unregister last schema");
        };
        assert_eq!(unregister.method, "client/unregisterCapability");
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_user_config_folder_is_watched_where_the_client_takes_relative_patterns() {
        let dir = folder("user-watch");
        let watchers = |capabilities: Value, user: Option<&Path>| {
            let params = json!({ "capabilities": { "workspace": {
                "didChangeWatchedFiles": capabilities,
            }}});
            watch(&params, user).map(|request| {
                request.params["registrations"][0]["registerOptions"]["watchers"].clone()
            })
        };
        let both = json!({ "dynamicRegistration": true, "relativePatternSupport": true });
        assert_eq!(watchers(json!({}), Some(&dir)), None);
        assert_eq!(
            watchers(json!({ "relativePatternSupport": true }), Some(&dir)),
            None
        );
        let all = watchers(both.clone(), Some(&dir)).expect("a request");
        assert_eq!(
            all[2]["globPattern"],
            json!({ "baseUri": uri_of(&dir), "pattern": "jsonvet.toml" })
        );
        let shared = json!({ "dynamicRegistration": true });
        let count = |w: Option<Value>| w.and_then(|w| w.as_array().map(Vec::len));
        assert_eq!(count(watchers(shared, Some(&dir))), Some(2));
        assert_eq!(count(watchers(both.clone(), None)), Some(2));
        let missing = watchers(both, Some(&dir.join("missing"))).expect("a watch");
        assert_eq!(
            missing[2]["globPattern"],
            json!({
                "baseUri": uri_of(&dir), "pattern": "missing/jsonvet.toml"
            })
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_git_directory_above_the_workspace_does_not_widen_its_boundary() {
        let dir = folder("workspace-git-boundary");
        std::fs::create_dir_all(dir.join(".git")).expect("git directory");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { duplicate-key = \"ignore\" }\n",
        )
        .expect("parent config");
        std::fs::write(dir.join("secret.json"), "false").expect("parent schema");
        let workspace = dir.join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        let (client, _) =
            Client::start_with(json!({"rootUri": uri(&workspace), "capabilities": {}}));
        let file = uri(&workspace.join("a.json"));
        assert_eq!(
            client.open(&file, r#"{"a":1,"a":2}"#)["diagnostics"][0]["code"],
            "duplicate-key"
        );
        let published = client.open(&file, r#"{"$schema":"../secret.json"}"#);
        assert!(
            published["diagnostics"][0]["message"]
                .as_str()
                .expect("error")
                .contains("outside"),
            "{published}"
        );
        client.stop();
        // Without a workspace, an ambient repository still cannot widen the file's boundary.
        let (client, _) = Client::start(&json!({}));
        assert_eq!(
            client.open(&file, r#"{"a":1,"a":2}"#)["diagnostics"][0]["code"],
            "duplicate-key"
        );
        let published = client.open(&file, r#"{"$schema":"../secret.json"}"#);
        assert!(
            published["diagnostics"][0]["message"]
                .as_str()
                .expect("error")
                .contains("outside"),
            "{published}"
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_config_search_stops_at_the_workspace_folder_holding_the_file() {
        // `a` and `b` are workspace folders; the server's own working directory is elsewhere.
        let dir = folder("roots");
        let (a, b) = (dir.join("a"), dir.join("b"));
        for sub in [a.join("sub"), b.join("sub")] {
            std::fs::create_dir_all(sub).expect("a folder");
        }
        // Above both folders: never read.
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { duplicate-key = \"ignore\" }\n",
        )
        .expect("written");
        std::fs::write(
            a.join("jsonvet.toml"),
            "rules = { duplicate-key = \"warning\" }\n",
        )
        .expect("written");
        let text = "{\"a\": 1, \"a\": 2}";
        let severity = |published: Value| published["diagnostics"][0]["severity"].clone();
        let (client, _) = Client::start_with(json!({ "capabilities": {}, "rootUri": uri(&a) }));
        assert_eq!(severity(client.open(&uri(&a.join("sub/x.json")), text)), 2);
        client.stop();
        let folders = json!([{ "uri": uri(&a), "name": "a" }, { "uri": uri(&b), "name": "b" }]);
        let (client, _) = Client::start_with(json!({
            "capabilities": {}, "rootUri": uri(&b), "workspaceFolders": folders,
        }));
        assert_eq!(severity(client.open(&uri(&a.join("sub/x.json")), text)), 2);
        assert_eq!(severity(client.open(&uri(&b.join("sub/y.json")), text)), 1);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn workspace_folders_added_and_removed_later_move_the_search_stop() {
        let dir = folder("roots-changed");
        let (a, b) = (dir.join("a"), dir.join("b"));
        for sub in [a.join("sub"), b.join("sub")] {
            std::fs::create_dir_all(sub).expect("a folder");
        }
        for root in [&a, &b] {
            std::fs::write(
                root.join("jsonvet.toml"),
                "rules = { duplicate-key = \"warning\" }\n",
            )
            .expect("written");
        }
        let text = "{\"a\": 1, \"a\": 2}";
        let severity = |published: Value| published["diagnostics"][0]["severity"].clone();
        let folders = |path: &Path| json!([{ "uri": uri(path), "name": "f" }]);
        let (client, result) = Client::start_with(json!({
            "capabilities": {}, "workspaceFolders": folders(&a),
        }));
        assert_eq!(
            result["capabilities"]["workspace"]["workspaceFolders"]["changeNotifications"],
            true
        );
        let (x, y) = (uri(&a.join("sub/x.json")), uri(&b.join("sub/y.json")));
        assert_eq!(severity(client.open(&x, text)), 2);
        // Outside every folder, the search stops at the file's own folder.
        assert_eq!(severity(client.open(&y, text)), 1);
        client.notify(
            "workspace/didChangeWorkspaceFolders",
            json!({ "event": { "added": folders(&b), "removed": folders(&a) } }),
        );
        // Both open documents are checked again, in either order.
        let mut published: Vec<Value> = (0..2).map(|_| client.diagnostics()).collect();
        published.sort_by_key(|p| p["uri"].as_str().map(str::to_owned));
        assert_eq!(published[0]["uri"], x);
        assert_eq!(severity(published[0].clone()), 1);
        assert_eq!(severity(published[1].clone()), 2);
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_settings_change_queued_behind_others_checks_once() {
        let dir = folder("coalesce-watched");
        let file = uri(&dir.join("a.json"));
        let (mut client, _) = Client::start(&json!({}));
        client.open(&file, "{}");
        let slow = format!("{{{}\"b\": 0}}", "\"a\": 1, ".repeat(2_000));
        let change = |version: i32| {
            client.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": file, "version": version },
                    "contentChanges": [{ "text": slow }],
                }),
            );
        };
        // The first change is checked alone; the rest queue up behind it.
        change(2);
        change(3);
        let settings = json!({ "changes": [{ "uri": uri(&dir.join("jsonvet.toml")), "type": 2 }] });
        client.notify("workspace/didChangeWatchedFiles", settings.clone());
        client.notify("workspace/didChangeWatchedFiles", settings);
        client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": file } }),
        );
        let published = client
            .skipped
            .iter()
            .filter(|method| *method == "textDocument/publishDiagnostics")
            .count();
        assert!(published <= 2, "{published} publishes");
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queued_changes_are_checked_once_at_their_last_text() {
        let dir = folder("coalesce");
        let file = uri(&dir.join("a.json"));
        let (client, _) = Client::start(&json!({}));
        client.open(&file, "{}");
        // Slow enough to check that the changes queue up behind the first.
        let slow = format!("{{{}\"b\": 0}}", "\"a\": 1, ".repeat(2_000));
        let last = 100;
        for version in 2..=last {
            let text = if version == last {
                "{\"c\": 1, \"c\": 2}"
            } else {
                &slow
            };
            client.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": file, "version": version },
                    "contentChanges": [{ "text": text }],
                }),
            );
        }
        let mut count = 0;
        let final_check = loop {
            let params = client.diagnostics();
            count += 1;
            if params["version"] == last {
                break params;
            }
        };
        assert!(count < 10, "{count} publishes");
        let diagnostics = final_check["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["message"], "duplicate key $.c");
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn per_file_settings_apply_when_a_fix_is_resolved_and_to_formatting() {
        let dir = folder("per-file-resolve");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "rules = { byte-order-mark = \"error\" }\n\
             per-file-rules = [{ files = \"ignored.json5\", byte-order-mark = \"ignore\" }]\n\
             dialects = [\n\
               { files = \"*.json\", dialect = \"json\" },\n\
               { files = \"loose.json\", dialect = \"jsonc\" },\n\
             ]\n",
        )
        .expect("written");
        let (mut client, _) = Client::start(&json!({
            "textDocument": { "codeAction": {
                "dataSupport": true, "resolveSupport": { "properties": ["edit"] },
            }},
        }));
        let (kept, ignored) = (
            uri(&dir.join("kept.json5")),
            uri(&dir.join("ignored.json5")),
        );
        client.open(&kept, "\u{feff}{}");
        client.open(&ignored, "\u{feff}{}");
        let actions = client.request(
            "textDocument/codeAction",
            json!({ "textDocument": { "uri": kept }, "range": range((0, 0), (0, 1)) }),
        );
        let fix = actions[1].clone();
        assert_eq!(fix["kind"], FIX_ALL);
        let resolved = client.request("codeAction/resolve", fix.clone());
        assert_eq!(
            resolved["edit"]["changes"][&kept],
            json!([{ "range": range((0, 0), (0, 1)), "newText": "" }])
        );
        // The same fix, sent for the file whose rules leave the mark alone: nothing to fix.
        let mut stale = fix;
        stale["data"]["uri"] = json!(ignored);
        stale["data"]["revision"] = json!(2);
        assert_eq!(
            client.try_request("codeAction/resolve", stale),
            Err(lsp_server::ErrorCode::RequestFailed as i32)
        );
        // A comment is a syntax error in JSON, but `loose.json` is JSONC.
        let text = "{// c\n\"a\":1}";
        let (strict, loose) = (uri(&dir.join("strict.json")), uri(&dir.join("loose.json")));
        client.open(&strict, text);
        client.open(&loose, text);
        let options = json!({ "tabSize": 2, "insertSpaces": true });
        let config = jsonvet::Config::new(jsonvet::Dialect::Jsonc);
        let expected =
            jsonvet::format(text, &config, &jsonvet::FormatOptions::default()).expect("formatted");
        for (method, extra) in [
            ("textDocument/formatting", json!({})),
            (
                "textDocument/rangeFormatting",
                json!({ "range": range((0, 0), (2, 0)) }),
            ),
        ] {
            let mut params = json!({ "textDocument": { "uri": strict }, "options": options });
            params.as_object_mut().expect("params").extend(
                extra
                    .as_object()
                    .expect("extra")
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            assert_eq!(
                client.request(method, params.clone()),
                Value::Null,
                "{method}"
            );
            params["textDocument"]["uri"] = json!(loose);
            let edits = parse_edits(text, &client.request(method, params));
            assert_eq!(apply_owned(text, &edits), expected, "{method}");
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn edits_never_split_a_crlf() {
        let dir = folder("crlf-edits");
        let (mut client, _) = Client::start(&json!({}));
        let file = uri(&dir.join("a.json"));
        let whole = range((0, 0), (9, 0));
        // Each text, with what formatting and fixing all make of it.
        for (text, formatted, fixed) in [
            (
                "{\r\"a\": 1, // c\r\n\"b\": 2\r}\r",
                "{\r  \"a\": 1, // c\r  \"b\": 2\r}\r",
                "{\r\"a\": 1, // c\r\"b\": 2\r}\r",
            ),
            (
                "{\n\"a\": 1,\r\n\"b\": 2\n}\n",
                "{\n  \"a\": 1,\n  \"b\": 2\n}\n",
                "{\n\"a\": 1,\n\"b\": 2\n}\n",
            ),
        ] {
            let published = client.open(&file, text);
            let formatting = client.request(
                "textDocument/formatting",
                json!({ "textDocument": { "uri": file }, "options": {} }),
            );
            let actions = client.request(
                "textDocument/codeAction",
                json!({ "textDocument": { "uri": file }, "range": whole, "context": {} }),
            );
            let fix_all = actions
                .as_array()
                .and_then(|a| a.iter().find(|a| a["kind"] == FIX_ALL))
                .expect("fix all");
            let lines = Lines::new(text, false);
            let ends: Vec<_> = (0..lines.starts.len())
                .map(|n| {
                    lines.position(lines.offset(Some(&json!({ "line": n, "character": u32::MAX }))))
                })
                .collect();
            for value in [&published, &formatting, &actions] {
                let mut stack = vec![value];
                while let Some(value) = stack.pop() {
                    if let Some(line) = value.get("line").and_then(Value::as_u64) {
                        let end = &ends[usize::try_from(line).expect("line")];
                        assert!(
                            value["character"].as_u64() <= end["character"].as_u64(),
                            "{text:?}: {value} past {end}"
                        );
                    }
                    match value {
                        Value::Array(items) => stack.extend(items),
                        Value::Object(fields) => stack.extend(fields.values()),
                        _ => {}
                    }
                }
            }
            // `parse_edits` reads a position past the end of its line as the end, as clients do.
            assert_eq!(
                apply_owned(text, &parse_edits(text, &formatting)),
                formatted
            );
            let edits = &fix_all["edit"]["changes"][&file];
            assert_eq!(apply_owned(text, &parse_edits(text, edits)), fixed);
        }
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_change_with_several_full_texts_keeps_the_last() {
        let dir = folder("several-changes");
        let file = uri(&dir.join("a.json"));
        let (client, _) = Client::start(&json!({}));
        client.open(&file, "{}");
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 2 },
                "contentChanges": [{ "text": "{\"a\": 1, \"a\": 2}" }, { "text": "{\"a\": 1}" }],
            }),
        );
        assert_eq!(client.diagnostics()["diagnostics"], json!([]));
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_change_with_a_range_is_logged_once_and_drops_the_document() {
        let dir = folder("ranged-change");
        let file = uri(&dir.join("a.jsonc"));
        let (mut client, _) = Client::start(&json!({}));
        client.open(&file, "[1,]");
        // Full sync sends whole texts; this fragment would replace the document.
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 2 },
                "contentChanges": [{ "range": range((0, 2), (0, 3)), "text": "" }],
            }),
        );
        let log = loop {
            match receive(&client.connection) {
                Message::Notification(note) if note.method == "window/logMessage" => {
                    break note.params;
                }
                Message::Notification(note) => panic!("{note:?}"),
                _ => {}
            }
        };
        assert_eq!(log["type"], 2);
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": file, "version": 3 },
                "contentChanges": [{ "range": range((0, 1), (0, 1)), "text": " " }],
            }),
        );
        // The editor holds `[ 1]` now: no fix or edit may come from the old `[1,]`.
        let actions = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": file },
                "range": range((0, 3), (0, 3)),
                "context": { "diagnostics": [], "only": ["quickfix"] },
            }),
        );
        assert_eq!(actions, Value::Null);
        let edits = client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": file }, "options": { "tabSize": 2, "insertSpaces": true } }),
        );
        assert_eq!(edits, Value::Null);
        assert!(
            !client.skipped.iter().any(|m| m == "window/logMessage"),
            "{:?}",
            client.skipped
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn queued_requests_that_were_cancelled_or_outdated_get_errors() {
        let dir = folder("cancel");
        let (slow_file, file) = (uri(&dir.join("slow.json")), uri(&dir.join("a.json")));
        let (client, _) = Client::start(&json!({}));
        client.open(&file, "[1,]");
        client.open(&slow_file, "{}");
        let change = |uri: &str, text: &str| {
            client.notify(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": 2 },
                    "contentChanges": [{ "text": text }],
                }),
            );
        };
        let send = |id: i32, method: &str| {
            let params = json!({
                "textDocument": { "uri": file },
                "position": { "line": 0, "character": 1 },
            });
            let request = Request::new(RequestId::from(id), method.to_owned(), params);
            client
                .connection
                .sender
                .send(Message::Request(request))
                .expect("sent");
        };
        // Checking another document's long text holds the loop while the rest queue up.
        change(
            &slow_file,
            &format!("{{{}\"b\": 0}}", "\"a\": 1, ".repeat(20_000)),
        );
        send(100, "textDocument/formatting");
        client.notify("$/cancelRequest", json!({ "id": 100 }));
        send(101, "textDocument/hover");
        change(&file, "[2,]");
        send(102, "textDocument/formatting");
        let mut answers = Vec::new();
        while answers.len() < 3 {
            if let Message::Response(response) = receive(&client.connection) {
                let code = response.response_result.err().map(|error| error.code);
                answers.push((response.id, code));
            }
        }
        assert_eq!(
            answers,
            [
                (RequestId::from(100), Some(-32800)),
                (RequestId::from(101), Some(-32801)),
                (RequestId::from(102), None),
            ]
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn requests_take_and_give_utf8_positions_on_non_ascii_text() {
        let dir = folder("utf8-requests");
        std::fs::write(
            dir.join("jsonvet.toml"),
            "dialects = [{ files = \"*.json\", dialect = \"json\" }]\n",
        )
        .expect("written");
        let (mut client, result) =
            Client::start(&json!({ "general": { "positionEncodings": ["utf-8"] } }));
        assert_eq!(result["capabilities"]["positionEncoding"], "utf-8");
        // `é` is two bytes and one UTF-16 unit, `😀` four bytes and two units: the trailing
        // comma is at byte 12 and unit 9.
        let file = uri(&dir.join("a.json"));
        let text = "{\"é😀\":[1,],\n\"b\":2}";
        client.open(&file, text);
        let actions = client.request(
            "textDocument/codeAction",
            json!({
                "textDocument": { "uri": file },
                "range": range((0, 12), (0, 12)),
                "context": { "only": ["quickfix"] },
            }),
        );
        assert_eq!(actions[0]["title"], "Remove the trailing comma");
        assert_eq!(
            actions[0]["edit"]["changes"][&file],
            json!([{ "range": range((0, 12), (0, 13)), "newText": "" }])
        );
        let text = "{\"é😀\":[1,2],\n\"b\":   \"ü\"}";
        client.open(&file, text);
        let result = client.request(
            "textDocument/formatting",
            json!({ "textDocument": { "uri": file }, "options": {} }),
        );
        let config = jsonvet::Config::new(jsonvet::Dialect::Json);
        let expected =
            jsonvet::format(text, &config, &jsonvet::FormatOptions::default()).expect("formatted");
        assert_eq!(
            apply_owned(text, &parse_edits_in(text, &result, true)),
            expected
        );
        client.stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn background_downloads_do_not_start_concurrently() {
        use std::{cell::OnceCell, sync::mpsc, time::Duration};

        let (queue, ended) = mpsc::channel();
        let (started, observed) = mpsc::channel();
        let (resume, gate) = mpsc::sync_channel(0);
        let timeout = Duration::from_secs(5);
        let worker = super::DownloadWorker::new(queue, move |url| {
            started.send(url.to_owned()).expect("started");
            gate.recv_timeout(timeout).expect("release");
            if url == "first" {
                Err("failed".to_owned())
            } else {
                Ok(())
            }
        });
        let downloads = super::Downloads {
            worker: OnceCell::from(worker.expect("worker started")),
            ..super::Downloads::default()
        };
        let next = || observed.recv_timeout(timeout).expect("download started");
        let release = || {
            // The worker has signalled it is about to wait. A disconnected gate fails loudly.
            resume.send(()).expect("release worker");
        };

        assert!(!downloads.selected("fresh".to_owned(), true).retry);
        assert!(!downloads.selected("first".to_owned(), false).retry);
        assert_eq!(next(), "first");
        for i in 0..super::PENDING_DOWNLOADS {
            downloads.start(&format!("queued-{i}"));
        }
        assert_eq!(observed.try_recv(), Err(mpsc::TryRecvError::Empty));

        let client = super::Client {
            downloads,
            ..super::Client::from_params(&json!({}), false)
        };
        let overflow = ["overflow-a", "overflow-b"];
        let mut documents = std::collections::HashMap::from(overflow.map(|url| {
            let remote = client.downloads.selected(url.to_owned(), false);
            assert!(remote.retry);
            let document = super::Document {
                text: "{}".to_owned(),
                version: None,
                revision: 1,
                schemas: BTreeSet::new(),
                scans: super::Scans {
                    remote: Some(remote),
                    ..super::Scans::default()
                },
            };
            (format!("file:///{url}.json"), document)
        }));
        for i in 0..overflow.len() {
            release();
            assert_eq!(next(), format!("queued-{i}"));
            let super::Event::Downloaded { url, result } =
                ended.recv_timeout(timeout).expect("finished download")
            else {
                panic!("expected download result");
            };
            let replies: Vec<_> =
                super::after_download(&url, result, &mut documents, &client).collect();
            if i == 0 {
                assert!(
                    matches!(replies.as_slice(), [Message::Notification(note)] if note.method == "window/logMessage")
                );
            } else {
                assert!(replies.is_empty());
            }
            let tried = client.downloads.tried.borrow();
            assert_eq!(
                overflow.iter().filter(|url| tried.contains(**url)).count(),
                i + 1
            );
            for document in documents.values() {
                let remote = document.scans.remote.as_ref().expect("waiting schema");
                assert_eq!(remote.retry, !tried.contains(&remote.url));
            }
        }

        for i in overflow.len()..super::PENDING_DOWNLOADS {
            release();
            assert_eq!(next(), format!("queued-{i}"));
        }
        let mut waiting = BTreeSet::from(overflow);
        for _ in overflow {
            release();
            assert!(waiting.remove(next().as_str()));
        }
        client.downloads.start("abandoned on shutdown");
        drop(client);
        release();
        assert_eq!(
            observed.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_worker_can_start_after_a_startup_error_is_logged_once() {
        let (queue, events) = std::sync::mpsc::channel();
        let downloads = super::Downloads {
            queue: Some(queue),
            ..super::Downloads::default()
        };
        let url = "https://example.test/schema.json";
        assert!(!downloads.start_with(url, |_| Err(std::io::Error::other("first failure"))));
        assert!(
            matches!(events.try_recv(), Ok(super::Event::Downloaded { url: failed, result: Err(error) })
            if failed == url && error == "first failure")
        );
        assert!(!downloads.start_with(url, |_| Err(std::io::Error::other("second failure"))));
        assert!(matches!(
            events.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert!(downloads.start_with(url, |queue| super::DownloadWorker::new(queue, |_| Ok(()))));
        assert!(
            matches!(events.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(super::Event::Downloaded { url: fetched, result: Ok(()) }) if fetched == url)
        );
    }

    #[test]
    fn a_session_downloads_at_most_a_fixed_number_of_remote_schemas() {
        use std::time::Duration;
        let (queue, events) = std::sync::mpsc::channel();
        let worker = super::DownloadWorker::new(queue.clone(), |url| {
            if url.contains(".json") {
                Ok(())
            } else {
                Err("404".to_owned())
            }
        });
        let client = super::Client {
            downloads: super::Downloads {
                queue: Some(queue),
                worker: std::cell::OnceCell::from(worker.expect("worker started")),
                ..super::Downloads::default()
            },
            ..super::Client::from_params(&json!({}), false)
        };
        let mut documents = std::collections::HashMap::new();
        let mut finish = |expected: &str| -> Vec<Message> {
            match events.recv_timeout(Duration::from_secs(10)) {
                Ok(super::Event::Downloaded { url, result }) => {
                    assert_eq!(url, expected);
                    super::after_download(&url, result, &mut documents, &client).collect()
                }
                other => panic!("{other:?}"),
            }
        };
        // Typing a `$schema` value names a new URL at each key stroke. A URL that cannot be
        // downloaded does not use up the session's downloads.
        let typed = "https://example.test/schemas";
        for end in 21..=typed.len() {
            assert!(client.downloads.start(&typed[..end]));
            assert_eq!(finish(&typed[..end]).len(), 1, "a logged failure");
        }
        for i in 0..crate::catalog::MAX_REMOTE_DOWNLOADS {
            let url = format!("https://example.test/{i}.json");
            assert!(client.downloads.start(&url));
            assert!(finish(&url).is_empty());
        }
        let past = ["https://example.test/a.json", "https://example.test/b.json"];
        for url in past {
            assert!(!client.downloads.start(url), "{url}");
        }
        let logged = finish(past[0]);
        assert!(
            matches!(logged.as_slice(), [Message::Notification(note)]
            if note.params["message"].as_str().is_some_and(|text| text.contains("per session"))),
            "{logged:?}"
        );
        assert!(events.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_download_runs_once_a_session_and_reports_its_end() {
        use std::{cell::OnceCell, sync::mpsc, time::Duration};

        let (queue, ended) = mpsc::channel();
        let worker = super::DownloadWorker::new(queue, |url| {
            if url.ends_with("bad.json") {
                Err("404".to_owned())
            } else {
                Ok(())
            }
        });
        let downloads = super::Downloads {
            worker: OnceCell::from(worker.expect("worker started")),
            ..super::Downloads::default()
        };
        let next = || match ended.recv_timeout(Duration::from_secs(10)) {
            Ok(super::Event::Downloaded { url, result }) => (url, result),
            other => panic!("{other:?}"),
        };
        let good = "https://example.com/a.json";
        let bad = "https://example.com/bad.json";
        downloads.start(good);
        assert_eq!(next(), (good.to_owned(), Ok(())));
        downloads.start(good);
        downloads.start(bad);
        downloads.start(bad);
        assert_eq!(next(), (bad.to_owned(), Err("404".to_owned())));
        assert!(ended.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn a_failed_download_is_tried_again_after_a_week_or_a_settings_change() {
        use std::time::{Duration, SystemTime};
        let (queue, events) = std::sync::mpsc::channel();
        let worker = super::DownloadWorker::new(queue, |_| Err("offline".to_owned()));
        let client = super::Client {
            downloads: super::Downloads {
                worker: std::cell::OnceCell::from(worker.expect("worker started")),
                ..super::Downloads::default()
            },
            ..super::Client::from_params(&json!({}), false)
        };
        let downloads = &client.downloads;
        let url = "https://example.test/a.json";
        let tried = || {
            let Ok(super::Event::Downloaded { url, result }) =
                events.recv_timeout(Duration::from_millis(500))
            else {
                return false;
            };
            let mut documents = std::collections::HashMap::new();
            super::after_download(&url, result, &mut documents, &client).for_each(drop);
            true
        };
        assert!(downloads.start(url));
        assert!(tried());
        assert!(downloads.start(url));
        assert!(!tried(), "tried again at once");
        let week = Duration::from_secs(crate::catalog::WEEK);
        let ended = SystemTime::now().checked_sub(week).expect("a time");
        downloads.ended.borrow_mut().insert(url.to_owned(), ended);
        assert!(downloads.start(url));
        assert!(tried(), "not tried again a week later");
        downloads.forget_ended();
        assert!(downloads.start(url));
        assert!(tried(), "not tried again after a settings change");
    }

    #[test]
    fn a_queued_url_uses_the_current_allowlist() {
        const URL: &str = "https://example.test/queued.json";
        let dir = folder("download-permissions");
        let config = dir.join("jsonvet.toml");
        std::fs::write(&config, "remote-schemas = [\"https://example.test/\"]").expect("config");
        ureq::unversioned::transport::set_handler(URL, 404, &[("content-length", "0")], b"");
        let download = || super::download_schema(Some(&config), URL).expect_err("no schema");
        let error = download();
        assert!(error.contains("404"), "{error}");
        std::fs::remove_file(&config).expect("revoke allowlist");
        let error = download();
        assert!(
            error.contains("not under a remote-schemas prefix"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
