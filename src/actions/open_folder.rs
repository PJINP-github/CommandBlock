use std::path::PathBuf;

use super::{Action, ActionContext, leaf, one_arg};

pub struct OpenFolder;

pub static ACTION: OpenFolder = OpenFolder;

impl Action for OpenFolder {
    fn id(&self) -> &'static str {
        "open_folder"
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["open_folder"]
    }

    fn describe(&self) -> &'static str {
        "打开文件夹"
    }

    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String> {
        let path = PathBuf::from(one_arg(args, "需要文件夹路径")?);
        if !path.exists() {
            return Err(crate::engine::MISSING_PATH.to_string());
        }
        ctx.opener.open_folder(&path)?;
        crate::journal::record_open("文件夹", &leaf(&path));
        Ok("open_folder".to_string())
    }
}
