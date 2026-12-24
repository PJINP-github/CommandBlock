mod copy_text;
mod open_file;
mod open_folder;
mod open_url;
mod run_shell;
mod template;

use std::path::Path;
use std::time::Duration;

use crate::engine::Opener;

pub struct ActionContext<'a> {
    pub opener: &'a dyn Opener,
    pub allow_shell: bool,
    pub confirm_shell: bool,
    pub shell_allow: &'a [String],
}

pub trait Action: Send + Sync {
    fn id(&self) -> &'static str;
    fn aliases(&self) -> &'static [&'static str];
    fn describe(&self) -> &'static str;
    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String>;
}

static REGISTRY: [&dyn Action; 5] = [
    &open_file::ACTION,
    &open_folder::ACTION,
    &open_url::ACTION,
    &copy_text::ACTION,
    &run_shell::ACTION,
];

pub fn all() -> &'static [&'static dyn Action] {
    &REGISTRY
}

pub fn ids() -> Vec<String> {
    all().iter().map(|action| action.id().to_string()).collect()
}

pub fn call(ctx: &ActionContext<'_>, body: &str, case_sensitive: bool) -> Result<String, String> {
    let args = split_args(body)?;
    let Some(name) = args.first() else {
        return Err("未找到动作".to_string());
    };
    let Some(action) = find(name, case_sensitive) else {
        return Err(format!("未找到动作 {name}"));
    };
    let outcome = action.execute(ctx, &args[1..])?;
    crate::journal::record_open("动作", action.id());
    Ok(outcome)
}

pub fn find(name: &str, case_sensitive: bool) -> Option<&'static dyn Action> {
    all().iter().copied().find(|action| {
        same(case_sensitive, action.id(), name)
            || action
                .aliases()
                .iter()
                .any(|alias| same(case_sensitive, alias, name))
    })
}

pub fn split_args(input: &str) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for ch in input.chars() {
        if ch == '"' {
            quoted = !quoted;
            started = true;
            continue;
        }
        if ch.is_whitespace() && !quoted {
            if started {
                args.push(std::mem::take(&mut current));
                started = false;
            }
            continue;
        }
        current.push(ch);
        started = true;
    }
    if quoted {
        return Err("引号没有闭合".to_string());
    }
    if started {
        args.push(current);
    }
    Ok(args)
}

pub fn wait_for<F>(timeout: Duration, job: F) -> Result<String, String>
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        let message = match result {
            Ok(value) => value,
            Err(_) => Err("动作已中断".to_string()),
        };
        let _ = tx.send(message);
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err("动作超时".to_string()),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err("动作已中断".to_string()),
    }
}

pub(crate) fn one_arg<'a>(args: &'a [String], missing: &str) -> Result<&'a str, String> {
    match args {
        [only] if !only.is_empty() => Ok(only),
        _ => Err(missing.to_string()),
    }
}

pub(crate) fn leaf(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().chars().take(24).collect())
        .filter(|name: &String| !name.is_empty())
        .unwrap_or_else(|| "未命名".to_string())
}

fn same(case_sensitive: bool, left: &str, right: &str) -> bool {
    if case_sensitive {
        left == right
    } else {
        left.eq_ignore_ascii_case(right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_each_builtin_once() {
        let ids = ids();
        assert_eq!(
            ids,
            vec![
                "open_file",
                "open_folder",
                "open_url",
                "copy_text",
                "run_shell"
            ]
        );
        assert!(all().iter().all(|action| !action.describe().is_empty()));
        assert!(find("copy", false).is_some());
        assert!(find("SHELL", false).is_some());
        assert!(find("example", false).is_none());
        assert!(find("Copy", true).is_none());
    }

    #[test]
    fn args_keep_quotes_and_reject_an_open_quote() {
        assert_eq!(
            split_args(r#"copy "hello world" tail"#).unwrap(),
            vec!["copy", "hello world", "tail"]
        );
        assert_eq!(split_args("copy hello world").unwrap().len(), 3);
        assert_eq!(split_args("").unwrap(), Vec::<String>::new());
        assert!(split_args("copy \"hello").unwrap_err().contains("引号"));
    }

    #[test]
    fn wait_for_returns_before_a_slow_action_finishes() {
        let started = std::time::Instant::now();
        let err = wait_for(Duration::from_millis(40), || {
            std::thread::sleep(Duration::from_millis(250));
            Ok("late".to_string())
        })
        .unwrap_err();
        assert_eq!(err, "动作超时");
        assert!(started.elapsed() < Duration::from_millis(180));
    }
}
