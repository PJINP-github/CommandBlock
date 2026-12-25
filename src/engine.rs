use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use crate::ipc::{Candidate, DomainKind};

const MISS_ALIAS: &str = "未找到别名";
const TAB_HINT: &str = "按 Tab 查看可用域";
const RESERVED_HINT: &str = "预留模式，尚未实现";

#[derive(Debug, Clone)]
pub struct Shortcuts {
    settings: Settings,
    domains: BTreeMap<String, DomainDef>,
    files: Vec<PathShortcut>,
    folders: Vec<PathShortcut>,
    apps: Vec<AppShortcut>,
    aliases: Vec<AliasEntry>,
    reserved: Vec<ReservedMode>,
    allow_shell: bool,
    require_confirm_for_shell: bool,
    shell_allow: Vec<String>,
    action_timeout: Duration,
    backend_exe: String,
    backend_pool: usize,
    backend_threads: usize,
}

#[derive(Debug, Clone)]
struct Settings {
    expand_env: bool,
    case_sensitive: bool,
    resolve_order: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct DomainDef {
    kind: String,
    #[serde(default)]
    open: String,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Clone)]
struct PathShortcut {
    alias: String,
    path: String,
}

#[derive(Debug, Clone)]
struct AppShortcut {
    alias: String,
    path: String,
    args: Vec<String>,
    cwd: String,
    env: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
struct AliasEntry {
    key: String,
    target: String,
}

#[derive(Debug, Clone)]
struct ReservedMode {
    prefix: String,
    description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryKind {
    Plain,
    Domain(String),
    Reserved(String),
    UnknownDomain(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandQuery {
    pub raw: String,
    pub prefix: String,
    pub body: String,
    pub kind: QueryKind,
    pub description: String,
}

impl CommandQuery {
    pub fn is_plain(&self) -> bool {
        matches!(self.kind, QueryKind::Plain)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    OpenFile(PathBuf),
    OpenFolder(PathBuf),
    LaunchApp {
        path: PathBuf,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        env: Vec<(String, String)>,
    },
    RunAction(String),
    OpenUrl(String),
    CopyText(String),
    ShowMessage(String),
}

pub trait Provider: Send + Sync {
    fn query(&self, query: &CommandQuery) -> Option<(Vec<Candidate>, Option<String>)>;
}

pub struct Router {
    providers: Vec<Box<dyn Provider>>,
}

impl Default for Router {
    fn default() -> Self {
        Self::new()
    }
}

impl Router {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    pub fn push(&mut self, provider: Box<dyn Provider>) {
        self.providers.push(provider);
    }

    pub fn query(&self, query: &CommandQuery) -> (Vec<Candidate>, Option<String>) {
        for provider in &self.providers {
            if let Some(hit) = provider.query(query) {
                return hit;
            }
        }
        (Vec::new(), Some("没有匹配的处理器".to_string()))
    }
}

pub trait Opener: Send + Sync {
    fn open_file(&self, path: &Path) -> Result<(), String>;
    fn open_folder(&self, path: &Path) -> Result<(), String>;
    fn launch_app(
        &self,
        path: &Path,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<(), String>;
    fn open_url(&self, url: &str) -> Result<(), String>;
    fn copy_text(&self, text: &str) -> Result<(), String>;
}

pub struct SystemOpener;

impl Opener for SystemOpener {
    fn open_file(&self, path: &Path) -> Result<(), String> {
        start_target(path)
    }

    fn open_folder(&self, path: &Path) -> Result<(), String> {
        let mut command = Command::new("explorer");
        command.arg(path);
        spawn(command)
    }

    fn launch_app(
        &self,
        path: &Path,
        args: &[String],
        cwd: Option<&Path>,
        env: &[(String, String)],
    ) -> Result<(), String> {
        let mut command = Command::new(path);
        command.args(args);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        spawn(command)
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        start_target(Path::new(url))
    }

    fn copy_text(&self, text: &str) -> Result<(), String> {
        let mut command = Command::new("powershell");
        command.args([
            "-NoProfile",
            "-Command",
            "Set-Clipboard -Value $env:CB_COPY",
        ]);
        command.env("CB_COPY", text);
        spawn(command).map_err(|_| "无法复制".to_string())
    }
}

pub fn backend_exe_spec() -> String {
    load_shortcuts().backend_exe
}

/// Backend processes the frontend keeps. The panel cannot pass this either.
pub const MAX_BACKENDS: usize = 3;

/// `pool` is the process count and `threads` is the pool inside each process.
/// Their product stays at or under [`MAX_BACKENDS`].
pub fn fit_backend_budget(pool: u32, threads: u32) -> (usize, usize) {
    let pool = usize::try_from(pool).unwrap_or(1).clamp(1, MAX_BACKENDS);
    let mut threads = usize::try_from(threads).unwrap_or(1).clamp(1, MAX_BACKENDS);
    let share = (MAX_BACKENDS / pool).max(1);
    threads = threads.min(share);
    (pool, threads)
}

pub fn backend_pool() -> usize {
    load_shortcuts().backend_pool
}

pub fn backend_threads() -> usize {
    load_shortcuts().backend_threads
}

pub fn load_shortcuts() -> Shortcuts {
    let Some(text) = read_config_text() else {
        if config_path().is_none() {
            tracing::info!(role = "backend", "shortcuts missing");
        } else {
            tracing::info!(role = "backend", "shortcuts unreadable");
        }
        return Shortcuts::builtin();
    };
    match parse_document(&text) {
        Ok(shortcuts) => shortcuts,
        Err(err) => {
            tracing::warn!(role = "backend", error = %err, "shortcuts");
            Shortcuts::builtin()
        }
    }
}

fn config_path() -> Option<std::path::PathBuf> {
    if let Ok(path) = std::env::var("CB_CONFIG") {
        return Some(std::path::PathBuf::from(path));
    }
    crate::paths::config_file()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    secs: u64,
    nanos: u32,
    len: u64,
}

impl FileStamp {
    fn from_modified(modified: std::time::SystemTime, len: u64) -> Self {
        let dur = modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            secs: dur.as_secs(),
            nanos: dur.subsec_nanos(),
            len,
        }
    }
}

pub fn config_stamp() -> Option<FileStamp> {
    let path = config_path()?;
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp::from_modified(meta.modified().ok()?, meta.len()))
}

pub(crate) struct LoadedIndex {
    pub shortcuts: Shortcuts,
    pub status: &'static str,
    pub stamp: Option<FileStamp>,
}

enum IndexPhase {
    Open,
    Align,
}

struct ResolvedIndex {
    shortcuts: Shortcuts,
    status: &'static str,
    stamp: Option<FileStamp>,
    write: Option<String>,
    warn: bool,
}

/// Reads `data/temp/index.cache` first. A stamp mismatch stays on that cache until `align_index`.
pub(crate) fn open_index() -> LoadedIndex {
    let live_stamp = config_stamp();
    let cache_text = read_index_cache();
    if cache_text.is_some() {
        let resolved = resolve_index(live_stamp, None, cache_text.as_deref(), IndexPhase::Open);
        if resolved.status == "cache" {
            return finish_index(resolved);
        }
    }
    let live_text = read_config_text();
    finish_index(resolve_index(
        live_stamp,
        live_text.as_deref(),
        cache_text.as_deref(),
        IndexPhase::Align,
    ))
}

pub(crate) fn align_index() -> LoadedIndex {
    let live_stamp = config_stamp();
    let live_text = read_config_text();
    let cache_text = read_index_cache();
    finish_index(resolve_index(
        live_stamp,
        live_text.as_deref(),
        cache_text.as_deref(),
        IndexPhase::Align,
    ))
}

fn resolve_index(
    live_stamp: Option<FileStamp>,
    live_text: Option<&str>,
    cache_text: Option<&str>,
    phase: IndexPhase,
) -> ResolvedIndex {
    let cached = cache_text.and_then(decode_index_cache);
    if let Some((stamp, body)) = cached.as_ref() {
        let fresh = live_stamp == Some(*stamp);
        let prefer_cache = fresh || matches!(phase, IndexPhase::Open);
        if prefer_cache && let Ok(shortcuts) = parse_document(body) {
            return ResolvedIndex {
                shortcuts,
                status: "cache",
                stamp: if live_stamp.is_none() {
                    None
                } else {
                    Some(*stamp)
                },
                write: None,
                warn: live_stamp.is_none(),
            };
        }
    }
    if let Some(text) = live_text
        && let Ok(shortcuts) = parse_document(text)
    {
        let write = live_stamp.and_then(|stamp| {
            let encoded = encode_index_cache(stamp, text);
            if cache_text == Some(encoded.as_str()) {
                None
            } else {
                Some(encoded)
            }
        });
        return ResolvedIndex {
            shortcuts,
            status: "ready",
            stamp: live_stamp,
            write,
            warn: false,
        };
    }
    if let Some((_, body)) = cached.as_ref()
        && let Ok(shortcuts) = parse_document(body)
    {
        return ResolvedIndex {
            shortcuts,
            status: "cache",
            stamp: live_stamp,
            write: None,
            warn: true,
        };
    }
    ResolvedIndex {
        shortcuts: Shortcuts::builtin(),
        status: "empty",
        stamp: live_stamp,
        write: None,
        warn: true,
    }
}

fn finish_index(resolved: ResolvedIndex) -> LoadedIndex {
    if let Some(body) = resolved.write.as_deref() {
        write_index_cache(body);
        note_aligned();
    }
    if resolved.warn {
        warn_config_once();
    }
    LoadedIndex {
        shortcuts: resolved.shortcuts,
        status: resolved.status,
        stamp: resolved.stamp,
    }
}

fn encode_index_cache(stamp: FileStamp, body: &str) -> String {
    format!(
        "cb-index 1 {} {} {}\n{body}",
        stamp.secs, stamp.nanos, stamp.len
    )
}

fn decode_index_cache(text: &str) -> Option<(FileStamp, String)> {
    let (header, body) = text.split_once('\n')?;
    let mut parts = header.trim_end_matches('\r').split_whitespace();
    if parts.next() != Some("cb-index") || parts.next() != Some("1") {
        return None;
    }
    let secs = parts.next()?.parse().ok()?;
    let nanos = parts.next()?.parse().ok()?;
    let len = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((FileStamp { secs, nanos, len }, body.to_string()))
}

fn index_cache_path() -> std::path::PathBuf {
    crate::paths::temp_dir().join("index.cache")
}

fn read_index_cache() -> Option<String> {
    std::fs::read_to_string(index_cache_path()).ok()
}

fn write_index_cache(body: &str) {
    let dir = crate::paths::temp_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if std::fs::write(index_cache_path(), body).is_err() {
        tracing::warn!(role = "backend", "index cache");
    }
}

fn warn_config_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    tracing::warn!(role = "backend", "config unavailable");
    #[cfg(not(test))]
    crate::journal::note("backend", "配置不可用");
}

fn note_aligned() {
    tracing::info!(role = "backend", "index aligned");
    #[cfg(not(test))]
    crate::journal::note("backend", "索引已对齐");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutKind {
    File,
    Folder,
    App,
    Url,
    Text,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AddShortcutError {
    Duplicate,
    EmptyAlias,
    BadAlias,
    EmptyTarget,
    BadTarget,
    Save,
}

pub fn save_new_shortcut(
    kind: ShortcutKind,
    alias: &str,
    target: &str,
) -> Result<(), AddShortcutError> {
    let path = config_path().ok_or(AddShortcutError::Save)?;
    let text = std::fs::read_to_string(&path).map_err(|_| AddShortcutError::Save)?;
    let next = append_shortcut(&text, kind, alias, target)?;
    std::fs::write(&path, next).map_err(|_| AddShortcutError::Save)?;
    Ok(())
}

pub fn append_shortcut(
    document: &str,
    kind: ShortcutKind,
    alias: &str,
    target: &str,
) -> Result<String, AddShortcutError> {
    let alias = alias.trim();
    let target = target.trim();
    if alias.is_empty() {
        return Err(AddShortcutError::EmptyAlias);
    }
    if !alias_chars_ok(alias) {
        return Err(AddShortcutError::BadAlias);
    }
    if target.is_empty() || target.contains('\n') || target.contains('\r') {
        return Err(AddShortcutError::EmptyTarget);
    }
    if kind == ShortcutKind::Url && !is_http(target) {
        return Err(AddShortcutError::BadTarget);
    }
    let shortcuts = parse_document(document).map_err(|_| AddShortcutError::Save)?;
    if shortcut_taken(&shortcuts, kind, alias) {
        return Err(AddShortcutError::Duplicate);
    }
    let newline = if document.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines: Vec<String> = document.lines().map(str::to_string).collect();
    let mut edits = Vec::new();
    if let Some(group) = kind.group() {
        let at = insertion_line(&lines, &["shortcuts", group]).ok_or(AddShortcutError::Save)?;
        edits.push((at, shortcut_block(kind, alias, target)));
    }
    let at =
        insertion_line(&lines, &["shortcut_index", "aliases"]).ok_or(AddShortcutError::Save)?;
    edits.push((at, alias_block(kind, alias, target)));
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
    for (at, block) in edits {
        splice_lines(&mut lines, at, &block);
    }
    let mut out = lines.join(newline);
    if !out.ends_with(newline) {
        out.push_str(newline);
    }
    Ok(out)
}

fn alias_chars_ok(alias: &str) -> bool {
    alias
        .chars()
        .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-' || ch == '.')
}

fn shortcut_taken(shortcuts: &Shortcuts, kind: ShortcutKind, alias: &str) -> bool {
    let key = format!("{}{alias}", kind.prefix());
    if shortcuts
        .aliases
        .iter()
        .any(|entry| same(shortcuts, &entry.key, &key))
    {
        return true;
    }
    match kind {
        ShortcutKind::File => shortcuts
            .files
            .iter()
            .any(|item| same(shortcuts, &item.alias, alias)),
        ShortcutKind::Folder => shortcuts
            .folders
            .iter()
            .any(|item| same(shortcuts, &item.alias, alias)),
        ShortcutKind::App => shortcuts
            .apps
            .iter()
            .any(|item| same(shortcuts, &item.alias, alias)),
        ShortcutKind::Url | ShortcutKind::Text => false,
    }
}

impl ShortcutKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::File => "f:",
            Self::Folder => "d:",
            Self::App => "a:",
            Self::Url => "u:",
            Self::Text => "t:",
        }
    }

    fn group(self) -> Option<&'static str> {
        match self {
            Self::File => Some("files"),
            Self::Folder => Some("folders"),
            Self::App => Some("apps"),
            Self::Url | Self::Text => None,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::File => "文件快捷索引",
            Self::Folder => "目录快捷索引",
            Self::App => "应用快捷索引",
            Self::Url => "URL 快捷索引",
            Self::Text => "文本快捷索引",
        }
    }
}

fn yaml_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn shortcut_block(kind: ShortcutKind, alias: &str, target: &str) -> String {
    let alias = yaml_quote(alias);
    let target = yaml_quote(target);
    match kind {
        ShortcutKind::App => format!(
            "    - alias: {alias}\n      path: {target}\n      args: []\n      cwd: ''\n      env: {{}}\n      open: default\n"
        ),
        ShortcutKind::File | ShortcutKind::Folder => {
            format!("    - alias: {alias}\n      path: {target}\n      open: default\n")
        }
        ShortcutKind::Url | ShortcutKind::Text => String::new(),
    }
}

fn alias_block(kind: ShortcutKind, alias: &str, target: &str) -> String {
    let key = yaml_quote(&format!("{}{alias}", kind.prefix()));
    let target = yaml_quote(&format!("{}{target}", kind.prefix()));
    let description = yaml_quote(kind.description());
    format!("    - key: {key}\n      target: {target}\n      description: {description}\n")
}

fn insertion_line(lines: &[String], path: &[&str]) -> Option<usize> {
    let key_at = locate_key(lines, path)?;
    let key_indent = leading_spaces(&lines[key_at]);
    for (index, line) in lines.iter().enumerate().skip(key_at + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if leading_spaces(line) <= key_indent {
            return Some(index);
        }
    }
    Some(lines.len())
}

fn locate_key(lines: &[String], path: &[&str]) -> Option<usize> {
    let mut from = 0;
    let mut parent_indent = None;
    let mut found = 0;
    for key in path {
        let wanted = format!("{key}:");
        let mut next = None;
        for (index, line) in lines.iter().enumerate().skip(from) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = leading_spaces(line);
            if let Some(limit) = parent_indent
                && indent <= limit
            {
                break;
            }
            if parent_indent.is_none() && indent != 0 {
                continue;
            }
            if trimmed == wanted {
                next = Some((index, indent));
                break;
            }
        }
        let (index, indent) = next?;
        from = index + 1;
        parent_indent = Some(indent);
        found = index;
    }
    Some(found)
}

