//! The rewrite as a module for a page: what `deploy/web/engine/scene_rewrite.js` calls. Text
//! goes in and comes out through the module's memory, at the places `alloc` gives. A module is
//! made for one scene and let go, so nothing here is ever freed.

use std::cell::RefCell;

use crate::Rewriter;

thread_local! {
    static REWRITER: RefCell<Option<Rewriter>> = const { RefCell::new(None) };
    // what the last call has to say: the rewritten bundle, or why there is none
    static SAID: RefCell<String> = const { RefCell::new(String::new()) };
    // the SDKs the last bundle rewritten was found to be of
    static VERSIONS: RefCell<String> = const { RefCell::new(String::new()) };
}

const DONE: i32 = 0;
/// The bundle is to be run as it is: `said` is why.
const LEFT: i32 = 1;
const FAILED: i32 = 2;

unsafe fn text<'a>(ptr: *const u8, len: usize) -> &'a str {
    std::str::from_utf8(std::slice::from_raw_parts(ptr, len)).unwrap_or_default()
}

fn say(text: String) {
    SAID.with(|said| *said.borrow_mut() = text);
}

/// Room for `len` bytes of text.
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::leak(vec![0u8; len].into_boxed_slice()).as_mut_ptr()
}

/// Take the tables, as one text, and the library.
///
/// # Safety
/// Each pointer is to that many bytes this module gave room for.
#[no_mangle]
pub unsafe extern "C" fn open(
    tables: *const u8,
    tables_len: usize,
    library: *const u8,
    library_len: usize,
) -> i32 {
    match Rewriter::of(text(tables, tables_len), text(library, library_len)) {
        Ok(rewriter) => {
            REWRITER.with(|slot| *slot.borrow_mut() = Some(rewriter));
            DONE
        }
        Err(error) => {
            say(error);
            FAILED
        }
    }
}

/// Rewrite a bundle: `said` is then the bundle rewritten, or why it is left as it is.
///
/// # Safety
/// The pointer is to that many bytes this module gave room for.
#[no_mangle]
pub unsafe extern "C" fn rewrite(bundle: *const u8, len: usize) -> i32 {
    let done = REWRITER.with(|rewriter| match rewriter.borrow().as_ref() {
        Some(rewriter) => rewriter.rewrite(text(bundle, len)),
        None => Err("nothing was opened".to_owned()),
    });
    match done {
        Ok(rewritten) => {
            let mut found = rewritten.versions;
            found.extend(rewritten.carried);
            VERSIONS.with(|versions| *versions.borrow_mut() = found.join(", "));
            say(rewritten.text);
            DONE
        }
        Err(error) => {
            let status = if error.starts_with("not rewritten") {
                LEFT
            } else {
                FAILED
            };
            say(error);
            status
        }
    }
}

#[no_mangle]
pub extern "C" fn said_ptr() -> *const u8 {
    SAID.with(|said| said.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn said_len() -> usize {
    SAID.with(|said| said.borrow().len())
}

#[no_mangle]
pub extern "C" fn versions_ptr() -> *const u8 {
    VERSIONS.with(|versions| versions.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn versions_len() -> usize {
    VERSIONS.with(|versions| versions.borrow().len())
}
