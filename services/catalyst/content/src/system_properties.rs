//! Statements shared by writers of `content.system_properties`, the node's
//! key/value markers: the deleter repair's markers, the sync frontier and the
//! snapshot pass mark. Both raises carry the same never-lower clause; the
//! database tests of each (`the_completed_pass_mark_is_never_lowered`,
//! `the_sync_frontier_is_only_ever_raised` and the deleter drain's) are what
//! keep the two in step.

/// Raises a numeric `content.system_properties` value (`$1` the key, `$2` the
/// value as text) and never lowers it: a writer holding an older value leaves
/// the newer one in place.
pub(crate) const RAISE_PROPERTY_SQL: &str =
    "INSERT INTO content.system_properties (key, value) VALUES ($1, $2)
     ON CONFLICT (key) DO UPDATE SET value =
         GREATEST(content.system_properties.value::bigint, EXCLUDED.value::bigint)::text";

/// Raises the value at `$1` to the database clock's now in epoch ms, with the
/// same never-lower rule as [`RAISE_PROPERTY_SQL`], in one statement: a marker
/// that must not depend on the host clock of the process that writes it.
pub(crate) const RAISE_PROPERTY_TO_DB_NOW_MS_SQL: &str =
    "INSERT INTO content.system_properties (key, value)
     VALUES ($1, ((extract(epoch FROM now()) * 1000)::bigint)::text)
     ON CONFLICT (key) DO UPDATE SET value =
         GREATEST(content.system_properties.value::bigint, EXCLUDED.value::bigint)::text";
