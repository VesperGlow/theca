//! books feature views and controllers.
mod reader;
pub(crate) use reader::ReaderView;
pub(crate) mod cache;

mod book_picker;
mod stack_management;
mod stacks;
pub(crate) use stack_management::{StackGesture, StackManagementBar};
pub(crate) use stacks::{StackController, StackDialogs, StackOperation};
