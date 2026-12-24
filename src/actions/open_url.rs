use super::{Action, ActionContext, one_arg};

pub struct OpenUrl;

pub static ACTION: OpenUrl = OpenUrl;

impl Action for OpenUrl {
    fn id(&self) -> &'static str {
        "open_url"
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["open_url", "url"]
    }

    fn describe(&self) -> &'static str {
        "打开链接"
    }

    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String> {
        let url = one_arg(args, "需要链接")?;
        let lower = url.to_ascii_lowercase();
        if !lower.starts_with("https://") && !lower.starts_with("http://") {
            return Err("只打开 http 或 https 链接".to_string());
        }
        ctx.opener.open_url(url)?;
        crate::journal::record_open("链接", &host(url));
        Ok("open_url".to_string())
    }
}

fn host(url: &str) -> String {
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