fn leading_spaces(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
}

fn splice_lines(lines: &mut Vec<String>, at: usize, block: &str) {
    let extra: Vec<String> = block.lines().map(str::to_string).collect();
    for (offset, line) in extra.into_iter().enumerate() {
        lines.insert(at + offset, line);
    }
}

pub fn parse_document(text: &str) -> Result<Shortcuts, String> {
    let raw: RawFile = serde_yaml::from_str(text).map_err(|err| err.to_string())?;
    Ok(Shortcuts::from_raw(raw))
}

pub fn parse(shortcuts: &Shortcuts, raw: &str) -> CommandQuery {
    let trimmed = raw.trim();
    if let Some((prefix, domain)) = longest_prefix(shortcuts, trimmed, &shortcuts.domains) {
        let body = trimmed[prefix.len()..].trim().to_string();
        return CommandQuery {
            raw: trimmed.to_string(),
            prefix,
            body,
            description: if domain.description.is_empty() {
                domain.open.clone()
            } else {
                domain.description.clone()
            },
            kind: QueryKind::Domain(domain.kind.clone()),
        };
    }
    if let Some((prefix, mode)) = longest_reserved(shortcuts, trimmed) {
        let body = trimmed[prefix.len()..].trim().to_string();
        return CommandQuery {
            raw: trimmed.to_string(),
            prefix,
            body,
            description: mode.description.clone(),
            kind: QueryKind::Reserved(mode.prefix.clone()),
        };
    }
    if let Some(name) = unknown_domain_name(trimmed) {
        return CommandQuery {
            raw: trimmed.to_string(),
            prefix: format!("{name}:"),
            body: String::new(),
            description: String::new(),
            kind: QueryKind::UnknownDomain(name),
        };
    }
    CommandQuery {
        raw: trimmed.to_string(),
        prefix: String::new(),
        body: trimmed.to_string(),
        description: String::new(),
        kind: QueryKind::Plain,
    }
}

