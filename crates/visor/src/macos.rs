//! macOS: Finder (double click, «Open With», dropping a PDF on the Dock
//! icon) does not start the program with the file as an argument. It starts
//! it (or uses the one already open) and sends it an "open these documents"
//! message, which reaches the application delegate as
//! `application:openURLs:`. winit's delegate does not answer it, so we add
//! that method to its class before the event loop runs.

use std::ffi::{c_char, c_void, CStr};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use objc2::runtime::{AnyObject, Sel};
use objc2::{class, msg_send, sel};

type Deliver = Box<dyn Fn(Vec<PathBuf>) + Send>;

/// Where the paths go (set once, at start-up).
static DELIVER: OnceLock<Mutex<Deliver>> = OnceLock::new();

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn class_addMethod(cls: *const c_void, name: Sel, imp: *const c_void, types: *const c_char) -> u8;
}

/// Call after creating the event loop (winit has set its delegate by then)
/// and before running it: the PDFs Finder asks to open go to `deliver`.
pub fn listen_open_documents(deliver: impl Fn(Vec<PathBuf>) + Send + 'static) {
    if DELIVER.set(Mutex::new(Box::new(deliver))).is_err() {
        return;
    }
    // SAFETY: plain Objective-C runtime calls on the main thread, before the
    // run loop starts. The method signature matches "v@:@@" (void; self,
    // _cmd, NSApplication*, NSArray<NSURL*>*).
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return;
        }
        let delegate: *mut AnyObject = msg_send![app, delegate];
        if delegate.is_null() {
            return;
        }
        let cls = (*delegate).class() as *const _ as *const c_void;
        let imp = open_urls as unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, *mut AnyObject);
        class_addMethod(cls, sel!(application:openURLs:), imp as *const c_void, c"v@:@@".as_ptr());
    }
}

/// `-[delegate application:openURLs:]`: called by AppKit on the main thread.
unsafe extern "C-unwind" fn open_urls(_this: *mut AnyObject, _cmd: Sel, _app: *mut AnyObject, urls: *mut AnyObject) {
    if urls.is_null() {
        return;
    }
    let mut paths = Vec::new();
    // SAFETY: `urls` is the NSArray<NSURL*> AppKit passes; every object is
    // checked for null and only messaged with NSArray/NSURL/NSString methods.
    unsafe {
        let n: usize = msg_send![urls, count];
        for i in 0..n {
            let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
            if url.is_null() {
                continue;
            }
            let is_file: bool = msg_send![url, isFileURL];
            if !is_file {
                continue;
            }
            let path: *mut AnyObject = msg_send![url, path];
            if path.is_null() {
                continue;
            }
            let utf8: *const c_char = msg_send![path, UTF8String];
            if !utf8.is_null() {
                paths.push(PathBuf::from(CStr::from_ptr(utf8).to_string_lossy().into_owned()));
            }
        }
    }
    if paths.is_empty() {
        return;
    }
    if let Some(d) = DELIVER.get() {
        if let Ok(d) = d.lock() {
            d(paths);
        }
    }
}
