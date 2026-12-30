mod ansi;
mod argment;
mod cli;
mod gui;
mod handle;
mod handler;
mod prompter;
pub use cli::*;
pub use prompter::*;

pub fn run_gui() -> crate::util::MyResult<()> {
  gui::run()
}