pub fn query(shortcuts: &Shortcuts, raw: &str) -> (Vec<Candidate>, Option<String>) {
    let parsed = parse(shortcuts, raw);
    match prepare_query(shortcuts, &parsed) {
        Ok(outcome) => (vec![candidate(&parsed, &outcome)], None),
        Err(hint) => (Vec::new(), Some(hint)),
    }
}

pub fn slash_commands() -> &'static [&'static str] {
    &["panel", "setting", "voice"]
}

pub fn exact_slash_command(shortcuts: &Shortcuts, raw: &str) -> Option<&'static str> {
    let body = raw.trim().strip_prefix('/')?;
    slash_commands()
        .iter()
        .copied()
        .find(|name| same(shortcuts, name, body))
}

pub fn path_suffix(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars {
        return path.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let keep = max_chars - 1;
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{tail}")
}

pub fn completion_suffix(
    shortcuts: &Shortcuts,
    history: &[crate::journal::OpenHit],
    raw: &str,
) -> Option<String> {
    if raw.trim().starts_with('/') {
        return slash_suffix(shortcuts, raw);
    }
    let parsed = parse(shortcuts, raw);
    let QueryKind::Domain(kind) = &parsed.kind else {
        return None;
    };
    // One character after the colon is the preview. An empty body, or a body that
    // already contains an argument, has nothing to paint.
    if parsed.body.chars().count() < 1 || parsed.body.chars().any(char::is_whitespace) {
        return None;
    }
    let mut names: Vec<(String, i32)> = Vec::new();
    let mut push = |name: &str, score: i32| {
        let name = name.trim();
        if name.is_empty() || name.contains('\\') || name.contains('/') || name.contains(":/") {
            return;
        }
        if let Some(slot) = names.iter_mut().find(|item| item.0 == name) {
            slot.1 = slot.1.max(score);
        } else {
            names.push((name.to_string(), score));
        }
    };
    match kind.as_str() {
        "file" => {
            for item in &shortcuts.files {
                push(&item.alias, 100);
            }
        }
        "folder" => {
            for item in &shortcuts.folders {
                push(&item.alias, 100);
            }
        }
        "app" => {
            for item in &shortcuts.apps {
                push(&item.alias, 100);
            }
        }
        "action" => {
            for action in crate::actions::all() {
                push(action.id(), 100);
                for alias in action.aliases() {
                    push(alias, 100);
                }
            }
        }
        _ => {}
    }
    for alias in &shortcuts.aliases {
        if let Some(body) = strip_prefix_loose(
            &alias.key,
            &parsed.prefix,
            shortcuts.settings.case_sensitive,
        ) {
            push(body, 100);
        }
    }
    let history_kind = match kind.as_str() {
        "file" => "文件",
        "folder" => "文件夹",
        "app" => "应用",
        "url" => "链接",
        "action" => "动作",
        "text" => "文本",
        _ => "",
    };
    for hit in history {
        if hit.kind != history_kind {
            continue;
        }
        // The open log stores the file name. That name is not a shortcut, so it
        // only raises the alias whose path ends with it.
        let score = 1_000 + i32::try_from(hit.count).unwrap_or(i32::MAX) * 10;
        for slot in &mut names {
            if history_matches(shortcuts, kind, &slot.0, &hit.name) {
                slot.1 = slot.1.max(score);
            }
        }
    }
    names.sort_by(|left, right| right.1.cmp(&left.1).then(left.0.cmp(&right.0)));
    let case_sensitive = shortcuts.settings.case_sensitive;
    for (name, _) in &names {
        if !starts_with_loose(name, &parsed.body, case_sensitive) {
            continue;
        }
        let rest = remainder(name, &parsed.body);
        if rest.is_empty() {
            return None;
        }
        return Some(rest);
    }
    None
}

fn history_matches(shortcuts: &Shortcuts, kind: &str, candidate: &str, hit_name: &str) -> bool {
    if same(shortcuts, candidate, hit_name) {
        return true;
    }
    match kind {
        "file" | "folder" | "app" => configured_leaf(shortcuts, kind, candidate)
            .is_some_and(|leaf| same(shortcuts, &leaf, hit_name)),
        _ => false,
    }
}

fn configured_leaf(shortcuts: &Shortcuts, kind: &str, name: &str) -> Option<String> {
    let path = match kind {
        "file" => path_of(&shortcuts.files, shortcuts, name),
        "folder" => path_of(&shortcuts.folders, shortcuts, name),
        "app" => shortcuts
            .apps
            .iter()
            .find(|item| same(shortcuts, &item.alias, name))
            .map(|item| item.path.clone()),
        _ => None,
    };
    let path = path.or_else(|| index_target_body(shortcuts, kind, name))?;
    let leaf = Path::new(&path).file_name()?.to_string_lossy().into_owned();
    if leaf.is_empty() { None } else { Some(leaf) }
}

fn path_of(items: &[PathShortcut], shortcuts: &Shortcuts, name: &str) -> Option<String> {
    items
        .iter()
        .find(|item| same(shortcuts, &item.alias, name))
        .map(|item| item.path.clone())
}

fn index_target_body(shortcuts: &Shortcuts, kind: &str, name: &str) -> Option<String> {
    let prefix = match kind {
        "file" => "f:",
        "folder" => "d:",
        "app" => "a:",
        _ => return None,
    };
    let key = format!("{prefix}{name}");
    let entry = shortcuts
        .aliases
        .iter()
        .find(|item| same(shortcuts, &item.key, &key))?;
    let body = strip_prefix_loose(&entry.target, prefix, shortcuts.settings.case_sensitive)?;
    if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    }
}

fn slash_suffix(shortcuts: &Shortcuts, raw: &str) -> Option<String> {
    let body = raw.trim().strip_prefix('/')?;
    if body.chars().count() < 1 || body.chars().any(char::is_whitespace) {
        return None;
    }
    let case_sensitive = shortcuts.settings.case_sensitive;
    for name in slash_commands() {
        if !starts_with_loose(name, body, case_sensitive) {
            continue;
        }
        let rest = remainder(name, body);
        if rest.is_empty() {
            return None;
        }
        return Some(rest);
    }
    None
}

pub fn is_run_action(shortcuts: &Shortcuts, raw: &str) -> bool {
    let parsed = parse(shortcuts, raw);
    matches!(prepare_query(shortcuts, &parsed), Ok(Outcome::RunAction(_)))
}

