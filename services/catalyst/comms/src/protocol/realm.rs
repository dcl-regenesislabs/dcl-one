//! The realm-name length rule Pulse's handshake applies to the realm a session states. Readers
//! of the member stream deliberately skip it (`Member::valid`): the limit is configurable, so
//! the stream accepts every realm the server can admit.

/// Default limit, in UTF-16 code units, on a realm name a Pulse session may state.
pub const DEFAULT_MAX_REALM_LENGTH: usize = 255;

/// Whether `realm` is within `max_len` UTF-16 code units; zero means unlimited.
pub fn realm_within_limit(realm: &str, max_len: usize) -> bool {
    max_len == 0 || realm.encode_utf16().count() <= max_len
}
