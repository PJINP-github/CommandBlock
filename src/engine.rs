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

pub fn completion_suffix(
    shortcuts: &Shortcuts,
    history: &[crate::journal::OpenHit],
    raw: &str,
) -> Option<String> {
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
        if hit.kind == history_kind {
            push(
                &hit.name,
                1_000 + i32::try_from(hit.count).unwrap_or(i32::MAX) * 10,
            );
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

fn require_path(path: &Path) -> Result<(), String> {
    if path.exists() {
        Ok(())
    } else {
        Err(format!("路径不存在：{}", path.display()))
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
}

impl Default for RawSettings {
    fn default() -> Self {
        Self {
            expand_env: true,
            case_sensitive: false,
            action: RawActionSettings::default(),
            resolve_order: Vec::new(),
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
        assert!(err.contains("路径不存在"), "{err}");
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
}