pub fn execute(shortcuts: &Shortcuts, raw: &str, opener: &dyn Opener) -> Result<String, String> {
    let parsed = parse(shortcuts, raw);
    if parsed.is_plain() {
        return Ok(String::new());
    }
    let outcome = prepare_query(shortcuts, &parsed)?;
    dispatch(shortcuts, outcome, opener)
}

fn prepare_query(shortcuts: &Shortcuts, parsed: &CommandQuery) -> Result<Outcome, String> {
    match &parsed.kind {
        QueryKind::Plain => Ok(Outcome::ShowMessage(String::new())),
        QueryKind::UnknownDomain(name) => Err(format!("未知域 {name}，{TAB_HINT}")),
        QueryKind::Reserved(_) => Err(RESERVED_HINT.to_string()),
        QueryKind::Domain(_) if parsed.body.is_empty() => Err(format!("{MISS_ALIAS}，{TAB_HINT}")),
        QueryKind::Domain(_) => resolve(shortcuts, parsed),
    }
}

fn resolve(shortcuts: &Shortcuts, parsed: &CommandQuery) -> Result<Outcome, String> {
    let mut kind = parsed.kind.clone();
    let mut prefix = parsed.prefix.clone();
    let mut body = parsed.body.clone();
    let mut description = parsed.description.clone();
    let mut seen = Vec::new();
    for _ in 0..4 {
        let key = format!("{prefix}{body}");
        if seen.iter().any(|item: &String| same(shortcuts, item, &key)) {
            break;
        }
        seen.push(key.clone());
        let mut resolved = None;
        for step in &shortcuts.settings.resolve_order {
            resolved = match step.as_str() {
                "alias" => find_alias(shortcuts, &key).filter(|resolved| match resolved {
                    Resolved::Jump(target) => {
                        let again = parse(shortcuts, target);
                        let next = format!("{}{}", again.prefix, again.body);
                        again.is_plain() || !same(shortcuts, &next, &key)
                    }
                    Resolved::Done(_) => true,
                }),
                "shortcut" => find_shortcut(shortcuts, &kind, &body),
                "direct_path" => direct_target(shortcuts, &kind, &body, &description),
                "action" => action_target(&kind, &body),
                _ => None,
            };
            if resolved.is_some() {
                break;
            }
        }
        let Some(next) = resolved else {
            break;
        };
        match next {
            Resolved::Jump(target) => {
                let again = parse(shortcuts, &target);
                if again.is_plain() {
                    return Err(format!("{MISS_ALIAS} {body}，{TAB_HINT}"));
                }
                kind = again.kind;
                prefix = again.prefix;
                body = again.body;
                description = again.description;
            }
            Resolved::Done(outcome) => return Ok(outcome),
        }
    }
    Err(format!("{MISS_ALIAS} {body}，{TAB_HINT}"))
}

enum Resolved {
    Jump(String),
    Done(Outcome),
}

fn find_alias(shortcuts: &Shortcuts, key: &str) -> Option<Resolved> {
    let entry = shortcuts
        .aliases
        .iter()
        .find(|entry| same(shortcuts, &entry.key, key))?;
    Some(Resolved::Jump(expand(shortcuts, &entry.target)))
}

fn find_shortcut(shortcuts: &Shortcuts, kind: &QueryKind, body: &str) -> Option<Resolved> {
    let QueryKind::Domain(kind_name) = kind else {
        return None;
    };
    match kind_name.as_str() {
        "file" => path_hit(shortcuts, &shortcuts.files, body, false),
        "folder" => path_hit(shortcuts, &shortcuts.folders, body, true),
        "app" => {
            let app = shortcuts
                .apps
                .iter()
                .find(|item| same(shortcuts, &item.alias, body))?;
            let cwd = if app.cwd.is_empty() {
                None
            } else {
                Some(PathBuf::from(expand(shortcuts, &app.cwd)))
            };
            Some(Resolved::Done(Outcome::LaunchApp {
                path: PathBuf::from(expand(shortcuts, &app.path)),
                args: app.args.clone(),
                cwd,
                env: app.env.clone(),
            }))
        }
        _ => None,
    }
}

fn path_hit(
    shortcuts: &Shortcuts,
    items: &[PathShortcut],
    body: &str,
    folder: bool,
) -> Option<Resolved> {
    let item = items
        .iter()
        .find(|item| same(shortcuts, &item.alias, body))?;
    let path = PathBuf::from(expand(shortcuts, &item.path));
    let outcome = if folder {
        Outcome::OpenFolder(path)
    } else {
        Outcome::OpenFile(path)
    };
    Some(Resolved::Done(outcome))
}

fn direct_target(
    shortcuts: &Shortcuts,
    kind: &QueryKind,
    body: &str,
    description: &str,
) -> Option<Resolved> {
    let QueryKind::Domain(kind_name) = kind else {
        return None;
    };
    let expanded = expand(shortcuts, body);
    let outcome = match kind_name.as_str() {
        "file" if looks_like_path(&expanded) => Outcome::OpenFile(PathBuf::from(expanded)),
        "folder" if looks_like_path(&expanded) => Outcome::OpenFolder(PathBuf::from(expanded)),
        "app" if looks_like_path(&expanded) => Outcome::LaunchApp {
            path: PathBuf::from(expanded),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        },
        "url" if is_http(&expanded) => Outcome::OpenUrl(expanded),
        "text" => Outcome::CopyText(if expanded.is_empty() {
            description.to_string()
        } else {
            expanded
        }),
        _ => return None,
    };
    Some(Resolved::Done(outcome))
}

fn action_target(kind: &QueryKind, body: &str) -> Option<Resolved> {
    match kind {
        QueryKind::Domain(name) if name == "action" && !body.is_empty() => {
            Some(Resolved::Done(Outcome::RunAction(body.to_string())))
        }
        _ => None,
    }
}

fn dispatch(
    shortcuts: &Shortcuts,
    outcome: Outcome,
    opener: &dyn Opener,
) -> Result<String, String> {
    match outcome {
        Outcome::OpenFile(path) => {
            require_path(&path)?;
            opener.open_file(&path)?;
            crate::journal::record_open("文件", &leaf_name(&path));
            Ok("open_file".to_string())
        }
        Outcome::OpenFolder(path) => {
            require_path(&path)?;
            opener.open_folder(&path)?;
            crate::journal::record_open("文件夹", &leaf_name(&path));
            Ok("open_folder".to_string())
        }
        Outcome::LaunchApp {
            path,
            args,
            cwd,
            env,
        } => {
            require_path(&path)?;
            opener.launch_app(&path, &args, cwd.as_deref(), &env)?;
            crate::journal::record_open("应用", &leaf_name(&path));
            Ok("launch_app".to_string())
        }
        Outcome::OpenUrl(url) => {
            if !is_http(&url) {
                return Err("只打开 http 或 https 链接".to_string());
            }
            opener.open_url(&url)?;
            crate::journal::record_open("链接", &url_host(&url));
            Ok("open_url".to_string())
        }
        Outcome::CopyText(text) => {
            opener.copy_text(&text)?;
            Ok("copy_text".to_string())
        }
        Outcome::ShowMessage(text) => Ok(text),
        Outcome::RunAction(body) => crate::actions::call(
            &crate::actions::ActionContext {
                opener,
                allow_shell: shortcuts.allow_shell,
                confirm_shell: shortcuts.require_confirm_for_shell,
                shell_allow: &shortcuts.shell_allow,
            },
            &body,
            shortcuts.settings.case_sensitive,
        ),
    }
}

fn candidate(parsed: &CommandQuery, outcome: &Outcome) -> Candidate {
    let (domain, action) = match outcome {
        Outcome::OpenFile(_) => (DomainKind::File, "open_file"),
        Outcome::OpenFolder(_) => (DomainKind::Folder, "open_folder"),
        Outcome::LaunchApp { .. } => (DomainKind::App, "launch_app"),
        Outcome::RunAction(_) => (DomainKind::Action, "run_action"),
        Outcome::OpenUrl(_) => (DomainKind::Custom("url".to_string()), "open_url"),
        Outcome::CopyText(_) => (DomainKind::Custom("text".to_string()), "copy_text"),
        Outcome::ShowMessage(_) => (DomainKind::Custom("message".to_string()), "show_message"),
    };
    let title = if parsed.description.is_empty() {
        parsed.body.clone()
    } else {
        parsed.description.clone()
    };
    Candidate {
        id: parsed.raw.clone(),
        title,
        subtitle: Some(parsed.description.clone()).filter(|text| !text.is_empty()),
        domain,
        action_hint: Some(action.to_string()),
        score: 1.0,
    }
}

