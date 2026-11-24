//! The rewrite of a deployed scene's bundle onto the guest's native core: the bundle's own
//! copy of the SDK's `Engine` is found by what was learnt of each SDK (`core::learn`), and a
//! library that works with the core is put in its place. `main.rs` is the same as a tool, with
//! the checks of the rewrite itself.

pub mod carried;
pub mod census;
pub mod core;
pub mod fit;
mod print;
mod read;
pub mod seams;
#[cfg(target_arch = "wasm32")]
mod web;

pub use core::Rewritten;

/// What every rewrite needs besides the bundle, read once.
pub struct Rewriter {
    tables: core::Tables,
    library: String,
}

impl Rewriter {
    /// `tables` is the folder `learn` writes, with a folder to an SDK; `library` is the file
    /// that goes in an `Engine`'s place.
    pub fn open(tables: &str, library: &str) -> Result<Self, String> {
        Ok(Self {
            tables: core::Tables::open(tables)?,
            library: std::fs::read_to_string(library)
                .map_err(|error| format!("{library}: {error}"))?,
        })
    }

    /// As `open`, of the tables as one text (`core::Tables::packed`) and the library's text.
    pub fn of(packed: &str, library: &str) -> Result<Self, String> {
        Ok(Self {
            tables: core::Tables::parse(packed)?,
            library: library.to_owned(),
        })
    }

    /// The bundle rewritten. An error that begins `not rewritten` is a bundle to be run as it
    /// is: one of no SDK there is a table for, or not in a form the rewrite takes.
    pub fn rewrite(&self, bundle: &str) -> Result<Rewritten, String> {
        let bundle = seams::Script::of(bundle.to_owned(), "the bundle")?;
        core::rewritten(&bundle, &self.tables, &self.library, core::Odd::default())
    }
}
