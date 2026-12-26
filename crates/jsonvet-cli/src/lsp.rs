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
mod tests;