fn leaf_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().chars().take(24).collect())
        .filter(|name: &String| !name.is_empty())
        .unwrap_or_else(|| "未命名".to_string())
}

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or(rest)
        .split('@')
        .next_back()
        .unwrap_or(rest)
        .chars()
        .take(24)
        .collect()
}

pub const MISSING_PATH: &str = "路径不存在";

fn require_path(path: &Path) -> Result<(), String> {
    if path.exists() {
        Ok(())
    } else {
        Err(MISSING_PATH.to_string())
    }
}

fn looks_like_path(body: &str) -> bool {
    body.contains('\\') || body.contains('/') || is_drive_path(body)
}

fn is_drive_path(body: &str) -> bool {
    let mut chars = body.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
    )
}

fn is_http(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

fn strip_prefix_loose<'a>(text: &'a str, prefix: &str, case_sensitive: bool) -> Option<&'a str> {
    if !starts_with_loose(text, prefix, case_sensitive) {
        return None;
    }
    let mut chars = text.chars();
    for _ in prefix.chars() {
        chars.next();
    }
    Some(chars.as_str())
}

fn starts_with_loose(text: &str, prefix: &str, case_sensitive: bool) -> bool {
    let mut text = text.chars();
    for ch in prefix.chars() {
        let Some(next) = text.next() else {
            return false;
        };
        let matched = if case_sensitive {
            next == ch
        } else {
            next.eq_ignore_ascii_case(&ch)
        };
        if !matched {
            return false;
        }
    }
    true
}

fn remainder(text: &str, prefix: &str) -> String {
    text.chars().skip(prefix.chars().count()).collect()
}

fn same(shortcuts: &Shortcuts, left: &str, right: &str) -> bool {
    if shortcuts.settings.case_sensitive {
        left == right
    } else {
        left.eq_ignore_ascii_case(right)
    }
}

fn expand(shortcuts: &Shortcuts, text: &str) -> String {
    if shortcuts.settings.expand_env {
        expand_env(text)
    } else {
        text.to_string()
    }
}

