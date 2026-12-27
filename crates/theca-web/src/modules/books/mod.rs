//! books feature views and controllers.
mod reader;
pub(crate) use reader::ReaderView;
mod cache;
pub(crate) use cache::clear_all as clear_reader_cache;

mod book_picker;
mod stack_management;
mod stacks;
pub(crate) use stack_management::{StackGesture, StackManagementBar};
pub(crate) use stacks::{StackController, StackDialogs, StackOperation};

mod progress;
pub(crate) use progress::BookProgressBar;
