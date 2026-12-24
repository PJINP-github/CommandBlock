use super::{Action, ActionContext};

pub struct CopyText;

pub static ACTION: CopyText = CopyText;

impl Action for CopyText {
    fn id(&self) -> &'static str {
        "copy_text"
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["copy_text", "copy"]
    }

    fn describe(&self) -> &'static str {
        "复制文本"
    }

    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String> {
        if args.is_empty() {
            return Err("需要文本".to_string());
        }
        ctx.opener.copy_text(&args.join(" "))?;
        Ok("copy_text".to_string())
    }
}
