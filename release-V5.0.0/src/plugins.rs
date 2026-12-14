//! Native DLL plugins.
//!
//! Acidify can load plugin DLLs from two folders:
//! - `dlls` next to the Acidify executable
//! - `dlls` inside `%APPDATA%\AcidifyBrowser`
//!
//! A plugin DLL exports two optional `extern "system"` functions:
//! - `acidify_plugin_info()` -> `const char*` pointing at static JSON such as
//!   `{"name":"My plugin","version":"1.0","description":"Does things"}`
//! - `acidify_plugin_command(const char* json)` -> `const char*` pointing at a
//!   static JSON reply (valid until the next command call or unload)
//!
//! Only trusted local DLLs should be placed in these folders: like the
//! browser itself, a loaded DLL runs with full user privileges.

use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::{CString, c_char},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct PluginInfo {
    pub name: String,
    pub version: String,
    pub description: String,
}

pub struct LoadedPlugin {
    pub file_name: String,
    pub path: PathBuf,
    pub info: Option<PluginInfo>,
    pub error: Option<String>,
    pub has_command: bool,
    handle: usize,
    command: usize,
}

impl LoadedPlugin {
    pub fn display_name(&self) -> &str {
        self.info
            .as_ref()
            .map(|info| info.name.as_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.file_name)
    }

    pub fn status(&self) -> String {
        if let Some(error) = &self.error {
            return error.clone();
        }
        match &self.info {
            Some(_) => "Loaded".into(),
            None => "Loaded (no acidify_plugin_info export)".into(),
        }
    }
}

#[cfg(windows)]
impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                ffi::FreeLibrary(self.handle as *mut std::ffi::c_void);
            }
        }
    }
}

#[cfg(windows)]
mod ffi {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryW(path: *const u16) -> *mut c_void;
        pub fn FreeLibrary(module: *mut c_void) -> i32;
        pub fn GetProcAddress(module: *mut c_void, name: *const i8) -> *mut c_void;
        pub fn AddDllDirectory(path: *const u16) -> *mut c_void;
    }
}

#[cfg(windows)]
type InfoFn = unsafe extern "system" fn() -> *const c_char;
#[cfg(windows)]
type CommandFn = unsafe extern "system" fn(*const c_char) -> *const c_char;

/// Folders scanned for plugin DLLs (next to the exe first, then AppData).
pub fn plugin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir.join("dlls"));
    }
    dirs.push(crate::app_data_dir().join("dlls"));
    dedupe_paths(dirs)
}

/// Folders registered with the Windows DLL search path so bundled native
/// dependencies (for plugins or the WebView2 loader) can be found.
pub fn dll_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
    {
        dirs.push(exe_dir.clone());
        dirs.push(exe_dir.join("dlls"));
    }
    dirs.push(crate::app_data_dir());
    dirs.push(crate::app_data_dir().join("dlls"));
    dedupe_paths(dirs)
}

pub fn register_dll_search_dirs() {
    let dirs = dll_search_dirs();
    for dir in &dirs {
        let _ = fs::create_dir_all(dir);
    }
    #[cfg(windows)]
    for dir in &dirs {
        if let Some(wide) = wide_path(dir) {
            unsafe {
                ffi::AddDllDirectory(wide.as_ptr());
            }
        }
    }
}

/// Load (or reload) every plugin DLL found in [`plugin_dirs`].
pub fn scan_plugins() -> Vec<LoadedPlugin> {
    let mut plugins = Vec::new();
    for dir in plugin_dirs() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut paths = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| is_dll_path(path))
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            plugins.push(load_plugin(path));
        }
    }
    plugins
}

#[cfg(windows)]
fn load_plugin(path: PathBuf) -> LoadedPlugin {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "plugin.dll".into());
    let mut plugin = LoadedPlugin {
        file_name,
        path: path.clone(),
        info: None,
        error: None,
        has_command: false,
        handle: 0,
        command: 0,
    };
    let Some(wide) = wide_path(&path) else {
        plugin.error = Some("Invalid DLL path".into());
        return plugin;
    };
    let module = unsafe { ffi::LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        plugin.error = Some(format!(
            "Could not load DLL (Windows error {})",
            std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
        ));
        return plugin;
    }
    plugin.handle = module as usize;

    let info_addr = unsafe {
        ffi::GetProcAddress(module, c"acidify_plugin_info".as_ptr() as *const i8) as usize
    };
    if info_addr != 0 {
        let info_fn: InfoFn = unsafe { std::mem::transmute(info_addr) };
        let ptr = unsafe { info_fn() };
        if !ptr.is_null() {
            let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned();
            plugin.info = Some(parse_plugin_info(&text));
        }
    }

    let command_addr = unsafe {
        ffi::GetProcAddress(module, c"acidify_plugin_command".as_ptr() as *const i8) as usize
    };
    plugin.command = command_addr;
    plugin.has_command = command_addr != 0;
    plugin
}

