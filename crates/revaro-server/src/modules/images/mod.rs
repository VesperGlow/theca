//! Image thumbnail decoding/resizing; the shared media dispatcher selects sources.
mod thumbnail;
pub(crate) use thumbnail::{generate_thumbnail, resize_thumbnail};