fn expand_env(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '%'
            && let Some(end) = chars[index + 1..].iter().position(|ch| *ch == '%')
        {
            let name: String = chars[index + 1..index + 1 + end].iter().collect();
            if is_env_name(&name)
                && let Ok(value) = std::env::var(&name)
            {
                out.push_str(&value);
                index += end + 2;
                continue;
            }
        }
        if chars[index] == '$'
            && chars.get(index + 1) == Some(&'{')
            && let Some(end) = chars[index + 2..].iter().position(|ch| *ch == '}')
        {
            let name: String = chars[index + 2..index + 2 + end].iter().collect();
            if is_env_name(&name)
                && let Ok(value) = std::env::var(&name)
            {
                out.push_str(&value);
                index += end + 3;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn longest_prefix<'a>(
    shortcuts: &Shortcuts,
    text: &str,
    domains: &'a BTreeMap<String, DomainDef>,
) -> Option<(String, &'a DomainDef)> {
    let mut best: Option<(String, &'a DomainDef)> = None;
    for (prefix, domain) in domains {
        if starts_with(shortcuts, text, prefix) {
            let replace = best
                .as_ref()
                .is_none_or(|(current, _)| prefix.len() > current.len());
            if replace {
                best = Some((prefix.clone(), domain));
            }
        }
    }
    best
}

fn longest_reserved<'a>(
    shortcuts: &'a Shortcuts,
    text: &str,
) -> Option<(String, &'a ReservedMode)> {
    let mut best: Option<(String, &'a ReservedMode)> = None;
    for mode in &shortcuts.reserved {
        if starts_with(shortcuts, text, &mode.prefix) {
            let replace = best
                .as_ref()
                .is_none_or(|(current, _)| mode.prefix.len() > current.len());
            if replace {
                best = Some((mode.prefix.clone(), mode));
            }
        }
    }
    best
}

fn starts_with(shortcuts: &Shortcuts, text: &str, prefix: &str) -> bool {
    let Some(head) = text.get(..prefix.len()) else {
        return false;
    };
    same(shortcuts, head, prefix)
}

fn unknown_domain_name(text: &str) -> Option<String> {
    let colon = text.find(':')?;
    if text[colon + 1..].starts_with("//") {
        return None;
    }
    let name = &text[..colon];
    if name.is_empty() || name.len() > 12 || !name.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    Some(name.to_string())
}

fn read_config_text() -> Option<String> {
    let path = config_path()?;
    std::fs::read_to_string(path).ok()
}

pub(crate) fn spawn(mut command: Command) -> Result<(), String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    match command.spawn() {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            Err("无法打开：权限不足".to_string())
        }
        Err(_) => Err("无法打开".to_string()),
    }
}

fn start_target(target: &Path) -> Result<(), String> {
    let mut command = Command::new("powershell");
    command.args([
        "-NoProfile",
        "-Command",
        "Start-Process -FilePath $env:CB_OPEN",
    ]);
    command.env("CB_OPEN", target);
    spawn(command)
}

impl Shortcuts {
    fn builtin() -> Self {
        Self::from_raw(RawFile::default())
    }

    pub fn alias_count(&self) -> usize {
        self.aliases.len()
    }

    pub fn action_timeout(&self) -> Duration {
        self.action_timeout
    }

    fn from_raw(raw: RawFile) -> Self {
        let settings = raw.settings;
        let backend_exe = settings.backend.exe.trim().to_string();
        let (backend_pool, backend_threads) =
            fit_backend_budget(settings.backend.pool, settings.backend.threads);
        let mut domains = builtin_domains();
        for (prefix, domain) in raw.domains {
            domains.insert(prefix, domain);
        }
        let reserved = if raw.reserved_modes.is_empty() {
            builtin_reserved()
        } else {
            raw.reserved_modes
        };
        Self {
            allow_shell: settings.action.allow_shell,
            require_confirm_for_shell: settings.action.require_confirm_for_shell,
            shell_allow: settings.action.shell_allow,
            action_timeout: Duration::from_millis(settings.action.timeout_ms.clamp(100, 5_000)),
            settings: Settings {
                expand_env: settings.expand_env,
                case_sensitive: settings.case_sensitive,
                resolve_order: if settings.resolve_order.is_empty() {
                    vec![
                        "alias".to_string(),
                        "shortcut".to_string(),
                        "direct_path".to_string(),
                        "action".to_string(),
                    ]
                } else {
                    settings.resolve_order
                },
            },
            domains,
            files: raw
                .shortcuts
                .files
                .into_iter()
                .map(|item| PathShortcut {
                    alias: item.alias,
                    path: item.path,
                })
                .collect(),
            folders: raw
                .shortcuts
                .folders
                .into_iter()
                .map(|item| PathShortcut {
                    alias: item.alias,
                    path: item.path,
                })
                .collect(),
            apps: raw
                .shortcuts
                .apps
                .into_iter()
                .map(|item| AppShortcut {
                    alias: item.alias,
                    path: item.path,
                    args: item.args,
                    cwd: item.cwd,
                    env: item.env.into_iter().collect(),
                })
                .collect(),
            aliases: raw
                .shortcut_index
                .aliases
                .into_iter()
                .map(|item| AliasEntry {
                    key: item.key,
                    target: item.target,
                })
                .collect(),
            reserved: reserved
                .into_iter()
                .map(|item| ReservedMode {
                    prefix: item.prefix,
                    description: item.description,
                })
                .collect(),
            backend_exe,
            backend_pool,
            backend_threads,
        }
    }
}

fn builtin_domains() -> BTreeMap<String, DomainDef> {
    let mut domains = BTreeMap::new();
    for (prefix, kind, open, description) in [
        ("f:", "file", "default", "文件"),
        ("d:", "folder", "explorer", "文件夹"),
        ("a:", "app", "default", "应用"),
        ("m:", "action", "execute", "动作"),
        ("u:", "url", "default", "URL"),
        ("t:", "text", "copy", "文本"),
    ] {
        domains.insert(
            prefix.to_string(),
            DomainDef {
                kind: kind.to_string(),
                open: open.to_string(),
                description: description.to_string(),
            },
        );
    }
    domains
}

fn builtin_reserved() -> Vec<RawReserved> {
    vec![
        RawReserved {
            prefix: "p:".to_string(),
            kind: "preset".to_string(),
            description: "预留：预设组合/流程".to_string(),
        },
        RawReserved {
            prefix: "x:".to_string(),
            kind: "custom".to_string(),
            description: "预留：插件或自定义扩展".to_string(),
        },
    ]
}

#[derive(Debug, Default, Deserialize)]
struct RawFile {
    #[serde(default)]
    settings: RawSettings,
    #[serde(default)]
    domains: BTreeMap<String, DomainDef>,
    #[serde(default)]
    shortcuts: RawGroups,
    #[serde(default)]
    shortcut_index: RawIndex,
    #[serde(default)]
    reserved_modes: Vec<RawReserved>,
}

#[derive(Debug, Deserialize)]
struct RawSettings {
    #[serde(default = "yes")]
    expand_env: bool,
    #[serde(default)]
    case_sensitive: bool,
    #[serde(default)]
    action: RawActionSettings,
    #[serde(default)]
    resolve_order: Vec<String>,
    #[serde(default)]
    backend: RawBackend,
}

impl Default for RawSettings {
    fn default() -> Self {
        Self {
            expand_env: true,
            case_sensitive: false,
            action: RawActionSettings::default(),
            resolve_order: Vec::new(),
            backend: RawBackend::default(),
        }
    }
}

fn one_u32() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
struct RawBackend {
    #[serde(default)]
    exe: String,
    #[serde(default = "one_u32")]
    pool: u32,
    #[serde(default = "one_u32")]
    threads: u32,
}

impl Default for RawBackend {
    fn default() -> Self {
        Self {
            exe: String::new(),
            pool: one_u32(),
            threads: one_u32(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawActionSettings {
    #[serde(default = "default_action_timeout")]
    timeout_ms: u64,
    #[serde(default)]
    allow_shell: bool,
    #[serde(default = "yes")]
    require_confirm_for_shell: bool,
    #[serde(default)]
    shell_allow: Vec<String>,
}

impl Default for RawActionSettings {
    fn default() -> Self {
        Self {
            timeout_ms: default_action_timeout(),
            allow_shell: false,
            require_confirm_for_shell: true,
            shell_allow: Vec::new(),
        }
    }
}

fn default_action_timeout() -> u64 {
    5_000
}

fn yes() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct RawGroups {
    #[serde(default)]
    files: Vec<RawPathShortcut>,
    #[serde(default)]
    folders: Vec<RawPathShortcut>,
    #[serde(default)]
    apps: Vec<RawAppShortcut>,
}

#[derive(Debug, Deserialize)]
struct RawPathShortcut {
    alias: String,
    path: String,
}

#[derive(Debug, Deserialize)]
struct RawAppShortcut {
    alias: String,
    path: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawIndex {
    #[serde(default)]
    aliases: Vec<RawAlias>,
}

#[derive(Debug, Deserialize)]
struct RawAlias {
    key: String,
    target: String,
}

#[derive(Debug, Deserialize)]
struct RawReserved {
    prefix: String,
    #[allow(dead_code)]
    kind: String,
    #[serde(default)]
    description: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MemoryOpener {
        files: Mutex<Vec<String>>,
        folders: Mutex<Vec<String>>,
        urls: Mutex<Vec<String>>,
        copied: Mutex<Vec<String>>,
    }

    impl MemoryOpener {
        fn new() -> Self {
            Self {
                files: Mutex::new(Vec::new()),
                folders: Mutex::new(Vec::new()),
                urls: Mutex::new(Vec::new()),
                copied: Mutex::new(Vec::new()),
            }
        }
    }

    impl Opener for MemoryOpener {
        fn open_file(&self, path: &Path) -> Result<(), String> {
            self.files
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(path.display().to_string());
            Ok(())
        }

        fn open_folder(&self, path: &Path) -> Result<(), String> {
            self.folders
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(path.display().to_string());
            Ok(())
        }

        fn launch_app(
            &self,
            path: &Path,
            _args: &[String],
            _cwd: Option<&Path>,
            _env: &[(String, String)],
        ) -> Result<(), String> {
            self.open_file(path)
        }

        fn open_url(&self, url: &str) -> Result<(), String> {
            self.urls
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(url.to_string());
            Ok(())
        }

        fn copy_text(&self, text: &str) -> Result<(), String> {
            self.copied
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .push(text.to_string());
            Ok(())
        }
    }

    fn sample(file: &Path) -> Shortcuts {
        let path = file.display().to_string().replace('\'', "''");
        let yaml =
            format!("shortcut_index:\n  aliases:\n    - key: 'f:code'\n      target: 'f:{path}'\n");
        parse_document(&yaml).expect("yaml")
    }

    #[test]
    fn parses_prefixes_aliases_and_rejects_unknown_domains() {
        let shortcuts = Shortcuts::builtin();
        let cases = [
            ("记事本", true, ""),
            ("  f:code  ", false, "file"),
            ("F:Readme", false, "file"),
            ("d:mihomo", false, "folder"),
            ("a:code", false, "app"),
            ("m:mihomo", false, "action"),
            ("u:github", false, "url"),
            ("t:hello", false, "text"),
            ("p:flow", false, "reserved"),
            ("z:foo", false, "unknown"),
            ("http://example.com", true, ""),
        ];
        for (raw, plain, kind) in cases {
            let parsed = parse(&shortcuts, raw);
            assert_eq!(parsed.is_plain(), plain, "{raw}");
            match kind {
                "" => assert!(parsed.is_plain(), "{raw}"),
                "reserved" => assert!(matches!(parsed.kind, QueryKind::Reserved(_)), "{raw}"),
                "unknown" => {
                    assert!(matches!(parsed.kind, QueryKind::UnknownDomain(_)), "{raw}")
                }
                expected => match &parsed.kind {
                    QueryKind::Domain(name) => assert_eq!(name, expected, "{raw}"),
                    other => panic!("{raw} -> {other:?}"),
                },
            }
        }
        let empty = query(&shortcuts, "f:");
        assert!(empty.0.is_empty());
        assert!(empty.1.unwrap().contains(TAB_HINT));
        let unknown = query(&shortcuts, "z:foo");
        assert!(unknown.1.unwrap().contains("未知域"));
        let reserved = query(&shortcuts, "x:plugin");
        assert_eq!(reserved.1.as_deref(), Some(RESERVED_HINT));
    }

    #[test]
    fn router_uses_the_first_provider_that_answers() {
        struct OnlyPlain;
        impl Provider for OnlyPlain {
            fn query(&self, query: &CommandQuery) -> Option<(Vec<Candidate>, Option<String>)> {
                if query.is_plain() {
                    Some((Vec::new(), Some("plain".to_string())))
                } else {
                    None
                }
            }
        }
        struct OnlyFile;
        impl Provider for OnlyFile {
            fn query(&self, query: &CommandQuery) -> Option<(Vec<Candidate>, Option<String>)> {
                if matches!(query.kind, QueryKind::Domain(ref name) if name == "file") {
                    Some((Vec::new(), Some("file".to_string())))
                } else {
                    None
                }
            }
        }
        let shortcuts = Shortcuts::builtin();
        let mut router = Router::new();
        router.push(Box::new(OnlyPlain));
        router.push(Box::new(OnlyFile));
        assert_eq!(
            router.query(&parse(&shortcuts, "记事本")).1.as_deref(),
            Some("plain")
        );
        assert_eq!(
            router.query(&parse(&shortcuts, "f:code")).1.as_deref(),
            Some("file")
        );
    }

    #[test]
    fn file_alias_opens_the_temp_path_and_missing_path_does_not() {
        let dir = std::env::temp_dir().join(format!("command-block-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "hello").unwrap();
        let shortcuts = sample(&file);
        let (candidates, hint) = query(&shortcuts, "f:code");
        assert!(hint.is_none());
        assert_eq!(candidates[0].action_hint.as_deref(), Some("open_file"));
        let opener = MemoryOpener::new();
        assert_eq!(execute(&shortcuts, "f:code", &opener).unwrap(), "open_file");
        assert_eq!(
            opener.files.lock().unwrap_or_else(|err| err.into_inner())[0],
            file.display().to_string()
        );
        let missing = dir.join("missing.txt");
        let shortcuts = sample(&missing);
        let err = execute(&shortcuts, "f:code", &opener).unwrap_err();
        assert_eq!(err, "路径不存在");
        assert_eq!(
            opener
                .files
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .len(),
            1
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_names_the_backend_exe() {
        let shortcuts =
            parse_document(include_str!("../data/setting/config.yaml")).expect("config");
        assert_eq!(shortcuts.backend_exe, "cb-backend.exe");
        assert_eq!(shortcuts.backend_pool, 1);
        assert_eq!(shortcuts.backend_threads, 1);
    }

    #[test]
    fn backend_budget_stays_within_three() {
        assert_eq!(fit_backend_budget(1, 1), (1, 1));
        assert_eq!(fit_backend_budget(0, 0), (1, 1));
        assert_eq!(fit_backend_budget(9, 9), (3, 1));
        assert_eq!(fit_backend_budget(1, 9), (1, 3));
        assert_eq!(fit_backend_budget(2, 2), (2, 1));
        let shortcuts = parse_document(
            "settings:\n  backend:\n    exe: cb-backend.exe\n    pool: 4\n    threads: 4\n",
        )
        .expect("yaml");
        assert_eq!(shortcuts.backend_pool, 3);
        assert_eq!(shortcuts.backend_threads, 1);
        assert_eq!(shortcuts.backend_exe, "cb-backend.exe");
    }

    #[test]
    fn plain_text_does_not_open_and_action_is_not_run() {
        let shortcuts =
            parse_document(include_str!("../data/setting/config.yaml")).expect("config");
        let opener = MemoryOpener::new();
        assert_eq!(execute(&shortcuts, "记事本", &opener).unwrap(), "");
        assert!(
            opener
                .files
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .is_empty()
        );
        let err = execute(&shortcuts, "m:mihomo", &opener).unwrap_err();
        assert!(err.contains("未找到动作"), "{err}");
        let url = execute(&shortcuts, "u:github", &opener).unwrap();
        assert_eq!(url, "open_url");
        assert_eq!(
            opener.urls.lock().unwrap_or_else(|err| err.into_inner())[0],
            "https://github.com"
        );
        assert_eq!(
            execute(&shortcuts, "t:hello", &opener).unwrap(),
            "copy_text"
        );
    }

    #[test]
    fn load_shortcuts_reads_the_setting_file() {
        let text = read_config_text().expect("config");
        assert!(text.contains("shortcut_index"), "{text}");
        assert!(super::load_shortcuts().alias_count() >= 6);
    }

    #[test]
    fn shell_action_stays_disabled() {
        let shortcuts = Shortcuts::builtin();
        let opener = MemoryOpener::new();
        let err = execute(&shortcuts, "m:shell", &opener).unwrap_err();
        assert!(err.contains("已禁止 shell"), "{err}");
        let allowed = parse_document(
            "settings:\n  action:\n    allow_shell: true\n    require_confirm_for_shell: false\n",
        )
        .expect("yaml");
        let err = execute(&allowed, "m:shell echo hi", &opener).unwrap_err();
        assert!(err.contains("不在 shell 白名单"), "{err}");
        let confirmed = parse_document(
            "settings:\n  action:\n    allow_shell: true\n    require_confirm_for_shell: true\n",
        )
        .expect("yaml");
        let err = execute(&confirmed, "m:run_shell echo hi", &opener).unwrap_err();
        assert!(err.contains("需要确认"), "{err}");
    }

    #[test]
    fn builtin_actions_open_copy_and_keep_the_router() {
        let dir = std::env::temp_dir().join(format!("command-block-action-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.txt");
        std::fs::write(&file, "hello").unwrap();
        let shortcuts = Shortcuts::builtin();
        let opener = MemoryOpener::new();
        assert_eq!(
            execute(
                &shortcuts,
                &format!("m:open_file \"{}\"", file.display()),
                &opener
            )
            .unwrap(),
            "open_file"
        );
        assert_eq!(
            execute(
                &shortcuts,
                &format!("m:open_folder \"{}\"", dir.display()),
                &opener
            )
            .unwrap(),
            "open_folder"
        );
        assert_eq!(
            execute(&shortcuts, "m:open_url https://example.com/a", &opener).unwrap(),
            "open_url"
        );
        assert_eq!(
            execute(&shortcuts, r#"m:copy "hello world""#, &opener).unwrap(),
            "copy_text"
        );
        assert_eq!(
            opener.copied.lock().unwrap_or_else(|err| err.into_inner())[0],
            "hello world"
        );
        let missing = execute(&shortcuts, "m:open_file", &opener).unwrap_err();
        assert!(missing.contains("需要文件路径"), "{missing}");
        let gone = dir.join("gone.txt");
        let missing = execute(
            &shortcuts,
            &format!("m:open_file \"{}\"", gone.display()),
            &opener,
        )
        .unwrap_err();
        assert_eq!(missing, "路径不存在");
        let missing = execute(
            &shortcuts,
            &format!("m:open_folder \"{}\"", dir.join("no-such").display()),
            &opener,
        )
        .unwrap_err();
        assert_eq!(missing, "路径不存在");
        let bad_url = execute(&shortcuts, "m:url ftp://example.com", &opener).unwrap_err();
        assert!(bad_url.contains("http"), "{bad_url}");
        assert!(is_run_action(&shortcuts, "m:copy hi"));
        assert!(!is_run_action(&shortcuts, "f:note"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn completion_prefers_history_and_hides_when_it_stops_matching() {
        let shortcuts = parse_document(
            "shortcuts:\n  folders:\n    - alias: mihomo\n      path: mihomo\n    - alias: mijo\n      path: mijo\n    - alias: hos\n      path: hos\nshortcut_index:\n  aliases:\n    - key: 'd:mihomo'\n      target: 'd:mihomo'\n",
        )
        .expect("yaml");
        let history = [crate::journal::OpenHit {
            kind: "文件夹".to_string(),
            name: "mihomo".to_string(),
            count: 4,
        }];
        assert_eq!(
            completion_suffix(&shortcuts, &history, "d:m").as_deref(),
            Some("ihomo")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "d:m").as_deref(),
            Some("ihomo")
        );
        assert_eq!(completion_suffix(&shortcuts, &history, "d:z"), None);
        assert_eq!(completion_suffix(&shortcuts, &history, "d:mihomo"), None);
        assert_eq!(completion_suffix(&shortcuts, &history, "记事本"), None);
        assert_eq!(
            completion_suffix(&shortcuts, &[], "m:c").as_deref(),
            Some("opy")
        );
        assert_eq!(completion_suffix(&shortcuts, &history, "d:"), None);
    }

    #[test]
    fn completion_previews_every_domain_after_one_character() {
        let shortcuts =
            parse_document(include_str!("../data/setting/config.yaml")).expect("config");
        let history = [crate::journal::OpenHit {
            kind: "文件夹".to_string(),
            name: "Mihomo".to_string(),
            count: 3,
        }];
        assert_eq!(
            completion_suffix(&shortcuts, &history, "d:m").as_deref(),
            Some("ihomo")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "d:m").as_deref(),
            Some("ihomo")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "f:r").as_deref(),
            Some("eadme")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "f:m").as_deref(),
            Some("ihomo-readme")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "a:c").as_deref(),
            Some("ode")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "m:c").as_deref(),
            Some("opy")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "m:o").as_deref(),
            Some("pen_file")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "m:m").as_deref(),
            Some("ihomo")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "u:g").as_deref(),
            Some("ithub")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "t:h").as_deref(),
            Some("ello")
        );
        assert_eq!(completion_suffix(&shortcuts, &[], "d:"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "f:"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "a:"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "m:"), None);
        assert_eq!(completion_suffix(&shortcuts, &history, "d:z"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "记事本"), None);
    }

    #[test]
    fn completion_suggests_the_alias_not_the_exe_name() {
        let shortcuts = parse_document(
            "shortcuts:\n  apps:\n    - alias: localsend\n      path: 'C:\\software\\LocalSend\\localsend_app.exe'\n    - alias: code\n      path: 'C:\\software\\VSCode\\Code.exe'\nshortcut_index:\n  aliases:\n    - key: 'a:localsend'\n      target: 'a:C:\\software\\LocalSend\\localsend_app.exe'\n    - key: 'a:code'\n      target: 'a:C:\\software\\VSCode\\Code.exe'\n",
        )
        .expect("yaml");
        let history = [crate::journal::OpenHit {
            kind: "应用".to_string(),
            name: "localsend_app.exe".to_string(),
            count: 5,
        }];
        assert_eq!(
            completion_suffix(&shortcuts, &history, "a:l").as_deref(),
            Some("ocalsend")
        );
        assert_eq!(completion_suffix(&shortcuts, &history, "a:localsend"), None);
        assert_eq!(
            completion_suffix(&shortcuts, &[], "a:l").as_deref(),
            Some("ocalsend")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &history, "a:c").as_deref(),
            Some("ode")
        );
    }

    #[test]
    fn slash_commands_complete_after_one_character() {
        let shortcuts =
            parse_document(include_str!("../data/setting/config.yaml")).expect("config");
        assert_eq!(
            completion_suffix(&shortcuts, &[], "/p").as_deref(),
            Some("anel")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "/s").as_deref(),
            Some("etting")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "/se").as_deref(),
            Some("tting")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "/S").as_deref(),
            Some("etting")
        );
        assert_eq!(
            completion_suffix(&shortcuts, &[], "/v").as_deref(),
            Some("oice")
        );
        assert_eq!(completion_suffix(&shortcuts, &[], "/"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "/panel"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "/setting"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "/voice"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "/z"), None);
        assert_eq!(completion_suffix(&shortcuts, &[], "/p anel"), None);
        assert_eq!(exact_slash_command(&shortcuts, " /panel "), Some("panel"));
        assert_eq!(exact_slash_command(&shortcuts, "/setting"), Some("setting"));
        assert_eq!(exact_slash_command(&shortcuts, "/voice"), Some("voice"));
        assert_eq!(exact_slash_command(&shortcuts, "/PANEL"), Some("panel"));
        assert_eq!(exact_slash_command(&shortcuts, "/p"), None);
        assert_eq!(exact_slash_command(&shortcuts, "panel"), None);
    }

    #[test]
    fn append_shortcut_keeps_comments_and_rejects_duplicates() {
        let source = include_str!("../data/setting/config.yaml");
        let before = parse_document(source).expect("config");
        let file = append_shortcut(source, ShortcutKind::File, "notes", r"C:\temp\notes.txt")
            .expect("file");
        assert!(file.contains("# Command Block"));
        assert!(file.contains("mihomo-readme"));
        assert!(file.contains("key: 'f:notes'"));
        assert!(file.contains(r"target: 'f:C:\temp\notes.txt'"));
        let parsed = parse_document(&file).expect("parsed file");
        assert_eq!(parsed.files.len(), before.files.len() + 1);
        assert_eq!(parsed.aliases.len(), before.aliases.len() + 1);
        assert!(
            parsed
                .files
                .iter()
                .any(|item| item.alias == "notes" && item.path == r"C:\temp\notes.txt")
        );
        let (_candidates, hint) = query(&parsed, "f:notes");
        assert!(hint.is_none(), "{hint:?}");

        let quoted =
            append_shortcut(source, ShortcutKind::File, "its", r"C:\it's\note.txt").expect("quote");
        let quoted = parse_document(&quoted).expect("parsed quote");
        assert!(
            quoted
                .files
                .iter()
                .any(|item| item.path == r"C:\it's\note.txt")
        );

        let url = append_shortcut(
            source,
            ShortcutKind::Url,
            "docs",
            "https://example.com/docs",
        )
        .expect("url");
        assert!(!url.contains("urls:"));
        let url = parse_document(&url).expect("parsed url");
        assert_eq!(url.files.len(), before.files.len());
        assert_eq!(url.folders.len(), before.folders.len());
        assert_eq!(url.apps.len(), before.apps.len());
        assert!(
            url.aliases.iter().any(|item| {
                item.key == "u:docs" && item.target == "u:https://example.com/docs"
            })
        );
        let (_candidates, hint) = query(&url, "u:docs");
        assert!(hint.is_none(), "{hint:?}");

        let text = append_shortcut(source, ShortcutKind::Text, "note", "你好").expect("text");
        let text = parse_document(&text).expect("parsed text");
        assert!(
            text.aliases
                .iter()
                .any(|item| item.key == "t:note" && item.target == "t:你好")
        );
        let (_candidates, hint) = query(&text, "t:note");
        assert!(hint.is_none(), "{hint:?}");

        let app = append_shortcut(source, ShortcutKind::App, "edit", r"C:\software\Edit.exe")
            .expect("app");
        let app = parse_document(&app).expect("parsed app");
        assert_eq!(app.apps.len(), before.apps.len() + 1);
        assert!(app.apps.iter().any(|item| item.alias == "edit"));

        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "readme", r"C:\nope.txt"),
            Err(AddShortcutError::Duplicate)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "README", r"C:\nope.txt"),
            Err(AddShortcutError::Duplicate)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::Folder, "mihomo", r"C:\nope"),
            Err(AddShortcutError::Duplicate)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::Url, "github", "https://example.com"),
            Err(AddShortcutError::Duplicate)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "", r"C:\nope.txt"),
            Err(AddShortcutError::EmptyAlias)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "a b", r"C:\nope.txt"),
            Err(AddShortcutError::BadAlias)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "a:b", r"C:\nope.txt"),
            Err(AddShortcutError::BadAlias)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::File, "ok", ""),
            Err(AddShortcutError::EmptyTarget)
        );
        assert_eq!(
            append_shortcut(source, ShortcutKind::Url, "site", "ftp://example.com"),
            Err(AddShortcutError::BadTarget)
        );
        assert_eq!(
            append_shortcut("version: 1\n", ShortcutKind::File, "a", r"C:\a"),
            Err(AddShortcutError::Save)
        );
        let long = "x".repeat(50);
        let shown = path_suffix(&long, 42);
        assert!(shown.starts_with('…'));
        assert_eq!(shown.chars().count(), 42);
        assert!(shown.ends_with('x'));
        assert_eq!(
            path_suffix(r"C:\AppStore\Mihomo\README.txt", 42),
            r"C:\AppStore\Mihomo\README.txt"
        );
        assert_eq!(path_suffix("short", 42), "short");
        assert_eq!(path_suffix("abcdef", 0), "");
    }

    #[test]
    fn index_cache_is_served_before_the_live_file_is_aligned() {
        let old = FileStamp {
            secs: 1,
            nanos: 0,
            len: 1,
        };
        let new = FileStamp {
            secs: 2,
            nanos: 0,
            len: 2,
        };
        let old_yaml = "settings:\n  backend:\n    exe: old.exe\n";
        let new_yaml = "settings:\n  backend:\n    exe: new.exe\n";
        let cache = encode_index_cache(old, old_yaml);
        let opened = resolve_index(Some(new), Some(new_yaml), Some(&cache), IndexPhase::Open);
        assert_eq!(opened.status, "cache");
        assert_eq!(opened.shortcuts.backend_exe, "old.exe");
        assert_eq!(opened.stamp, Some(old));
        assert!(opened.write.is_none());
        assert!(!opened.warn);

        let aligned = resolve_index(Some(new), Some(new_yaml), Some(&cache), IndexPhase::Align);
        assert_eq!(aligned.status, "ready");
        assert_eq!(aligned.shortcuts.backend_exe, "new.exe");
        assert_eq!(aligned.stamp, Some(new));
        let written = aligned.write.expect("cache");
        let (stamp, body) = decode_index_cache(&written).expect("header");
        assert_eq!(stamp, new);
        assert_eq!(body, new_yaml);
        assert!(decode_index_cache("cb-index 1 1 1 1 extra\n").is_none());
        assert!(decode_index_cache("not-a-cache").is_none());
    }

    #[test]
    fn missing_config_keeps_a_readable_cache() {
        let stamp = FileStamp {
            secs: 3,
            nanos: 4,
            len: 5,
        };
        let yaml = "settings:\n  backend:\n    exe: kept.exe\n";
        let cache = encode_index_cache(stamp, yaml);
        let opened = resolve_index(None, None, Some(&cache), IndexPhase::Open);
        assert_eq!(opened.status, "cache");
        assert_eq!(opened.shortcuts.backend_exe, "kept.exe");
        assert!(opened.warn);
        assert!(opened.stamp.is_none());

        let broken = resolve_index(
            Some(FileStamp {
                secs: 9,
                nanos: 0,
                len: 9,
            }),
            Some(":"),
            Some(&cache),
            IndexPhase::Align,
        );
        assert_eq!(broken.status, "cache");
        assert_eq!(broken.shortcuts.backend_exe, "kept.exe");
        assert!(broken.warn);
        assert!(broken.write.is_none());

        let empty = resolve_index(None, None, None, IndexPhase::Align);
        assert_eq!(empty.status, "empty");
        assert!(empty.warn);
        assert!(empty.shortcuts.backend_exe.is_empty());
    }
}
