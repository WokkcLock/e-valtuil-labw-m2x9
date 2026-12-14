//! 内置翻译流水线。每个子目录是一条独立流水线，互不依赖。

pub mod bootstrap_qa;
pub mod jsonl_window;

pub use bootstrap_qa::BootstrapQaPipeline;
pub use jsonl_window::JsonlWindowPipeline;
