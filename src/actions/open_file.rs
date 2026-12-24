use std::path::PathBuf;

use super::{Action, ActionContext, leaf, one_arg};

pub struct OpenFile;

pub static ACTION: OpenFile = OpenFile;

impl Action for OpenFile {
    fn id(&self) -> &'static str {
        "open_file"
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["open_file"]
    }

    fn describe(&self) -> &'static str {
        "打开文件"
    }

    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String> {
        let path = PathBuf::from(one_arg(args, "需要文件路径")?);
        if !path.exists() {
            return Err(format!("路径不存在：{}", path.display()));
        }
        ctx.opener.open_file(&path)?;
        crate::journal::record_open("文件", &leaf(&path));
        Ok("open_file".to_string())
    }
}