#[cfg(not(windows))]
fn load_plugin(path: PathBuf) -> LoadedPlugin {
    LoadedPlugin {
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "plugin.dll".into()),
        path,
        info: None,
        error: Some("DLL plugins are only supported on Windows".into()),
        has_command: false,
        handle: 0,
        command: 0,
    }
}

/// Send a JSON command to a loaded plugin and return its JSON reply.
pub fn call_plugin_command(plugin: &LoadedPlugin, input: &str) -> Result<String, String> {
    #[cfg(windows)]
    {
        if plugin.handle == 0 {
            return Err("Plugin DLL is not loaded".into());
        }
        if plugin.command == 0 {
            return Err("Plugin does not export acidify_plugin_command".into());
        }
        let request =
            CString::new(input).map_err(|_| "Command contains a NUL character".to_string())?;
        let command_fn: CommandFn = unsafe { std::mem::transmute(plugin.command) };
        let ptr = unsafe { command_fn(request.as_ptr()) };
        if ptr.is_null() {
            return Err("Plugin returned no reply (null pointer)".into());
        }
        Ok(unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned())
    }
    #[cfg(not(windows))]
    {
        let _ = (plugin, input);
        Err("DLL plugins are only supported on Windows".into())
    }
}

pub fn plugins_state_json(plugins: &[LoadedPlugin]) -> serde_json::Value {
    serde_json::json!({
        "dirs": plugin_dirs()
            .iter()
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        "plugins": plugins.iter().map(|plugin| {
            serde_json::json!({
                "file": plugin.file_name,
                "path": plugin.path.to_string_lossy(),
                "name": plugin.display_name(),
                "version": plugin.info.as_ref().map(|info| info.version.as_str()).unwrap_or(""),
                "description": plugin.info.as_ref().map(|info| info.description.as_str()).unwrap_or(""),
                "status": plugin.status(),
                "error": plugin.error,
                "has_command": plugin.has_command,
            })
        }).collect::<Vec<_>>(),
    })
}

pub fn parse_plugin_info(text: &str) -> PluginInfo {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        let get = |key: &str| {
            value
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        return PluginInfo {
            name: get("name"),
            version: get("version"),
            description: get("description"),
        };
    }
    PluginInfo {
        name: text.trim().to_string(),
        version: String::new(),
        description: String::new(),
    }
}

pub fn is_dll_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| {
            let key = path.to_string_lossy().into_owned();
            #[cfg(windows)]
            let key = key.to_lowercase();
            seen.insert(key)
        })
        .collect()
}

#[cfg(windows)]
fn wide_path(path: &Path) -> Option<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    Some(path.as_os_str().encode_wide().chain(Some(0)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plugin_info_json() {
        let info =
            parse_plugin_info(r#"{"name":"Sample","version":"1.2","description":"Says hello"}"#);
        assert_eq!(info.name, "Sample");
        assert_eq!(info.version, "1.2");
        assert_eq!(info.description, "Says hello");
    }

    #[test]
    fn parses_plain_text_plugin_info() {
        let info = parse_plugin_info("  Just a name  ");
        assert_eq!(info.name, "Just a name");
        assert_eq!(info.version, "");
    }

    #[test]
    fn recognises_dll_paths() {
        assert!(is_dll_path(Path::new("cool.dll")));
        assert!(is_dll_path(Path::new("COOL.DLL")));
        assert!(!is_dll_path(Path::new("notes.txt")));
        assert!(!is_dll_path(Path::new("noextension")));
    }

    #[test]
    fn dedupes_plugin_dirs() {
        let dirs = dedupe_paths(vec![PathBuf::from("/a/dlls"), PathBuf::from("/a/dlls")]);
        assert_eq!(dirs.len(), 1);
        assert!(!plugin_dirs().is_empty());
    }

    /// Load the bundled sample plugin built into `dlls/` (see
    /// `plugins/sample-plugin`). Ignored by default because the sample DLL
    /// is a shipped artifact rather than a build output of this crate.
    #[test]
    #[ignore]
    fn loads_bundled_sample_plugin() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("dlls/acidify_sample_plugin.dll");
        if !path.is_file() {
            return;
        }
        register_dll_search_dirs();
        let plugin = load_plugin(path);
        assert!(
            plugin.error.is_none(),
            "sample plugin failed to load: {:?}",
            plugin.error
        );
        let info = plugin
            .info
            .clone()
            .expect("sample plugin should export info");
        assert_eq!(info.name, "Acidify sample plugin");
        assert!(plugin.has_command);
        let reply = call_plugin_command(&plugin, r#"{"command":"ping"}"#)
            .expect("sample plugin should answer ping");
        assert!(reply.contains("pong"), "unexpected reply: {reply}");
    }
}
