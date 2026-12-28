mod chunking;
pub mod decide;
pub mod email;
pub mod dense;
pub mod gateway;
pub mod page;
pub mod word;
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
pub mod dictionary;
pub mod stats;
pub mod tables;

pub use chunking::{Chunk, ContentType, chunk_for_embedding};
