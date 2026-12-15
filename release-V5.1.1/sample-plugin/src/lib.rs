//! Sample Acidify DLL plugin.
//!
//! Build with `cargo build --release` in this folder, then copy the DLL to
//! the `dlls` folder next to the Acidify executable (or into
//! `%APPDATA%\AcidifyBrowser\dlls`). Open DevTools (F12) → Plugins (DLLs)
//! and send `{"command":"ping"}` to see it reply.

use std::ffi::{c_char, CString};
use std::sync::Mutex;

static INFO: &[u8] = br#"{"name":"Acidify sample plugin","version":"1.0","description":"Sample DLL plugin. Answers ping with pong and echoes other JSON back."}"#;
static LAST_REPLY: Mutex<Option<CString>> = Mutex::new(None);

fn reply(text: &str) -> *const c_char {
    let mut slot = LAST_REPLY.lock().expect("reply lock poisoned");
    let cstring = CString::new(text).expect("reply must not contain NUL");
    *slot = Some(cstring);
    slot.as_ref().expect("reply just stored").as_ptr()
}

/// Static JSON describing this plugin. The pointer stays valid for the
/// lifetime of the loaded DLL.
#[no_mangle]
pub extern "system" fn acidify_plugin_info() -> *const c_char {
    // INFO has no trailing NUL in the byte string, so append one via a
    // leaked CString stored for the process lifetime.
    static INFO_CSTRING: Mutex<Option<CString>> = Mutex::new(None);
    let mut slot = INFO_CSTRING.lock().expect("info lock poisoned");
    if slot.is_none() {
        *slot = Some(CString::new(&INFO[..]).expect("info must not contain NUL"));
    }
    slot.as_ref().expect("info just stored").as_ptr()
}

/// Handles one JSON command and returns a static JSON reply.
#[no_mangle]
pub extern "system" fn acidify_plugin_command(input: *const c_char) -> *const c_char {
    if input.is_null() {
        return reply(r#"{"ok":false,"error":"empty command"}"#);
    }
    let text = unsafe { std::ffi::CStr::from_ptr(input) }.to_string_lossy();
    if text.contains("\"ping\"") {
        reply(r#"{"ok":true,"result":"pong","plugin":"acidify-sample-plugin"}"#)
    } else {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        reply(&format!(r#"{{"ok":true,"result":"echo","input":"{escaped}"}}"#))
    }
}
