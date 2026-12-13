//! Chain indexing policies shared by writers. Callers own the lease,
//! transactional cursor, reorg rules and freshness requirements.

mod scan;
pub mod schedule;

pub use scan::{Budget, ScanRange};
