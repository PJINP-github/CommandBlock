//! 新增动作时复制下面的形状到新文件，例如 `src/actions/your_action.rs`。
//! 在 `all()` 里加一行 `&your_action::ACTION`。不要改引擎的路由。
//! 本文件只是模板，不登记，`m:` 找不到它。
//!
//! ```ignore
//! pub struct YourAction;
//! pub static ACTION: YourAction = YourAction;
//!
//! impl super::Action for YourAction {
//!     fn id(&self) -> &'static str { "your_action" }
//!     fn aliases(&self) -> &'static [&'static str] { &["your_action"] }
//!     fn describe(&self) -> &'static str { "说明" }
//!     fn execute(&self, ctx: &super::ActionContext<'_>, args: &[String]) -> Result<String, String> {
//!         let _ = (ctx, args);
//!         Ok("your_action".to_string())
//!     }
//! }
//! ```
//!
//! 运行期不加载 WASM 或 Rhai。脚本化是指再编译进这个二进制。
