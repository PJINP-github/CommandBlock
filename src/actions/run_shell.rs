use std::process::Command;

use super::{Action, ActionContext};

pub struct RunShell;

pub static ACTION: RunShell = RunShell;

impl Action for RunShell {
    fn id(&self) -> &'static str {
        "run_shell"
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["run_shell", "shell"]
    }

    fn describe(&self) -> &'static str {
        "运行 shell"
    }

    fn execute(&self, ctx: &ActionContext<'_>, args: &[String]) -> Result<String, String> {
        if !ctx.allow_shell {
            return Err("已禁止 shell 动作".to_string());
        }
        if ctx.confirm_shell {
            return Err("shell 动作需要确认，当前界面不能确认".to_string());
        }
        if args.is_empty() {
            return Err("需要命令".to_string());
        }
        let command = args.join(" ");
        if !ctx.shell_allow.iter().any(|item| item == &command) {
            return Err("不在 shell 白名单".to_string());
        }
        crate::engine::spawn(shell_command(&command))?;
        Ok("run_shell".to_string())
    }
}

fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", command]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}
